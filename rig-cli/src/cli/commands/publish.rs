//! `rig publish <ref|path>...` and `rig publish --all <repo>`.
//!
//! `publish` absorbs `push`: an image ref publishes to its S3/repo, a
//! `registry/name@tag` declared in `rig.toml` pushes a flake to a filesystem
//! registry, and a filesystem path resolves the local source tree.

use std::path::Path;
use std::time::Instant;

use super::looks_like_path;
use crate::cli::args::PublishArgs;
use crate::core::error::RigError;
use crate::core::image_ref::{is_image_repo_ref, ImageKind, ImageRef};
use crate::core::output::Output;
use crate::core::root::require_kit_root;
use crate::registry::publish::{
    format_publish_line, parse_publish_args, plan_named_images, plan_publish_all, publish_images,
    push_layer, PublishOutcome, PublishRequest, DEFAULT_REPOSITORY,
};
use crate::registry::pull::{find_kit_config, load_kit_config, parse_layer_ref};
use crate::registry::push_source::{find_push_source, resolve_push_image};
use rig_core::analytics::client::Dispatch;
use rig_core::analytics::event::{AgentKind, AnalyticsErrorCategory, AnalyticsResult};
use rig_core::analytics::lifecycle::{self, PublishCompleted};
use rig_core::analytics::sanitize::sanitize_agent_ref;

pub fn run(root: &Path, cwd: &Path, args: &PublishArgs, out: &Output) -> i32 {
    let request = match parse_publish_args(
        &args.references,
        args.all,
        &args.tags,
        args.system.as_deref(),
    ) {
        Ok(request) => request,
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
    let named = match &request {
        PublishRequest::Images { images, .. } => images.clone(),
        PublishRequest::All { .. } => Vec::new(),
    };
    let mut events = None;
    let published = publish(root, cwd, request, args.path.as_deref(), |outcomes| {
        events = Some(send_events(
            outcomes.iter().map(|outcome| match &outcome.result {
                Ok(result) => (result.image.as_str(), None),
                Err(err) => (outcome.image.as_str(), Some(err)),
            }),
            started,
        ));
    });
    let code = report(&published, out);
    let events = events.unwrap_or_else(|| match &published {
        Ok(Published::Images(_)) => Dispatch::none(),
        Ok(Published::Registry { image, .. }) => send_events([(image.as_str(), None)], started),
        Err(err) => send_events(
            named.iter().map(|image| (image.as_str(), Some(err))),
            started,
        ),
    });
    events.finish();
    code
}

/// Print what was published and what failed; the exit code.
fn report(published: &Result<Published, RigError>, out: &Output) -> i32 {
    let outcomes = match published {
        Ok(Published::Images(outcomes)) => outcomes,
        Ok(Published::Registry { dest, .. }) => {
            out.human(dest);
            return 0;
        }
        Err(err) => {
            out.error(err);
            return 1;
        }
    };
    let mut code = 0;
    for outcome in outcomes {
        match &outcome.result {
            Ok(result) => out.human(&format_publish_line(result)),
            Err(err) => {
                out.error(&RigError::new(format!(
                    "publish {} failed: {err}",
                    outcome.image
                )));
                code = 1;
            }
        }
    }
    code
}

/// What a request turned into.
enum Published {
    Images(Vec<PublishOutcome>),
    /// A flake pushed to a filesystem registry of `rig.toml`.
    Registry {
        dest: String,
        image: String,
    },
}

fn publish(
    root: &Path,
    cwd: &Path,
    request: PublishRequest,
    path: Option<&str>,
    on_published: impl FnOnce(&[PublishOutcome]),
) -> Result<Published, RigError> {
    let (images, tags, system) = match request {
        PublishRequest::All { repo, tags, system } => {
            let plan = plan_publish_all(root, &repo, &tags, system)?;
            return publish_images(root, &plan, on_published).map(Published::Images);
        }
        PublishRequest::Images {
            images,
            tags,
            system,
        } => (images, tags, system),
    };
    if path.is_some() && images.len() > 1 {
        return Err(RigError::new("publish --path takes one image"));
    }
    if let [image] = images.as_slice() {
        if let Some(dest) = push_to_registry(root, cwd, image, path)? {
            return Ok(Published::Registry {
                dest,
                image: image.clone(),
            });
        }
    }
    let references = images
        .iter()
        .map(|image| resolve_image(root, cwd, image, path))
        .collect::<Result<Vec<_>, _>>()?;
    let plan = plan_named_images(&references, &tags, system)?;
    publish_images(root, &plan, on_published).map(Published::Images)
}

/// `registry/name:tag` naming a `rig.toml` registry: push the flake there.
/// `None` when the ref names no such registry.
fn push_to_registry(
    root: &Path,
    cwd: &Path,
    reference: &str,
    path: Option<&str>,
) -> Result<Option<String>, RigError> {
    let config_path = find_kit_config(root).unwrap_or_else(|| root.join("rig.toml"));
    let cfg = load_kit_config(&config_path)?;
    let Ok(parsed) = parse_layer_ref(reference) else {
        return Ok(None);
    };
    if !cfg.registries.contains_key(&parsed.registry) {
        return Ok(None);
    }
    let source = find_push_source(cwd, path, &parsed.name, root, Some(ImageKind::Layer))?;
    let dest = push_layer(&source.dir, reference, &cfg)?;
    Ok(Some(dest.to_string_lossy().into_owned()))
}

/// The image a ref, a bare workspace name or a source path stands for.
fn resolve_image(
    root: &Path,
    cwd: &Path,
    reference: &str,
    path: Option<&str>,
) -> Result<ImageRef, RigError> {
    if is_image_repo_ref(reference) {
        return resolve_push_image(reference, path, cwd, root);
    }
    let (source_path, image_name) = match path {
        Some(path) => (Some(path.to_string()), reference.to_string()),
        None if looks_like_path(reference) => {
            (Some(reference.to_string()), file_name_of(reference))
        }
        None => (None, reference.to_string()),
    };
    let source = find_push_source(cwd, source_path.as_deref(), &image_name, root, None)?;
    Ok(ImageRef {
        repo: DEFAULT_REPOSITORY.to_string(),
        kind: source.kind,
        name: source.name,
        tag: "latest".to_string(),
        digest: None,
    })
}

/// Start sending one usage event per image, with the error of each that failed.
fn send_events<'a>(
    images: impl IntoIterator<Item = (&'a str, Option<&'a RigError>)>,
    started: Instant,
) -> Dispatch {
    let duration_ms = lifecycle::elapsed_ms(started);
    let completed = images.into_iter().filter_map(|(image, error)| {
        let (name, tag) = sanitize_agent_ref(image)?;
        Some(PublishCompleted {
            name,
            kind: publish_kind(image),
            tag,
            result: match error {
                Some(_) => AnalyticsResult::Failure,
                None => AnalyticsResult::Success,
            },
            error_category: match error {
                Some(error) => lifecycle::error_category_for(error),
                None => AnalyticsErrorCategory::None,
            },
            duration_ms,
        })
    });
    lifecycle::start_publishes(completed.collect())
}

/// `image.includes("/layers/") ? "layer" : "agent"` from the TypeScript.
fn publish_kind(image: &str) -> AgentKind {
    if image.contains("/layers/") {
        AgentKind::Layer
    } else {
        AgentKind::Agent
    }
}

fn file_name_of(raw: &str) -> String {
    Path::new(raw)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| raw.to_string())
}
