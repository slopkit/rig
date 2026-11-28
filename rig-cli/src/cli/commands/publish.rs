//! `rig publish <ref|path>` and `rig publish --all <repo>`.
//!
//! `publish` absorbs `push`: an image ref publishes to its S3/repo, a
//! `registry/name@tag` declared in `rig.toml` pushes a flake to a filesystem
//! registry, and a filesystem path resolves the local source tree.

use std::path::Path;
use std::time::Instant;

use crate::cli::args::PublishArgs;
use crate::core::error::RigError;
use crate::core::image_ref::{format_image_ref, is_image_repo_ref, ImageKind, ImageRef};
use crate::core::output::Output;
use crate::core::root::require_kit_root;
use crate::registry::cache_sync::SyncedCache;
use crate::registry::publish::{
    format_publish_line, parse_publish_args, publish_all, publish_image, push_layer,
    PublishAllArgs, PublishOpts, DEFAULT_REPOSITORY,
};
use crate::registry::pull::{find_kit_config, load_kit_config, parse_layer_ref};
use crate::registry::push_source::{find_push_source, resolve_push_image};
use rig_core::analytics::event::{AgentKind, AnalyticsErrorCategory, AnalyticsResult};
use rig_core::analytics::lifecycle::{self, PublishCompleted};
use rig_core::analytics::sanitize::sanitize_agent_ref;

pub fn run(root: &Path, cwd: &Path, args: &PublishArgs, out: &Output) -> i32 {
    let parsed = match parse_publish_args(
        args.reference.as_deref(),
        args.all,
        &args.tags,
        args.system.as_deref(),
    ) {
        Ok(parsed) => parsed,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };
    if let Err(err) = require_kit_root(root, "rig publish") {
        out.error(&err);
        return 1;
    }
    let started = Instant::now();
    match parsed {
        PublishAllArgs::All { repo, tags, system } => {
            match publish_all(root, &repo, &tags, PublishOpts { tags: None, system }) {
                Ok(results) => {
                    for result in results {
                        out.human(&format_publish_line(&result));
                        emit_publish(&result.image, AnalyticsResult::Success, None, started);
                    }
                    0
                }
                Err(err) => {
                    out.error(&err);
                    1
                }
            }
        }
        PublishAllArgs::One { image, system } => {
            match publish_one(root, cwd, &image, args.path.as_deref(), system) {
                Ok(published) => {
                    out.human(&published.line);
                    emit_publish(&published.image, AnalyticsResult::Success, None, started);
                    0
                }
                Err(err) => {
                    emit_publish(&image, AnalyticsResult::Failure, Some(&err), started);
                    out.error(&err);
                    1
                }
            }
        }
    }
}

/// A completed publish: the human line plus the image it landed at.
struct Published {
    line: String,
    image: String,
}

/// Publish one ref/path. Returns the line to print and its image reference.
fn publish_one(
    root: &Path,
    cwd: &Path,
    reference: &str,
    path: Option<&str>,
    system: Option<rig_nix::system::NixSystem>,
) -> Result<Published, RigError> {
    let config_path = find_kit_config(root).unwrap_or_else(|| root.join("rig.toml"));
    let cfg = load_kit_config(&config_path)?;

    // `registry/name@tag` naming a `rig.toml` registry: filesystem flake push.
    if let Ok(parsed) = parse_layer_ref(reference) {
        if cfg.registries.contains_key(&parsed.registry) {
            let source = find_push_source(cwd, path, &parsed.name, root, Some(ImageKind::Layer))?;
            let dest = push_layer(&source.dir, reference, &cfg)?;
            return Ok(Published {
                line: dest.to_string_lossy().into_owned(),
                image: reference.to_string(),
            });
        }
    }

    // An image repository ref: S3 publish, discovering the source tree.
    if is_image_repo_ref(reference) {
        let image_ref = resolve_push_image(reference, path, cwd, root)?;
        let result = publish_image(
            root,
            &format_image_ref(&image_ref),
            PublishOpts { tags: None, system },
            &SyncedCache::default(),
        )?;
        return Ok(Published {
            line: format_publish_line(&result),
            image: result.image,
        });
    }

    // A filesystem path or a bare workspace name: resolve the source tree, then
    // fall through to the S3 publish against the default repository.
    let (source_path, image_name) = match path {
        Some(path) => (Some(path.to_string()), reference.to_string()),
        None if looks_like_path(reference) => {
            (Some(reference.to_string()), file_name_of(reference))
        }
        None => (None, reference.to_string()),
    };
    let source = find_push_source(cwd, source_path.as_deref(), &image_name, root, None)?;
    let image_ref = ImageRef {
        repo: DEFAULT_REPOSITORY.to_string(),
        kind: source.kind,
        name: source.name,
        tag: "latest".to_string(),
    };
    let result = publish_image(
        root,
        &format_image_ref(&image_ref),
        PublishOpts { tags: None, system },
        &SyncedCache::default(),
    )?;
    Ok(Published {
        line: format_publish_line(&result),
        image: result.image,
    })
}

fn emit_publish(image: &str, result: AnalyticsResult, error: Option<&RigError>, started: Instant) {
    let Some((name, tag)) = sanitize_agent_ref(image) else {
        return;
    };
    lifecycle::record_publish(PublishCompleted {
        name,
        kind: publish_kind(image),
        tag,
        result,
        error_category: match error {
            Some(error) => lifecycle::error_category_for(error),
            None => AnalyticsErrorCategory::None,
        },
        duration_ms: lifecycle::elapsed_ms(started),
    });
}

/// `image.includes("/layers/") ? "layer" : "agent"` from the TypeScript.
fn publish_kind(image: &str) -> AgentKind {
    if image.contains("/layers/") {
        AgentKind::Layer
    } else {
        AgentKind::Agent
    }
}

/// True when `raw` names a filesystem path rather than an artifact.
fn looks_like_path(raw: &str) -> bool {
    if is_image_repo_ref(raw) {
        return false;
    }
    let path = Path::new(raw);
    path.is_absolute()
        || raw == "."
        || raw == ".."
        || raw.starts_with("./")
        || raw.starts_with("../")
        || raw.contains('/')
}

fn file_name_of(raw: &str) -> String {
    Path::new(raw)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| raw.to_string())
}
