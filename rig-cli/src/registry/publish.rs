//! `rig publish` and `rig repo remove`.
//!
//! Ports `rig/src/lib/publish.ts` and `rig/src/lib/repo-remove.ts`: evaluate the
//! workspace, build session roots, copy NARs into a local `file://` binary cache,
//! write each requested tag's business card, and record the image in the repo
//! catalog. It calls `layer_source` for a layer's tree and archive, `cache_sync`
//! for closure sizes and the upload, and `catalog_store` for the catalog.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

use regex::Regex;

use crate::core::async_rt::block_on;
use crate::core::card::{
    ArtifactCard, CardFlake, CardSystemClosure, CardSystemLayer, CardVersion, RepoCatalog,
    RepoCatalogEntry,
};
use crate::core::error::RigError;
use crate::core::image_ref::{format_image_ref, parse_image_ref, ImageKind, ImageRef};
use rig_nix::system::{host_nix_system, parse_nix_system, NixSystem};

use crate::core::nix_system::try_closure_for_system;
use crate::core::time::now_rfc3339_millis;
use crate::registry::avatar::{avatar_file, AvatarFile};
use crate::registry::cache_sync::{
    agent_publish_pull_units, card_pull_sizes, local_closure_file_size, push_paths_to_cache,
    CardPullSizes,
};

// `cli/commands/publish.rs` imports this from `publish`; the type lives with the cache sync.
pub(crate) use crate::registry::cache_sync::SyncedCache;

use crate::registry::card_build::{
    build_agent_card, build_layer_card, catalog_entry_from_card, layer_ref, stamp_published_card,
    website_url, AgentCardOptions, LayerCardOptions,
};
use crate::registry::card_html::render_artifact_card;
use crate::registry::catalog::{agent_infos, layer_infos, AgentInfo, LayerInfo};
use crate::registry::catalog_store::CatalogStore;
use crate::registry::layer_source::{copy_dir_all, LayerSource};
use crate::registry::pull::{
    cache_url, flake_metadata, object_prefix, parse_layer_ref, write_flake_ref, FlakeRefRecord,
    KitConfig,
};
use crate::registry::s3::{public_object_url, S3Client, S3Credentials};
use rig_core::session::secrets_s3::load_s3_credentials;
use rig_nix::build::build_out_paths;
use rig_nix::cache::default_cache_dir;
use rig_nix::eval::{agent_missing, eval_catalog, layer_missing, AgentMeta, Catalog};

/// Default repository for bare image refs.
pub const DEFAULT_REPOSITORY: &str = "https://repo.slopkit.dev";

pub(crate) fn log(message: &str) {
    eprintln!("rig: {message}");
}

// ---------------------------------------------------------------------------
// Result + formatting
// ---------------------------------------------------------------------------

/// One published image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishResult {
    pub image: String,
    pub website: String,
    pub store_path: String,
    pub cache_url: String,
    pub uploaded: u64,
    pub layers_published: Vec<String>,
}

/// `published <website|image=image> storePath=<p> cache=<c> uploaded=<n> layers=<list|(none new)>`.
pub fn format_publish_line(result: &PublishResult) -> String {
    let dest = if result.website == result.image {
        result.website.clone()
    } else {
        format!("{} image={}", result.website, result.image)
    };
    let layers = if result.layers_published.is_empty() {
        "(none new)".to_string()
    } else {
        result.layers_published.join(",")
    };
    format!(
        "published {dest} storePath={} cache={} uploaded={} layers={layers}",
        result.store_path, result.cache_url, result.uploaded
    )
}

// ---------------------------------------------------------------------------
// Argument parsing
// ---------------------------------------------------------------------------

/// Parsed `rig publish` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublishRequest {
    /// Images named one by one. `tags` is empty when the refs carry the tag.
    Images {
        images: Vec<String>,
        tags: Vec<String>,
        system: Option<NixSystem>,
    },
    All {
        repo: String,
        tags: Vec<String>,
        system: Option<NixSystem>,
    },
}

/// Dedupe tags keeping order; empty → `["latest"]`.
pub fn normalize_publish_tags(tags: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tag in tags {
        if !tag.is_empty() && !out.contains(tag) {
            out.push(tag.clone());
        }
    }
    if out.is_empty() {
        out.push("latest".to_string());
    }
    out
}

/// Whether an image ref names its tag itself.
fn names_a_tag(image: &str) -> bool {
    image.contains("/tags/") || image.rsplit('/').next().unwrap_or(image).contains(':')
}

/// Validate the `rig publish` surface.
pub fn parse_publish_args(
    references: &[String],
    all: bool,
    tags: &[String],
    system: Option<&str>,
) -> Result<PublishRequest, RigError> {
    let system = match system {
        Some(raw) => Some(parse_nix_system(raw)?),
        None => None,
    };
    let references: Vec<String> = references
        .iter()
        .map(|reference| reference.trim().to_string())
        .filter(|reference| !reference.is_empty())
        .collect();
    if all {
        let [repo] = references.as_slice() else {
            return Err(RigError::new(if references.is_empty() {
                "publish --all requires a repository (https://repo.slopkit.dev)"
            } else {
                "publish --all takes one repository, not images"
            }));
        };
        return Ok(PublishRequest::All {
            repo: repo.clone(),
            tags: normalize_publish_tags(tags),
            system,
        });
    }
    if references.is_empty() {
        return Err(RigError::new("publish requires an image or --all <repo>"));
    }
    if !tags.is_empty() {
        if let Some(tagged) = references.iter().find(|image| names_a_tag(image)) {
            return Err(RigError::new(format!(
                "'{tagged}' names a tag and --tag does too: use one of them"
            )));
        }
    }
    Ok(PublishRequest::Images {
        images: references,
        tags: tags.to_vec(),
        system,
    })
}

/// The plan for images named one by one. They share one repository and one set
/// of tags, because a layer that several of them compose is published once.
pub fn plan_named_images(
    references: &[ImageRef],
    tags: &[String],
    system: Option<NixSystem>,
) -> Result<PublishPlan, RigError> {
    let first = references
        .first()
        .ok_or_else(|| RigError::new("publish requires an image or --all <repo>"))?;
    if let Some(other) = references.iter().find(|image| image.repo != first.repo) {
        return Err(RigError::new(format!(
            "one publish writes to one repository, not {} and {}",
            first.repo, other.repo
        )));
    }
    if tags.is_empty() && references.iter().any(|image| image.tag != first.tag) {
        return Err(RigError::new(
            "images published together share their tags: leave the tag out of each image and pass --tag",
        ));
    }
    Ok(PublishPlan {
        repo: first.repo.clone(),
        images: references
            .iter()
            .map(|image| (image.kind, image.name.clone()))
            .collect(),
        tags: normalize_publish_tags(if tags.is_empty() {
            std::slice::from_ref(&first.tag)
        } else {
            tags
        }),
        probe: TagProbe::Each,
        system,
    })
}

// ---------------------------------------------------------------------------
// Card helpers
// ---------------------------------------------------------------------------

fn s3_read_text(client: &S3Client, key: &str) -> Result<Option<String>, RigError> {
    match block_on(client.get(key))? {
        Some(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        None => Ok(None),
    }
}

/// Small `card.json` GET — used to skip unchanged publishes.
pub fn read_remote_card(
    client: &S3Client,
    image_ref: &ImageRef,
) -> Result<Option<ArtifactCard>, RigError> {
    let key = format!("{}/card.json", object_prefix(image_ref));
    match s3_read_text(client, &key)? {
        Some(raw) => serde_json::from_str(&raw)
            .map(Some)
            .map_err(|e| RigError::new(format!("invalid remote card {key}: {e}"))),
        None => Ok(None),
    }
}

/// True when the remote card for the tag being published already has this
/// system's closure.
pub fn same_published_store(
    remote: Option<&ArtifactCard>,
    store_path: &str,
    system: NixSystem,
    materialize_store_path: Option<&str>,
) -> bool {
    let Some(remote) = remote else {
        return false;
    };
    let existing = try_closure_for_system(remote, system);
    if store_path.is_empty() {
        return existing.and_then(|closure| closure.store_path).is_none();
    }
    let Some(existing) = existing else {
        return false;
    };
    // A card without an image digest predates digests: republish it.
    if existing.store_path.as_deref() != Some(store_path) || existing.digest.is_none() {
        return false;
    }
    if let Some(materialize) = materialize_store_path {
        return existing.materialize_store_path.as_deref().unwrap_or("") == materialize;
    }
    true
}

/// True when the remote card already has this layer: the same source and, for a
/// layer with packages, the same closure. The closure alone says nothing about
/// a skill, an `AGENTS.md` line, a model or an egress rule. A card without a
/// source predates source archives: republish it.
fn same_published_layer(
    remote: &ArtifactCard,
    store_path: &str,
    nar_hash: &str,
    system: NixSystem,
) -> bool {
    remote
        .flake
        .as_ref()
        .is_some_and(|flake| flake.nar_hash == nar_hash)
        && same_published_store(Some(remote), store_path, system, None)
}

fn put_text(client: &S3Client, key: &str, text: &str, content_type: &str) -> Result<(), RigError> {
    block_on(client.put(key, text.as_bytes(), content_type))
}

/// Write `card.json`, the HTML page, and the avatar for one tag, and again
/// under `digests/sha256-<hex>` for every image digest the card names, so a
/// pinned ref (`name#sha256:…`) finds its card after the tag moved. Tags are
/// authoritative: publishing `:v1` never writes `:latest` — pass `--tag latest`
/// (or a ref tagged `latest`) to move the moving tag.
///
/// `avatar` is the caller's one [`AvatarFile`] for this artifact, so the bytes
/// written under a tag are the bytes the card named — a second look at the
/// workspace could answer differently.
fn write_card_objects(
    client: &S3Client,
    image_ref: &ImageRef,
    card: &ArtifactCard,
    avatar: &AvatarFile,
) -> Result<(), RigError> {
    write_card_page(client, image_ref, card, Some(avatar))
}

/// Write `card.json` and its HTML page under one object prefix.
pub(crate) async fn write_card_at(
    client: &S3Client,
    prefix: &str,
    card: &ArtifactCard,
) -> Result<(), RigError> {
    let html = render_artifact_card(card);
    let json = serde_json::to_string_pretty(card)
        .map_err(|e| RigError::new(format!("cannot encode card.json: {e}")))?;
    client
        .put(
            &format!("{prefix}/card.json"),
            json.as_bytes(),
            "application/json",
        )
        .await?;
    client
        .put(prefix, html.as_bytes(), "text/html; charset=utf-8")
        .await?;
    Ok(())
}

/// Write `card.json` and its HTML page under each prefix a card is addressed
/// by, and the avatar too when this is a full publish rather than a page
/// refresh.
fn write_card_page(
    client: &S3Client,
    image_ref: &ImageRef,
    card: &ArtifactCard,
    avatar: Option<&AvatarFile>,
) -> Result<(), RigError> {
    for prefix in card_prefixes(image_ref, card) {
        block_on(write_card_at(client, &prefix, card))?;
        if let Some(avatar) = avatar {
            let key = format!("{prefix}/{}", avatar.file);
            block_on(client.put(&key, &avatar.bytes, avatar.content_type))?;
        }
    }
    Ok(())
}

/// Rewrite `card.json` and the HTML page of an unchanged image from its
/// stored card, so a page follows the current renderer (the live pull counts
/// on repo.slopkit.dev, for one) without a rebuild or a new tag. The avatar
/// and the cache are left alone.
fn refresh_card_page(
    client: &S3Client,
    image_ref: &ImageRef,
    card: &ArtifactCard,
) -> Result<(), RigError> {
    write_card_page(client, image_ref, card, None)
}

/// Refresh an unchanged image's pages: the tag being published, and the tag
/// the repo home links to. `--all` moves `latest` and a commit tag, the home
/// links the commit tag, and only `latest` is probed, so without the second one
/// a visitor who clicks an unchanged image keeps landing on an old page.
/// Once per run: every agent asks again for the layers it composes.
///
/// This run was not asked to publish the linked tag, and another publisher may
/// own it: only its HTML page is written, never a card a pull reads, and a
/// failure is logged instead of stopping the publish.
fn refresh_unchanged(
    client: &S3Client,
    reference: &ImageRef,
    card: &ArtifactCard,
    entry: Option<&RepoCatalogEntry>,
    synced: &SyncedCache,
) -> Result<(), RigError> {
    if !synced.first_refresh(&object_prefix(reference)) {
        return Ok(());
    }
    refresh_card_page(client, reference, card)?;
    let Some(linked) = entry.and_then(|entry| linked_tag(entry, reference)) else {
        return Ok(());
    };
    let page = object_prefix(&linked);
    let refreshed = read_remote_card(client, &linked).and_then(|card| match card {
        Some(card) => put_text(
            client,
            &page,
            &render_artifact_card(&card),
            "text/html; charset=utf-8",
        ),
        None => Ok(()),
    });
    if let Err(err) = refreshed {
        log(&format!("page {page} not refreshed: {err}"));
    }
    Ok(())
}

/// The ref the repo home links for this image, when it is another tag.
fn linked_tag(entry: &RepoCatalogEntry, reference: &ImageRef) -> Option<ImageRef> {
    (entry.latest != reference.tag).then(|| ImageRef {
        tag: entry.latest.clone(),
        digest: None,
        ..reference.clone()
    })
}

/// The tag's object prefix, then one per distinct digest in the card.
pub(crate) fn card_prefixes(image_ref: &ImageRef, card: &ArtifactCard) -> Vec<String> {
    let mut prefixes = vec![object_prefix(image_ref)];
    for (_, digest) in rig_core::registry::local_images::card_digests(card) {
        let pinned = ImageRef {
            digest: Some(digest),
            ..image_ref.clone()
        };
        let prefix = object_prefix(&pinned);
        if !prefixes.contains(&prefix) {
            prefixes.push(prefix);
        }
    }
    prefixes
}

// ---------------------------------------------------------------------------
// Filesystem flake registry (publish absorbs push's registry form)
// ---------------------------------------------------------------------------

/// Publish a layer flake to a filesystem `rig.toml` registry.
///
/// Port of `pushLayer` in `rig/src/lib/registry.ts`: copy the flake tree to
/// `<baseUrl>/<name>/<tag>/`, then lock that path and write `flake-ref.json`.
/// HTTP(S) registries are not supported.
pub fn push_layer(
    source_dir: &Path,
    reference: &str,
    cfg: &KitConfig,
) -> Result<PathBuf, RigError> {
    let parsed = parse_layer_ref(reference)?;
    let registry = cfg
        .registries
        .get(&parsed.registry)
        .ok_or_else(|| RigError::new(format!("unknown registry '{}'", parsed.registry)))?;
    let base_url = registry
        .layers
        .as_ref()
        .map(|layers| layers.base_url.clone())
        .filter(|url| !url.is_empty())
        .ok_or_else(|| {
            RigError::new(format!(
                "registry '{}' has no layers.baseUrl",
                parsed.registry
            ))
        })?;
    if base_url.starts_with("http://") || base_url.starts_with("https://") {
        return Err(RigError::new(format!(
            "push to http(s) registry '{}' is not implemented — use a filesystem layers.baseUrl",
            parsed.registry
        )));
    }
    if !source_dir.is_dir() {
        return Err(RigError::new(format!(
            "layer source not found: {}",
            source_dir.display()
        )));
    }
    if !source_dir.join("flake.nix").exists() {
        return Err(RigError::new(format!(
            "refusing to push: {} is not a flake (missing flake.nix) — layers are flakes",
            source_dir.display()
        )));
    }

    let dest = Path::new(&base_url).join(&parsed.name).join(&parsed.tag);
    let src_resolved = std::path::absolute(source_dir).unwrap_or_else(|_| source_dir.to_path_buf());
    let dest_resolved = std::path::absolute(&dest).unwrap_or_else(|_| dest.clone());
    if src_resolved == dest_resolved {
        return Err(RigError::new(format!(
            "refusing to push: source and destination are the same path ({})",
            src_resolved.display()
        )));
    }
    if dest_resolved.starts_with(&src_resolved) || src_resolved.starts_with(&dest_resolved) {
        return Err(RigError::new(format!(
            "refusing to push: source and destination overlap ({} vs {})",
            src_resolved.display(),
            dest_resolved.display()
        )));
    }

    if dest.exists() {
        std::fs::remove_dir_all(&dest)
            .map_err(|e| RigError::new(format!("cannot clear {}: {e}", dest.display())))?;
    }
    copy_dir_all(&src_resolved, &dest_resolved)?;
    let flake_url = format!("path:{}", dest_resolved.display());
    let locked = flake_metadata(&flake_url)?;
    write_flake_ref(
        &dest_resolved,
        &FlakeRefRecord {
            kind: "flake".to_string(),
            url: flake_url,
            locked,
            registry: parsed.registry,
            name: parsed.name,
            tag: parsed.tag,
            resolved_at: now_rfc3339_millis(),
        },
    )?;
    Ok(dest_resolved)
}

// ---------------------------------------------------------------------------
// Publish flow
// ---------------------------------------------------------------------------

/// Which tags' cards decide that an image is already published.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagProbe {
    /// Each tag on its own: a tag whose card already carries this store path is
    /// left alone, every other one is written. A publish by name uses this, so
    /// every tag it was asked for exists afterwards.
    Each,
    /// The first tag decides for all of them. `--all` uses this, so a commit tag
    /// is written only for the images that commit changed.
    Primary,
}

/// The images one command publishes, all to one repository and under the same
/// tags.
#[derive(Debug, Clone)]
pub struct PublishPlan {
    pub repo: String,
    pub images: Vec<(ImageKind, String)>,
    pub tags: Vec<String>,
    pub probe: TagProbe,
    /// Target Nix system; default: this host.
    pub system: Option<NixSystem>,
}

impl PublishPlan {
    fn reference(&self, kind: ImageKind, name: &str, tag: &str) -> ImageRef {
        ImageRef {
            repo: self.repo.clone(),
            kind,
            name: name.to_string(),
            tag: tag.to_string(),
            digest: None,
        }
    }

    /// The images of one kind, each once.
    fn names(&self, kind: ImageKind) -> Vec<&str> {
        let mut names: Vec<&str> = Vec::new();
        for (image_kind, name) in &self.images {
            if *image_kind == kind && !names.contains(&name.as_str()) {
                names.push(name);
            }
        }
        names
    }
}

/// How one image of a [`PublishPlan`] ended.
#[derive(Debug)]
pub struct PublishOutcome {
    /// The image under the plan's first tag.
    pub image: String,
    pub result: Result<PublishResult, RigError>,
}

/// What every image of one run shares.
struct PublishRun<'a> {
    root: &'a Path,
    client: &'a S3Client,
    plan: &'a PublishPlan,
    system: NixSystem,
    store: CatalogStore<'a>,
    nix_catalog: Catalog,
    /// Out path of every package attr this run publishes.
    built: BTreeMap<String, Result<String, rig_nix::Error>>,
    synced: SyncedCache,
}

struct PublishedLayer {
    name: String,
    store_path: String,
    uploaded: u64,
    size_bytes: u64,
}

/// The tags one image is written under, and what was there before.
struct TagPlan {
    write: Vec<String>,
    /// Tags already carrying this image, with the card they carry.
    unchanged: Vec<(String, ArtifactCard)>,
    /// The card each written tag had, for the systems it carries over.
    previous: HashMap<String, ArtifactCard>,
}

/// Decide which tags to write. `read` returns the card a tag has now.
fn plan_tags(
    tags: &[String],
    probe: TagProbe,
    read: impl Fn(&str) -> Result<Option<ArtifactCard>, RigError>,
    is_same: impl Fn(&ArtifactCard) -> bool,
) -> Result<TagPlan, RigError> {
    let mut plan = TagPlan {
        write: Vec::new(),
        unchanged: Vec::new(),
        previous: HashMap::new(),
    };
    match probe {
        TagProbe::Each => {
            for tag in tags {
                match read(tag)? {
                    Some(card) if is_same(&card) => plan.unchanged.push((tag.clone(), card)),
                    card => {
                        plan.write.push(tag.clone());
                        if let Some(card) = card {
                            plan.previous.insert(tag.clone(), card);
                        }
                    }
                }
            }
        }
        TagProbe::Primary => {
            let primary = tags.first().expect("normalized tags are not empty");
            match read(primary)? {
                Some(card) if is_same(&card) => plan.unchanged.push((primary.clone(), card)),
                card => {
                    plan.write = tags.to_vec();
                    if let Some(card) = card {
                        for tag in tags {
                            plan.previous.insert(tag.clone(), card.clone());
                        }
                    }
                }
            }
        }
    }
    Ok(plan)
}

/// Images published at once. The slow parts are uploads and card writes, so
/// this bounds open connections and NAR compression, not evaluation.
const PUBLISH_WORKERS: usize = 8;

/// Run `f` over `items` on at most [`PUBLISH_WORKERS`] threads, keeping order.
fn in_parallel<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let mut done: Vec<(usize, R)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..PUBLISH_WORKERS.min(items.len()))
            .map(|_| {
                scope.spawn(|| {
                    let mut results = Vec::new();
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(index) else {
                            return results;
                        };
                        results.push((index, f(item)));
                    }
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().expect("publish thread panicked"))
            .collect()
    });
    done.sort_by_key(|(index, _)| *index);
    done.into_iter().map(|(_, result)| result).collect()
}

/// The `versions` list a card carries: every tag this publish writes first (in
/// order, stamped with this run's size), then the older versions whose tag is
/// not being rewritten.
fn next_card_versions(
    tags: &[String],
    previous: Vec<CardVersion>,
    size_bytes: u64,
) -> Vec<CardVersion> {
    let published_at = now_rfc3339_millis();
    let written: Vec<CardVersion> = tags
        .iter()
        .map(|tag| CardVersion {
            tag: tag.clone(),
            published_at: published_at.clone(),
            size_bytes,
        })
        .collect();
    written
        .into_iter()
        .chain(
            previous
                .into_iter()
                .filter(|version| !tags.contains(&version.tag)),
        )
        .collect()
}

/// This publish's pull size for a layer, falling back to the size that layer's
/// card carries when this publish has no cache figure for it.
fn published_layer_size(sizes: &CardPullSizes, published: &PublishedLayer) -> u64 {
    sizes
        .size_by_name
        .get(&published.name)
        .copied()
        .unwrap_or(published.size_bytes)
}

fn layer_attr(name: &str) -> String {
    format!("layers-{name}-root")
}

fn agent_root_attr(name: &str) -> String {
    format!("agents-{name}-root")
}

fn agent_home_attr(name: &str) -> String {
    format!("agents-{name}")
}

impl PublishRun<'_> {
    fn built_path(&self, attr: &str) -> Result<String, RigError> {
        match self.built.get(attr) {
            Some(Ok(path)) => Ok(path.clone()),
            Some(Err(err)) => Err(RigError::new(err.to_string())),
            None => Err(RigError::new(format!("{attr} was not built"))),
        }
    }

    /// Say which tags stay as they are, and refresh their pages. The page the
    /// home links to is refreshed too, unless this run moves the home's link.
    fn keep_unchanged(
        &self,
        kind: ImageKind,
        name: &str,
        store_path: &str,
        tags: &TagPlan,
    ) -> Result<(), RigError> {
        let shown = if store_path.is_empty() {
            "no storePath"
        } else {
            store_path
        };
        let whole = tags.write.is_empty();
        if whole {
            log(&format!("{} {name}: unchanged ({shown})", kind.as_str()));
        }
        let entry = if whole {
            self.store.entry(kind, name)?
        } else {
            None
        };
        for (tag, card) in &tags.unchanged {
            if !whole {
                log(&format!(
                    "{} {name}:{tag}: unchanged ({shown})",
                    kind.as_str()
                ));
            }
            let reference = self.plan.reference(kind, name, tag);
            refresh_unchanged(self.client, &reference, card, entry.as_ref(), &self.synced)?;
        }
        Ok(())
    }

    /// The closures the read cards name are in the remote cache already. What a
    /// new image shares with them is not probed again.
    fn trust_published(&self, tags: &TagPlan) {
        let cards = tags.unchanged.iter().map(|(_, card)| card);
        for card in cards.chain(tags.previous.values()) {
            let Some(closure) = try_closure_for_system(card, self.system) else {
                continue;
            };
            let paths = [closure.store_path, closure.materialize_store_path];
            for path in paths.into_iter().flatten() {
                self.synced.trust(&path);
            }
        }
    }

    fn versions(&self, kind: ImageKind, name: &str) -> Result<Vec<CardVersion>, RigError> {
        Ok(self
            .store
            .entry(kind, name)?
            .map(|entry| entry.versions)
            .unwrap_or_default())
    }

    fn publish_layer(&self, name: &str) -> Result<PublishedLayer, RigError> {
        let layer = self
            .nix_catalog
            .layers
            .get(name)
            .ok_or_else(|| layer_missing(name))?;
        let repo = self.plan.repo.as_str();
        let store_path = if layer.packages.is_empty() {
            String::new()
        } else {
            self.built_path(&layer_attr(name))?
        };
        let source = LayerSource::resolve(self.root, layer)?;

        let tags = plan_tags(
            &self.plan.tags,
            self.plan.probe,
            |tag| {
                read_remote_card(
                    self.client,
                    &self.plan.reference(ImageKind::Layer, name, tag),
                )
            },
            |card| same_published_layer(card, &store_path, &source.nar_hash, self.system),
        )?;
        self.trust_published(&tags);
        self.keep_unchanged(ImageKind::Layer, name, &store_path, &tags)?;
        if tags.write.is_empty() {
            let size_bytes = tags
                .unchanged
                .first()
                .map_or(0, |(_, card)| card.size_bytes);
            return Ok(PublishedLayer {
                name: name.to_string(),
                store_path,
                uploaded: 0,
                size_bytes,
            });
        }

        let archive = source.archive()?;
        let mut size_bytes = 0u64;
        let mut uploaded = 0u64;
        let mut digest = None;
        if !store_path.is_empty() {
            uploaded = push_paths_to_cache(
                self.client,
                repo,
                std::slice::from_ref(&store_path),
                &self.synced,
            )?;
            size_bytes = local_closure_file_size(&default_cache_dir(), &store_path);
            digest = Some(image_digest(
                ImageKind::Layer,
                name,
                self.system,
                &store_path,
                None,
            )?);
        }

        // One decision for the whole artifact: the file name the card promises and
        // the bytes written under each tag come from this.
        let avatar = avatar_file(self.root, name);
        let versions = next_card_versions(
            &tags.write,
            self.versions(ImageKind::Layer, name)?,
            size_bytes,
        );
        let mut last: Option<ArtifactCard> = None;
        for tag in &tags.write {
            let tag_ref = self.plan.reference(ImageKind::Layer, name, tag);
            let archive_key = format!("{}/{}", object_prefix(&tag_ref), archive.file_name);
            let built = build_layer_card(LayerCardOptions {
                root: self.root,
                repo,
                layer,
                tag,
                nar_hash: None,
                store_path: (!store_path.is_empty()).then_some(store_path.as_str()),
                cache_url: &cache_url(repo),
                size_bytes,
                versions: versions.clone(),
                flake: Some(CardFlake {
                    url: public_object_url(repo, &archive_key),
                    nar_hash: source.nar_hash.clone(),
                }),
            });
            let stamped = stamp_published_card(
                built,
                self.system,
                layer_closure(&store_path, size_bytes, digest.clone()),
                tags.previous.get(tag),
            );
            log(&format!("layer {name}: writing card :{tag}"));
            block_on(
                self.client
                    .put(&archive_key, &archive.bytes, "application/gzip"),
            )?;
            write_card_objects(self.client, &tag_ref, &stamped, &avatar)?;
            last = Some(stamped);
        }
        let card = last.expect("at least one tag");
        self.store.put(&catalog_entry_from_card(&card))?;
        Ok(PublishedLayer {
            name: name.to_string(),
            store_path,
            uploaded,
            size_bytes: card.size_bytes,
        })
    }

    fn publish_agent(
        &self,
        name: &str,
        layers: &BTreeMap<String, Result<PublishedLayer, RigError>>,
    ) -> Result<PublishResult, RigError> {
        let agent = self
            .nix_catalog
            .agents
            .get(name)
            .ok_or_else(|| agent_missing(name))?;
        let layers: Vec<&PublishedLayer> = composed_layers(agent)
            .into_iter()
            .map(|layer| match layers.get(layer) {
                Some(Ok(published)) => Ok(published),
                Some(Err(err)) => Err(RigError::new(format!("layer '{layer}': {err}"))),
                None => Err(layer_missing(layer).into()),
            })
            .collect::<Result<_, RigError>>()?;
        let repo = self.plan.repo.as_str();
        let store_path = self.built_path(&agent_root_attr(name))?;
        let materialize_path = self.built_path(&agent_home_attr(name))?;

        let tags = plan_tags(
            &self.plan.tags,
            self.plan.probe,
            |tag| {
                read_remote_card(
                    self.client,
                    &self.plan.reference(ImageKind::Agent, name, tag),
                )
            },
            |card| {
                same_published_store(
                    Some(card),
                    &store_path,
                    self.system,
                    Some(&materialize_path),
                )
            },
        )?;
        self.trust_published(&tags);
        self.keep_unchanged(ImageKind::Agent, name, &store_path, &tags)?;
        let layers_uploaded: u64 = layers.iter().map(|published| published.uploaded).sum();
        if tags.write.is_empty() {
            return Ok(self.result(ImageKind::Agent, name, store_path, layers_uploaded, &layers));
        }

        let push = |path: &String| {
            push_paths_to_cache(self.client, repo, std::slice::from_ref(path), &self.synced)
        };
        let uploaded = layers_uploaded + push(&store_path)? + push(&materialize_path)?;
        let units = agent_publish_pull_units(
            &layers
                .iter()
                .filter(|published| !published.store_path.is_empty())
                .map(|published| (published.name.clone(), published.store_path.clone()))
                .collect::<Vec<_>>(),
            &store_path,
            &materialize_path,
        );
        let sizes = card_pull_sizes(&default_cache_dir(), &units);
        let digest = image_digest(
            ImageKind::Agent,
            name,
            self.system,
            &store_path,
            Some(&materialize_path),
        )?;

        let avatar = avatar_file(self.root, name);
        let versions = next_card_versions(
            &tags.write,
            self.versions(ImageKind::Agent, name)?,
            sizes.size_bytes,
        );
        let mut last: Option<ArtifactCard> = None;
        for tag in &tags.write {
            let layer_refs = layers
                .iter()
                .map(|published| {
                    layer_ref(
                        repo,
                        &published.name,
                        tag,
                        &published.store_path,
                        Some(published_layer_size(&sizes, published)),
                    )
                })
                .collect();
            let built = build_agent_card(AgentCardOptions {
                root: self.root,
                repo,
                agent,
                catalog: &self.nix_catalog,
                tag,
                nar_hash: None,
                store_path: store_path.as_str(),
                materialize_store_path: Some(materialize_path.as_str()),
                cache_url: &cache_url(repo),
                size_bytes: sizes.size_bytes,
                home_size_bytes: Some(sizes.home_size_bytes),
                layer_refs,
                versions: versions.clone(),
            });
            let closure = CardSystemClosure {
                digest: Some(digest.clone()),
                store_path: Some(store_path.clone()),
                materialize_store_path: Some(materialize_path.clone()),
                size_bytes: Some(sizes.size_bytes),
                home_size_bytes: Some(sizes.home_size_bytes),
                layers: Some(
                    layers
                        .iter()
                        .filter(|published| !published.store_path.is_empty())
                        .map(|published| {
                            (
                                published.name.clone(),
                                CardSystemLayer {
                                    store_path: Some(published.store_path.clone()),
                                    size_bytes: Some(published_layer_size(&sizes, published)),
                                },
                            )
                        })
                        .collect(),
                ),
            };
            let stamped = stamp_published_card(built, self.system, closure, tags.previous.get(tag));
            log(&format!("agent {name}: writing card :{tag}"));
            let tag_ref = self.plan.reference(ImageKind::Agent, name, tag);
            write_card_objects(self.client, &tag_ref, &stamped, &avatar)?;
            last = Some(stamped);
        }
        self.store
            .put(&catalog_entry_from_card(&last.expect("at least one tag")))?;
        Ok(self.result(ImageKind::Agent, name, store_path, uploaded, &layers))
    }

    /// The report for one image. An agent names the layers this run uploaded
    /// something for; a layer published by name always names itself.
    fn result(
        &self,
        kind: ImageKind,
        name: &str,
        store_path: String,
        uploaded: u64,
        layers: &[&PublishedLayer],
    ) -> PublishResult {
        let reference = self
            .plan
            .reference(kind, name, primary_tag(&self.plan.tags));
        let layers_published = match kind {
            ImageKind::Layer => vec![name.to_string()],
            ImageKind::Agent => uploaded_layers(layers),
        };
        PublishResult {
            image: format_image_ref(&reference),
            website: website_url(&reference),
            store_path,
            cache_url: cache_url(&self.plan.repo),
            uploaded,
            layers_published,
        }
    }
}

/// Names of the layers this run uploaded something for. A layer whose NARs were
/// all in the cache already stays out.
fn uploaded_layers(layers: &[&PublishedLayer]) -> Vec<String> {
    layers
        .iter()
        .filter(|published| published.uploaded > 0)
        .map(|published| published.name.clone())
        .collect()
}

/// The tag a publish is reported under: `latest` when it is one of them.
fn primary_tag(tags: &[String]) -> &str {
    tags.iter()
        .find(|tag| *tag == "latest")
        .or(tags.first())
        .map_or("latest", String::as_str)
}

/// The layers an agent composes, each once, in compose order.
fn composed_layers(agent: &AgentMeta) -> Vec<&str> {
    let mut names: Vec<&str> = Vec::new();
    for name in &agent.compose {
        if !names.contains(&name.as_str()) {
            names.push(name);
        }
    }
    names
}

/// Encode the image for `roots` and return its manifest digest. Layers are
/// cached per store path, so a path already encoded (by an earlier publish,
/// or by another image sharing it) costs nothing.
pub fn image_digest(
    kind: ImageKind,
    name: &str,
    system: NixSystem,
    store_path: &str,
    materialize_store_path: Option<&str>,
) -> Result<String, RigError> {
    let config = rig_core::oci::image::ImageConfig {
        kind: match kind {
            ImageKind::Agent => "agent".into(),
            ImageKind::Layer => "layer".into(),
        },
        name: name.to_string(),
        system: system.as_str().to_string(),
        store_path: Some(store_path.to_string()),
        materialize_store_path: materialize_store_path.map(str::to_string),
    };
    log(&format!("{name}: encoding image layers"));
    let blobs = rig_core::oci::image::BlobStore::in_cache(&rig_nix::command::cache_dir());
    let manifest = rig_core::oci::image::image_from_store(&blobs, &config, None, None)?;
    Ok(rig_core::oci::image::manifest_digest(&manifest))
}

fn layer_closure(store_path: &str, size_bytes: u64, digest: Option<String>) -> CardSystemClosure {
    CardSystemClosure {
        digest,
        store_path: (!store_path.is_empty()).then_some(store_path.to_string()),
        size_bytes: Some(size_bytes),
        ..CardSystemClosure::default()
    }
}

/// Publish every image of `plan`: the layers first (named ones and those the
/// agents compose, each once), then the agents, several at a time.
///
/// The workspace is evaluated once and everything is built together. One image
/// that fails does not stop the others; its outcome carries the error. The
/// error return is for what no image can do without: the evaluation, the
/// credentials, the catalog.
///
/// `on_published` gets the outcomes before the catalog is written.
pub fn publish_images(
    root: &Path,
    plan: &PublishPlan,
    on_published: impl FnOnce(&[PublishOutcome]),
) -> Result<Vec<PublishOutcome>, RigError> {
    let system = match plan.system {
        Some(system) => system,
        None => host_nix_system()?,
    };
    log("loading S3 credentials");
    let client = S3Client::for_repo(&plan.repo, load_s3_credentials(root)?)?;

    let agents: Vec<&str> = plan.names(ImageKind::Agent);
    let named_layers: Vec<&str> = plan.names(ImageKind::Layer);
    log(&format!(
        "evaluating {} agents and {} layers",
        agents.len(),
        named_layers.len()
    ));
    let nix_catalog = eval_catalog(root)?;
    let mut layers = named_layers;
    for agent in agents
        .iter()
        .filter_map(|name| nix_catalog.agents.get(*name))
    {
        for layer in composed_layers(agent) {
            if !layers.contains(&layer) {
                layers.push(layer);
            }
        }
    }
    let layers: Vec<String> = layers.into_iter().map(str::to_string).collect();

    let mut attrs: Vec<String> = layers
        .iter()
        .filter(|name| {
            nix_catalog
                .layers
                .get(*name)
                .is_some_and(|layer| !layer.packages.is_empty())
        })
        .map(|name| layer_attr(name))
        .collect();
    for name in &agents {
        if nix_catalog.agents.contains_key(*name) {
            attrs.push(agent_root_attr(name));
            attrs.push(agent_home_attr(name));
        }
    }
    log(&format!("building {} packages", attrs.len()));
    let built = build_out_paths(root, &attrs, system)?;

    let run = PublishRun {
        root,
        client: &client,
        plan,
        system,
        store: CatalogStore::new(&client, &plan.repo),
        nix_catalog,
        built,
        synced: SyncedCache::default(),
    };
    let published: BTreeMap<String, Result<PublishedLayer, RigError>> = layers
        .iter()
        .cloned()
        .zip(in_parallel(&layers, |name| run.publish_layer(name)))
        .collect();
    let agent_results = in_parallel(&agents, |name| run.publish_agent(name, &published));
    let mut agent_results = agents.iter().zip(agent_results).collect::<HashMap<_, _>>();

    let outcomes: Vec<PublishOutcome> = plan
        .images
        .iter()
        .map(|(kind, name)| PublishOutcome {
            image: format_image_ref(&plan.reference(*kind, name, primary_tag(&plan.tags))),
            result: match kind {
                ImageKind::Agent => agent_results
                    .remove(&name.as_str())
                    .unwrap_or_else(|| Err(agent_missing(name).into())),
                ImageKind::Layer => match &published[name] {
                    Ok(layer) => Ok(run.result(
                        ImageKind::Layer,
                        name,
                        layer.store_path.clone(),
                        layer.uploaded,
                        &[],
                    )),
                    Err(err) => Err(RigError::new(err.to_string())),
                },
            },
        })
        .collect();
    on_published(&outcomes);
    log("writing catalog");
    run.store.rebuild(root)?;
    Ok(outcomes)
}

/// Every catalog layer and agent, under every requested tag; the first tag is
/// the one that decides whether an image changed.
///
/// Entries that opt out of catalog-wide publishing are skipped, and so is every
/// agent that composes one: an agent root merges its composed layers' packages,
/// so publishing such an agent would build the opted-out layer anyway.
/// `rig publish <ref>` by name still works for any of them.
pub fn plan_publish_all(
    root: &Path,
    repo: &str,
    tags: &[String],
    system: Option<NixSystem>,
) -> Result<PublishPlan, RigError> {
    // The whole catalog, which `publish_images` reads next: evaluated once.
    let catalog = eval_catalog(root)?;
    let selection = bulk_publish_selection(
        &layer_infos(root, catalog.layers),
        &agent_infos(root, catalog.agents),
    );
    for skipped in &selection.skipped {
        log(&format!(
            "skip {} {}: {}",
            skipped.kind.as_str(),
            skipped.name,
            skipped.reason
        ));
    }
    let layers = selection.layers.into_iter();
    let agents = selection.agents.into_iter();
    Ok(PublishPlan {
        repo: parse_image_ref(
            &format!("{}/layers/any:latest", repo.trim_end_matches('/')),
            None,
            ImageKind::Layer,
        )?
        .repo,
        images: layers
            .map(|name| (ImageKind::Layer, name))
            .chain(agents.map(|name| (ImageKind::Agent, name)))
            .collect(),
        tags: normalize_publish_tags(tags),
        probe: TagProbe::Primary,
        system,
    })
}

/// What a catalog-wide publish covers, and what it left out.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BulkPublishSelection {
    /// Layer names to publish, in catalog order.
    pub layers: Vec<String>,
    /// Agent names to publish, in catalog order.
    pub agents: Vec<String>,
    /// Entries left out, in catalog order (layers first).
    pub skipped: Vec<BulkPublishSkip>,
}

/// One catalog entry left out of a catalog-wide publish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BulkPublishSkip {
    pub kind: ImageKind,
    pub name: String,
    pub reason: String,
}

/// Which catalog entries `rig publish --all` covers.
///
/// A layer with `publish = false` is skipped, as is every agent whose compose
/// reaches it. A layer that composes an opted-out layer still publishes: its
/// root carries only its own `packages` (`modules/agent/session-root.nix`),
/// while an agent root merges the composed layers' packages, which is why the
/// agents follow the layer out.
pub fn bulk_publish_selection(layers: &[LayerInfo], agents: &[AgentInfo]) -> BulkPublishSelection {
    let mut selection = BulkPublishSelection::default();
    let mut skipped_layers: Vec<String> = Vec::new();
    for layer in layers {
        if layer.publish {
            selection.layers.push(layer.name.clone());
        } else {
            skipped_layers.push(layer.name.clone());
            selection.skipped.push(BulkPublishSkip {
                kind: ImageKind::Layer,
                name: layer.name.clone(),
                reason: "publish = false".to_string(),
            });
        }
    }
    for agent in agents {
        let inherited: Vec<String> = agent
            .compose
            .iter()
            .filter(|dep| pulls_skipped_layer(dep.as_str(), layers, &skipped_layers))
            .cloned()
            .collect();
        if !agent.publish {
            selection.skipped.push(BulkPublishSkip {
                kind: ImageKind::Agent,
                name: agent.name.clone(),
                reason: "publish = false".to_string(),
            });
        } else if !inherited.is_empty() {
            selection.skipped.push(BulkPublishSkip {
                kind: ImageKind::Agent,
                name: agent.name.clone(),
                reason: format!("composes {}", inherited.join(", ")),
            });
        } else {
            selection.agents.push(agent.name.clone());
        }
    }
    selection
}

/// Whether composing `name` pulls a skipped layer's packages into the root
/// being published: true when `name` is skipped, or composes one directly or
/// through another layer.
fn pulls_skipped_layer(name: &str, layers: &[LayerInfo], skipped: &[String]) -> bool {
    let mut pending = vec![name];
    let mut seen: Vec<&str> = Vec::new();
    while let Some(current) = pending.pop() {
        if skipped.iter().any(|skip| skip.as_str() == current) {
            return true;
        }
        if seen.contains(&current) {
            continue;
        }
        seen.push(current);
        if let Some(layer) = layers.iter().find(|layer| layer.name == current) {
            pending.extend(layer.compose.iter().map(String::as_str));
        }
    }
    false
}

// ---------------------------------------------------------------------------
// repo remove
// ---------------------------------------------------------------------------

/// Resolved `rig repo remove <target>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoRemoveTarget {
    pub repo: String,
    pub kind: ImageKind,
    pub name: String,
}

fn host_prefix_regex() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+/").unwrap())
}

fn kind_path_regex() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^(layers|agents)/([^/:]+)(?::[^/]*)?$").unwrap())
}

/// Resolve a full/short image ref, a kind path, or a bare catalog name.
pub fn resolve_repo_remove_target(
    raw: &str,
    default_repo: &str,
    catalog: &RepoCatalog,
) -> Result<RepoRemoveTarget, RigError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(RigError::new("empty name"));
    }
    if let Some(caps) = kind_path_regex().captures(trimmed) {
        return Ok(RepoRemoveTarget {
            repo: default_repo.to_string(),
            kind: if &caps[1] == "layers" {
                ImageKind::Layer
            } else {
                ImageKind::Agent
            },
            name: caps[2].to_string(),
        });
    }
    let has_scheme = trimmed.starts_with("s3://")
        || trimmed
            .get(..7)
            .is_some_and(|h| h.eq_ignore_ascii_case("http://"))
        || trimmed
            .get(..8)
            .is_some_and(|h| h.eq_ignore_ascii_case("https://"));
    if has_scheme || host_prefix_regex().is_match(trimmed) {
        let reference = parse_image_ref(trimmed, Some(default_repo), ImageKind::Agent)?;
        return Ok(RepoRemoveTarget {
            repo: reference.repo,
            kind: reference.kind,
            name: reference.name,
        });
    }
    let name = match trimmed.rfind(':') {
        Some(at) if at > 0 => &trimmed[..at],
        _ => trimmed,
    };
    let in_layers = catalog.layers.iter().any(|entry| entry.name == name);
    let in_agents = catalog.agents.iter().any(|entry| entry.name == name);
    if in_layers && in_agents {
        return Err(RigError::new(format!(
            "'{name}' is both a layer and an agent; use layers/{name} or agents/{name}"
        )));
    }
    if in_layers {
        return Ok(RepoRemoveTarget {
            repo: default_repo.to_string(),
            kind: ImageKind::Layer,
            name: name.to_string(),
        });
    }
    if in_agents {
        return Ok(RepoRemoveTarget {
            repo: default_repo.to_string(),
            kind: ImageKind::Agent,
            name: name.to_string(),
        });
    }
    Err(RigError::new(format!(
        "'{name}' not found in {default_repo}; use layers/{name} or agents/{name}"
    )))
}

/// Result of [`remove_repo_artifact`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveRepoResult {
    pub repo: String,
    pub kind: ImageKind,
    pub name: String,
    pub deleted: Vec<String>,
    pub catalog_entry_removed: bool,
    pub dry_run: bool,
}

/// Delete a published artifact's card objects, flake archive, and catalog entry.
/// NAR cache objects are left in place (shared across images).
pub fn remove_repo_artifact(
    root: &Path,
    client: &S3Client,
    repo: &str,
    kind: ImageKind,
    name: &str,
    dry_run: bool,
) -> Result<RemoveRepoResult, RigError> {
    let store = CatalogStore::new(client, repo);
    let entry = store.entry(kind, name)?;

    let mut tags: BTreeSet<String> = BTreeSet::new();
    tags.insert("latest".to_string());
    if let Some(entry) = &entry {
        tags.insert(entry.latest.clone());
        for version in &entry.versions {
            tags.insert(version.tag.clone());
        }
    }

    let mut keys: BTreeSet<String> = BTreeSet::new();
    for tag in &tags {
        let reference = ImageRef {
            repo: repo.to_string(),
            kind,
            name: name.to_string(),
            tag: tag.clone(),
            digest: None,
        };
        let prefix = object_prefix(&reference);
        keys.insert(prefix.clone());
        keys.insert(format!("{prefix}/card.json"));
        keys.insert(format!("{prefix}/avatar.png"));
        keys.insert(format!("{prefix}/avatar.svg"));
        if let Some(raw) = s3_read_text(client, &format!("{prefix}/card.json"))? {
            if let Ok(card) = serde_json::from_str::<ArtifactCard>(&raw) {
                if let Some(avatar) = card.avatar_url.rsplit('/').next() {
                    if !avatar.is_empty() {
                        keys.insert(format!("{prefix}/{avatar}"));
                    }
                }
                if let Some(flake) = card
                    .flake
                    .as_ref()
                    .and_then(|flake| flake.url.rsplit('/').next())
                {
                    if !flake.is_empty() {
                        keys.insert(format!("{prefix}/{flake}"));
                    }
                }
            }
        }
    }

    let mut deleted = Vec::new();
    for key in &keys {
        if dry_run {
            log(&format!("would delete {key}"));
            continue;
        }
        block_on(client.delete(key))?;
        log(&format!("deleted {key}"));
        deleted.push(key.clone());
    }

    let catalog_entry_removed = entry.is_some();
    if catalog_entry_removed && !dry_run {
        store.remove(kind, name)?;
        store.rebuild(root)?;
    }

    Ok(RemoveRepoResult {
        repo: repo.to_string(),
        kind,
        name: name.to_string(),
        deleted,
        catalog_entry_removed,
        dry_run,
    })
}

/// Load S3 credentials for a repo and build a client.
pub fn s3_client_for_repo(repo: &str, creds: S3Credentials) -> Result<S3Client, RigError> {
    S3Client::for_repo(repo, creds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::card::CardSystemClosure;
    use std::collections::BTreeMap;

    use crate::registry::pull::{RegistryDecl, RegistryLayers};
    use crate::registry::test_support::{StubS3, TempTree};

    fn layer(name: &str, compose: &[&str], publish: bool) -> LayerInfo {
        LayerInfo {
            name: name.to_string(),
            description: String::new(),
            compose: compose.iter().map(|dep| dep.to_string()).collect(),
            publish,
            path: std::path::PathBuf::from(format!("layers/{name}")),
        }
    }

    fn agent(name: &str, compose: &[&str], publish: bool) -> AgentInfo {
        AgentInfo {
            name: name.to_string(),
            compose: compose.iter().map(|dep| dep.to_string()).collect(),
            publish,
            path: std::path::PathBuf::from(format!("agents/{name}")),
        }
    }

    fn skipped_names(selection: &BulkPublishSelection) -> Vec<String> {
        selection
            .skipped
            .iter()
            .map(|skip| format!("{}:{}", skip.kind.as_str(), skip.name))
            .collect()
    }

    #[test]
    fn an_unchanged_image_refreshes_the_page_the_home_links_to() {
        let s3 = StubS3::start();
        let reference = |tag: &str| ImageRef {
            repo: "https://repo.slopkit.dev".to_string(),
            kind: ImageKind::Layer,
            name: "base".to_string(),
            tag: tag.to_string(),
            digest: None,
        };
        let card = |tag: &str| ArtifactCard {
            kind: ImageKind::Layer,
            name: "base".to_string(),
            tag: tag.to_string(),
            repo: "https://repo.slopkit.dev".to_string(),
            ..ArtifactCard::default()
        };
        for tag in ["latest", "abc12345", "old00000"] {
            // Compact, so a rewritten card (pretty-printed) would show.
            let json = serde_json::to_string(&card(tag)).unwrap();
            s3.put(&format!("layers/base/tags/{tag}/card.json"), &json);
            s3.put(&format!("layers/base/tags/{tag}"), "an old page");
        }
        let entry = RepoCatalogEntry {
            kind: ImageKind::Layer,
            name: "base".to_string(),
            latest: "abc12345".to_string(),
            ..RepoCatalogEntry::default()
        };

        let synced = SyncedCache::default();
        let refresh = |synced: &SyncedCache| {
            refresh_unchanged(
                &s3.client,
                &reference("latest"),
                &card("latest"),
                Some(&entry),
                synced,
            )
            .unwrap();
        };
        refresh(&synced);
        let page = |tag: &str| s3.get(&format!("layers/base/tags/{tag}")).unwrap();
        assert_eq!(page("latest"), render_artifact_card(&card("latest")));
        assert_eq!(page("abc12345"), render_artifact_card(&card("abc12345")));
        assert_eq!(page("old00000"), "an old page");
        // Only the page: the linked tag's card is not this run's to write.
        assert_eq!(
            page("abc12345/card.json"),
            serde_json::to_string(&card("abc12345")).unwrap()
        );

        // The next agent composing this layer writes nothing again.
        s3.put("layers/base/tags/abc12345", "untouched");
        refresh(&synced);
        assert_eq!(page("abc12345"), "untouched");

        // A linked card this CLI cannot read does not stop the publish.
        s3.put("layers/base/tags/abc12345/card.json", "not a card");
        refresh(&SyncedCache::default());
        assert_eq!(page("abc12345"), "untouched");
    }

    #[test]
    fn bulk_publish_covers_everything_by_default() {
        let layers = vec![layer("base", &[], true), layer("git", &["base"], true)];
        let agents = vec![agent("devops", &["base", "git"], true)];
        let selection = bulk_publish_selection(&layers, &agents);
        assert_eq!(selection.layers, vec!["base", "git"]);
        assert_eq!(selection.agents, vec!["devops"]);
        assert!(selection.skipped.is_empty());
    }

    #[test]
    fn bulk_publish_leaves_out_an_opted_out_layer_and_the_agents_that_need_it() {
        let layers = vec![
            layer("agent-browser", &["chromium"], true),
            layer("base", &[], true),
            layer("chromium", &[], false),
            layer("on-browser", &["agent-browser"], true),
        ];
        let agents = vec![
            agent("deepwriter", &["base"], true),
            agent("wito", &["base", "agent-browser", "chromium"], true),
        ];
        let selection = bulk_publish_selection(&layers, &agents);
        // A layer root carries only that layer's own packages, so a layer that
        // composes the opted-out one still publishes.
        assert_eq!(
            selection.layers,
            vec!["agent-browser", "base", "on-browser"]
        );
        assert_eq!(selection.agents, vec!["deepwriter"]);
        assert_eq!(
            skipped_names(&selection),
            vec!["layer:chromium", "agent:wito"]
        );
        let reasons: Vec<&str> = selection
            .skipped
            .iter()
            .map(|skip| skip.reason.as_str())
            .collect();
        assert_eq!(
            reasons,
            vec!["publish = false", "composes agent-browser, chromium"]
        );
    }

    #[test]
    fn bulk_publish_follows_a_layer_chain_to_the_agent() {
        // The agent's resolved compose list may name only the intermediate
        // layer; the walk still finds the opted-out one behind it.
        let layers = vec![
            layer("base", &[], true),
            layer("browser", &["chromium"], true),
            layer("chromium", &[], false),
        ];
        let agents = vec![agent("wito", &["base", "browser"], true)];
        let selection = bulk_publish_selection(&layers, &agents);
        assert_eq!(selection.layers, vec!["base", "browser"]);
        assert!(selection.agents.is_empty());
        assert_eq!(
            skipped_names(&selection),
            vec!["layer:chromium", "agent:wito"]
        );
        assert_eq!(selection.skipped[1].reason, "composes browser");
    }

    #[test]
    fn bulk_publish_honours_an_opted_out_agent() {
        let layers = vec![layer("base", &[], true)];
        let agents = vec![
            agent("quiet", &["base"], false),
            agent("loud", &["base"], true),
        ];
        let selection = bulk_publish_selection(&layers, &agents);
        assert_eq!(selection.layers, vec!["base"]);
        assert_eq!(selection.agents, vec!["loud"]);
        assert_eq!(skipped_names(&selection), vec!["agent:quiet"]);
    }

    fn cfg_with_layer_registry(registry: &str, base_url: &str) -> KitConfig {
        let mut registries = std::collections::BTreeMap::new();
        registries.insert(
            registry.to_string(),
            RegistryDecl {
                layers: Some(RegistryLayers {
                    base_url: base_url.to_string(),
                }),
            },
        );
        KitConfig {
            registries,
            repositories: Vec::new(),
        }
    }

    fn empty_repo() -> RepoCatalog {
        rig_core::registry::catalog::empty_catalog("https://repo.slopkit.dev")
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn publish_arguments_that_do_not_name_images_are_refused() {
        let error = |references: &[&str], all: bool, tags: &[&str]| {
            parse_publish_args(&strings(references), all, &strings(tags), None)
                .unwrap_err()
                .message
        };
        assert_eq!(
            error(&[], false, &["dev"]),
            "publish requires an image or --all <repo>"
        );
        for repo in [&[][..], &["   "][..]] {
            assert_eq!(
                error(repo, true, &[]),
                "publish --all requires a repository (https://repo.slopkit.dev)"
            );
        }
        assert_eq!(
            error(&["https://repo.slopkit.dev", "x"], true, &[]),
            "publish --all takes one repository, not images"
        );
        for tagged in [
            "repo.slopkit.dev/x:1",
            "https://repo.slopkit.dev/agents/x/tags/1",
        ] {
            assert_eq!(
                error(&["repo.slopkit.dev/y", tagged], false, &["dev"]),
                format!("'{tagged}' names a tag and --tag does too: use one of them")
            );
        }
    }

    #[test]
    fn publish_arguments_name_images_or_a_repository() {
        assert_eq!(
            parse_publish_args(
                &strings(&["repo.slopkit.dev/x", "repo.slopkit.dev/y"]),
                false,
                &strings(&["latest", "abc"]),
                None
            )
            .unwrap(),
            PublishRequest::Images {
                images: strings(&["repo.slopkit.dev/x", "repo.slopkit.dev/y"]),
                tags: strings(&["latest", "abc"]),
                system: None,
            }
        );
        assert_eq!(
            parse_publish_args(
                &strings(&["https://repo.slopkit.dev"]),
                true,
                &strings(&["1", "1", ""]),
                Some("aarch64-linux"),
            )
            .unwrap(),
            PublishRequest::All {
                repo: "https://repo.slopkit.dev".to_string(),
                tags: strings(&["1"]),
                system: Some(NixSystem::Aarch64Linux),
            }
        );
    }

    #[test]
    fn images_published_together_share_a_repository_and_their_tags() {
        let image = |raw: &str| parse_image_ref(raw, None, ImageKind::Agent).unwrap();
        let one = plan_named_images(&[image("repo.slopkit.dev/x:1")], &[], None).unwrap();
        assert_eq!(one.tags, ["1"]);
        assert_eq!(one.probe, TagProbe::Each);

        let both = [
            image("repo.slopkit.dev/agents/x"),
            image("repo.slopkit.dev/layers/base"),
        ];
        let plan = plan_named_images(&both, &strings(&["latest", "abc"]), None).unwrap();
        assert_eq!(plan.tags, ["latest", "abc"]);
        assert_eq!(plan.names(ImageKind::Agent), ["x"]);
        assert_eq!(plan.names(ImageKind::Layer), ["base"]);

        let tags = plan_named_images(
            &[image("repo.slopkit.dev/x:1"), image("repo.slopkit.dev/y:2")],
            &[],
            None,
        );
        assert!(tags.unwrap_err().message.contains("share their tags"));
        let repos = plan_named_images(
            &[image("repo.slopkit.dev/x"), image("s3://bucket/agents/y")],
            &[],
            None,
        );
        assert!(repos.unwrap_err().message.contains("one repository"));
    }

    fn card_with(description: &str) -> ArtifactCard {
        ArtifactCard {
            description: description.to_string(),
            ..ArtifactCard::default()
        }
    }

    fn planned(probe: TagProbe, latest: Option<&str>, commit: Option<&str>) -> TagPlan {
        plan_tags(
            &strings(&["latest", "abc"]),
            probe,
            |tag| Ok(if tag == "latest" { latest } else { commit }.map(card_with)),
            |card| card.description == "same",
        )
        .unwrap()
    }

    #[test]
    fn a_named_publish_writes_every_tag_that_is_not_there_yet() {
        let unchanged = |plan: &TagPlan| -> Vec<String> {
            plan.unchanged.iter().map(|(tag, _)| tag.clone()).collect()
        };
        // The image did not move, but this commit has no tag for it yet.
        let plan = planned(TagProbe::Each, Some("same"), None);
        assert_eq!(plan.write, ["abc"]);
        assert_eq!(unchanged(&plan), ["latest"]);
        assert!(plan.previous.is_empty());
        // A retry of a published commit writes nothing.
        let plan = planned(TagProbe::Each, Some("same"), Some("same"));
        assert!(plan.write.is_empty());
        assert_eq!(unchanged(&plan), ["latest", "abc"]);
        // A written tag keeps what its own card knew, not another tag's.
        let plan = planned(TagProbe::Each, Some("old"), None);
        assert_eq!(plan.write, ["latest", "abc"]);
        assert_eq!(plan.previous["latest"].description, "old");
        assert!(!plan.previous.contains_key("abc"));
    }

    #[test]
    fn a_catalog_wide_publish_follows_the_first_tag() {
        let plan = planned(TagProbe::Primary, Some("same"), None);
        assert!(plan.write.is_empty());
        let plan = planned(TagProbe::Primary, Some("old"), Some("same"));
        assert_eq!(plan.write, ["latest", "abc"]);
        assert_eq!(plan.previous["abc"].description, "old");
    }

    #[test]
    fn parallel_work_keeps_its_order_and_its_failures_apart() {
        let items: Vec<usize> = (0..50).collect();
        let results = in_parallel(&items, |item| {
            std::thread::sleep(std::time::Duration::from_micros((50 - *item as u64) * 20));
            if item % 7 == 0 {
                Err(*item)
            } else {
                Ok(*item)
            }
        });
        for (index, result) in results.into_iter().enumerate() {
            assert_eq!(result.unwrap_or_else(|item| item), index);
        }
        assert!(in_parallel(&Vec::<usize>::new(), |item| *item).is_empty());
    }

    #[test]
    fn removing_an_image_leaves_the_others_in_the_catalog() {
        let s3 = StubS3::start();
        let tree = TempTree::new("remove-artifact");
        let repo = "https://repo.slopkit.dev";
        let store = CatalogStore::new(&s3.client, repo);
        for name in ["dev", "ops"] {
            store
                .put(&RepoCatalogEntry {
                    kind: ImageKind::Agent,
                    name: name.to_string(),
                    latest: "1".to_string(),
                    ..RepoCatalogEntry::default()
                })
                .unwrap();
        }
        s3.put("agents/dev/tags/1/card.json", "{}");
        let remove = |dry_run| {
            remove_repo_artifact(
                tree.path(),
                &s3.client,
                repo,
                ImageKind::Agent,
                "dev",
                dry_run,
            )
            .unwrap()
        };
        assert!(remove(true).catalog_entry_removed);
        assert!(s3.get("agents/dev/tags/1/card.json").is_some());
        assert!(remove(false).catalog_entry_removed);
        assert!(s3.get("agents/dev/tags/1/card.json").is_none());
        let catalog = store.load().unwrap();
        assert_eq!(catalog.agents.len(), 1);
        assert_eq!(catalog.agents[0].name, "ops");
    }

    #[test]
    fn format_publish_line_exact() {
        let same = PublishResult {
            image: "https://repo.slopkit.dev/agents/x/tags/latest".into(),
            website: "https://repo.slopkit.dev/agents/x/tags/latest".into(),
            store_path: "/nix/store/a".into(),
            cache_url: "https://repo.slopkit.dev/cache".into(),
            uploaded: 3,
            layers_published: vec!["base".into(), "git".into()],
        };
        assert_eq!(
            format_publish_line(&same),
            "published https://repo.slopkit.dev/agents/x/tags/latest storePath=/nix/store/a cache=https://repo.slopkit.dev/cache uploaded=3 layers=base,git"
        );

        let different = PublishResult {
            image: "s3://bucket/agents/x/tags/1".into(),
            website: "https://bucket.s3.amazonaws.com/agents/x/tags/1".into(),
            store_path: String::new(),
            cache_url: "c".into(),
            uploaded: 0,
            layers_published: Vec::new(),
        };
        assert_eq!(
            format_publish_line(&different),
            "published https://bucket.s3.amazonaws.com/agents/x/tags/1 image=s3://bucket/agents/x/tags/1 storePath= cache=c uploaded=0 layers=(none new)"
        );
    }

    fn card_version(tag: &str, size_bytes: u64, second: u64) -> CardVersion {
        CardVersion {
            tag: tag.into(),
            published_at: format!("2026-01-01T00:00:0{second}.000Z"),
            size_bytes,
        }
    }

    fn published_layer(name: &str, uploaded: u64, card_size: u64) -> PublishedLayer {
        PublishedLayer {
            name: name.into(),
            store_path: format!("/nix/store/{name}"),
            uploaded,
            size_bytes: card_size,
        }
    }

    /// Publish the layer `demo` from `root` as `latest`, with nothing built: a
    /// layer without packages has only its source.
    fn publish_demo(s3: &StubS3, root: &Path, system: NixSystem) -> ArtifactCard {
        let plan = PublishPlan {
            repo: "https://repo.slopkit.dev".to_string(),
            images: vec![(ImageKind::Layer, "demo".to_string())],
            tags: strings(&["latest"]),
            probe: TagProbe::Primary,
            system: Some(system),
        };
        let layer = rig_nix::eval::LayerMeta {
            name: "demo".to_string(),
            dir: root.join("layers/demo").to_string_lossy().into_owned(),
            ..Default::default()
        };
        let run = PublishRun {
            root,
            client: &s3.client,
            plan: &plan,
            system,
            store: CatalogStore::new(&s3.client, &plan.repo),
            nix_catalog: Catalog {
                layers: BTreeMap::from([("demo".to_string(), layer)]),
                ..Catalog::default()
            },
            built: BTreeMap::new(),
            synced: SyncedCache::default(),
        };
        run.publish_layer("demo").unwrap();
        serde_json::from_str(&s3.get("layers/demo/tags/latest/card.json").unwrap()).unwrap()
    }

    #[test]
    fn a_layer_is_published_again_when_only_its_text_changed() {
        if rig_nix::bin::resolve_nix().is_err() {
            eprintln!("skipping a_layer_is_published_again_when_only_its_text_changed: no nix");
            return;
        }
        let s3 = StubS3::start();
        let tree = TempTree::new("publish-text");
        tree.write(
            "layers/demo/flake.nix",
            "{ outputs = { self, ... }: { layer = import ./default.nix; }; }\n",
        );
        tree.write(
            "layers/demo/default.nix",
            "{ lib, layers, ... }: { files.\"AGENTS.md\".source = ./AGENTS.md; }\n",
        );
        tree.write("layers/demo/AGENTS.md", "the old line\n");
        let archive = || {
            s3.objects()
                .get("/repo/layers/demo/tags/latest/flake.tar.gz")
                .cloned()
                .unwrap()
        };

        let first = publish_demo(&s3, tree.path(), NixSystem::X86_64Linux);
        let first_archive = archive();

        // Same source: the tag stays, whichever system publishes.
        for system in [NixSystem::X86_64Linux, NixSystem::Aarch64Darwin] {
            assert_eq!(publish_demo(&s3, tree.path(), system), first);
        }
        assert_eq!(archive(), first_archive);

        tree.write("layers/demo/AGENTS.md", "the new line\n");
        let second = publish_demo(&s3, tree.path(), NixSystem::X86_64Linux);
        assert_ne!(second.flake, first.flake);
        assert_ne!(archive(), first_archive);
        assert_eq!(
            publish_demo(&s3, tree.path(), NixSystem::X86_64Linux),
            second
        );
    }

    #[test]
    fn next_card_versions_rewrites_requested_tags_before_older_ones() {
        let previous = vec![card_version("v1", 1, 9), card_version("v2", 2, 4)];

        let next = next_card_versions(&["v1".to_string()], previous, 7);

        // The written tag comes first with this run's size and publish time;
        // the tag it replaced is gone rather than duplicated.
        let tags: Vec<&str> = next.iter().map(|version| version.tag.as_str()).collect();
        assert_eq!(tags, vec!["v1", "v2"]);
        assert_eq!(next[0].size_bytes, 7);
        assert_ne!(next[0].published_at, "2026-01-01T00:00:09.000Z");
        assert_eq!(next[1].size_bytes, 2);
        assert_eq!(next[1].published_at, "2026-01-01T00:00:04.000Z");
    }

    #[test]
    fn next_card_versions_lists_every_requested_tag_in_order() {
        let next = next_card_versions(&["v1".to_string(), "latest".to_string()], Vec::new(), 3);

        let tags: Vec<&str> = next.iter().map(|version| version.tag.as_str()).collect();
        assert_eq!(tags, vec!["v1", "latest"]);
        assert!(next.iter().all(|version| version.size_bytes == 3));
        // One stamp for the whole publish, not one per tag.
        assert_eq!(next[0].published_at, next[1].published_at);
    }

    #[test]
    fn an_agent_names_only_the_layers_this_run_uploaded() {
        let cached = published_layer("base", 0, 100);
        let fresh = published_layer("git", 10, 200);
        assert_eq!(uploaded_layers(&[&cached, &fresh]), ["git"]);
    }

    #[test]
    fn a_publish_is_reported_under_latest_when_it_moves_it() {
        assert_eq!(primary_tag(&strings(&["abc", "latest"])), "latest");
        assert_eq!(primary_tag(&strings(&["abc", "def"])), "abc");
    }

    #[test]
    fn published_layer_size_prefers_the_fresh_figure_then_the_card() {
        let mut sizes = CardPullSizes::default();
        let layer = published_layer("base", 0, 100);

        assert_eq!(published_layer_size(&sizes, &layer), 100);

        sizes.size_by_name.insert("base".to_string(), 42);
        assert_eq!(published_layer_size(&sizes, &layer), 42);
    }

    #[test]
    fn same_published_store_rules() {
        let card = ArtifactCard {
            kind: ImageKind::Agent,
            name: "a".into(),
            tag: "latest".into(),
            system: Some("x86_64-linux".into()),
            store_path: Some("/nix/store/root".into()),
            materialize_store_path: Some("/nix/store/home".into()),
            size_bytes: 1,
            digest: Some("sha256:00".into()),
            ..ArtifactCard::default()
        };
        // A card from before image digests is republished.
        let undigested = ArtifactCard {
            digest: None,
            ..card.clone()
        };
        assert!(!same_published_store(
            Some(&undigested),
            "/nix/store/root",
            NixSystem::X86_64Linux,
            Some("/nix/store/home")
        ));
        assert!(same_published_store(
            Some(&card),
            "/nix/store/root",
            NixSystem::X86_64Linux,
            Some("/nix/store/home")
        ));
        assert!(!same_published_store(
            Some(&card),
            "/nix/store/root",
            NixSystem::X86_64Linux,
            Some("/nix/store/other")
        ));
        assert!(!same_published_store(
            Some(&card),
            "/nix/store/other",
            NixSystem::X86_64Linux,
            Some("/nix/store/home")
        ));
        assert!(!same_published_store(
            Some(&card),
            "/nix/store/root",
            NixSystem::Aarch64Linux,
            None
        ));
        assert!(!same_published_store(
            None,
            "/nix/store/root",
            NixSystem::X86_64Linux,
            None
        ));

        let package_less = ArtifactCard {
            kind: ImageKind::Layer,
            name: "u".into(),
            tag: "latest".into(),
            ..ArtifactCard::default()
        };
        assert!(same_published_store(
            Some(&package_less),
            "",
            NixSystem::X86_64Linux,
            None
        ));
        assert!(!same_published_store(
            Some(&card),
            "",
            NixSystem::X86_64Linux,
            None
        ));
    }

    #[test]
    fn a_published_layer_is_the_same_source_and_the_same_closure() {
        let system = NixSystem::X86_64Linux;
        let store = "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-layer";
        let card = |flake: Option<&str>| ArtifactCard {
            flake: flake.map(|nar_hash| CardFlake {
                url: String::new(),
                nar_hash: nar_hash.to_string(),
            }),
            ..stamp_published_card(
                ArtifactCard::default(),
                system,
                layer_closure(store, 1, Some("sha256:aa".to_string())),
                None,
            )
        };
        let same = |card: &ArtifactCard, store: &str, nar_hash: &str| {
            same_published_layer(card, store, nar_hash, system)
        };
        let published = card(Some("sha256-one"));
        assert!(same(&published, store, "sha256-one"));
        assert!(!same(&published, store, "sha256-two"));
        assert!(!same(&published, "/nix/store/other", "sha256-one"));
        assert!(!same(&card(None), store, "sha256-one"));
    }

    #[test]
    fn resolve_repo_remove_target_forms() {
        let mut catalog = empty_repo();
        catalog.layers.push(RepoCatalogEntry {
            kind: ImageKind::Layer,
            name: "base".into(),
            latest: "1".into(),
            ..RepoCatalogEntry::default()
        });
        catalog.agents.push(RepoCatalogEntry {
            kind: ImageKind::Agent,
            name: "devops".into(),
            latest: "latest".into(),
            ..RepoCatalogEntry::default()
        });

        assert_eq!(
            resolve_repo_remove_target("layers/base:1", "https://repo.slopkit.dev", &catalog)
                .unwrap(),
            RepoRemoveTarget {
                repo: "https://repo.slopkit.dev".into(),
                kind: ImageKind::Layer,
                name: "base".into(),
            }
        );
        assert_eq!(
            resolve_repo_remove_target("base", "https://repo.slopkit.dev", &catalog).unwrap(),
            RepoRemoveTarget {
                repo: "https://repo.slopkit.dev".into(),
                kind: ImageKind::Layer,
                name: "base".into(),
            }
        );
        assert_eq!(
            resolve_repo_remove_target("devops:latest", "https://repo.slopkit.dev", &catalog)
                .unwrap()
                .kind,
            ImageKind::Agent
        );
        assert_eq!(
            resolve_repo_remove_target(
                "https://repo.slopkit.dev/agents/devops/tags/1",
                "https://repo.slopkit.dev",
                &catalog
            )
            .unwrap()
            .repo,
            "https://repo.slopkit.dev"
        );
        assert_eq!(
            resolve_repo_remove_target("", "https://repo.slopkit.dev", &catalog)
                .unwrap_err()
                .message,
            "empty name"
        );
        assert_eq!(
            resolve_repo_remove_target("ghost", "https://repo.slopkit.dev", &catalog)
                .unwrap_err()
                .message,
            "'ghost' not found in https://repo.slopkit.dev; use layers/ghost or agents/ghost"
        );

        let mut both = empty_repo();
        for kind in [ImageKind::Layer, ImageKind::Agent] {
            both.layers.push(RepoCatalogEntry {
                kind,
                name: "dup".into(),
                ..RepoCatalogEntry::default()
            });
        }
        // Manually place dup in agents too.
        both.agents.push(RepoCatalogEntry {
            kind: ImageKind::Agent,
            name: "dup".into(),
            ..RepoCatalogEntry::default()
        });
        assert_eq!(
            resolve_repo_remove_target("dup", "https://repo.slopkit.dev", &both)
                .unwrap_err()
                .message,
            "'dup' is both a layer and an agent; use layers/dup or agents/dup"
        );
    }

    #[test]
    fn layer_closure_omits_empty_store_path() {
        let closure = layer_closure("", 0, None);
        assert!(closure.store_path.is_none());
        let closure = layer_closure("/nix/store/x", 5, None);
        assert_eq!(closure.store_path.as_deref(), Some("/nix/store/x"));
    }

    #[test]
    fn push_layer_rejects_unknown_http_and_non_flake_sources() {
        let tmp = TempTree::new("push-layer");
        tmp.write("src/default.nix", "{ ... }: { }\n");

        let err = push_layer(
            &tmp.path().join("src"),
            "nope/git:v1",
            &KitConfig::default(),
        )
        .unwrap_err();
        assert_eq!(err.message, "unknown registry 'nope'");

        let mut no_base = cfg_with_layer_registry("local", "");
        no_base.registries.get_mut("local").unwrap().layers = None;
        let err = push_layer(&tmp.path().join("src"), "local/git:v1", &no_base).unwrap_err();
        assert_eq!(err.message, "registry 'local' has no layers.baseUrl");

        let http = cfg_with_layer_registry("web", "https://example.test/layers");
        let err = push_layer(&tmp.path().join("src"), "web/git:v1", &http).unwrap_err();
        assert!(err.message.contains("push to http(s) registry 'web'"));

        let fs = cfg_with_layer_registry("fs", tmp.path().to_string_lossy().as_ref());
        let err = push_layer(&tmp.path().join("src"), "fs/git:v1", &fs).unwrap_err();
        assert!(err.message.contains("missing flake.nix"));
    }

    #[test]
    fn a_digested_card_is_written_under_its_tag_and_each_digest() {
        let image_ref = ImageRef {
            repo: "https://repo.slopkit.dev".into(),
            kind: ImageKind::Agent,
            name: "deepwriter".into(),
            tag: "v1".into(),
            digest: None,
        };
        let host = format!("sha256:{}", "a".repeat(64));
        let arm = format!("sha256:{}", "b".repeat(64));
        let mut systems = BTreeMap::new();
        systems.insert(
            "aarch64-linux".to_string(),
            CardSystemClosure {
                digest: Some(arm.clone()),
                ..Default::default()
            },
        );
        systems.insert(
            "x86_64-linux".to_string(),
            CardSystemClosure {
                digest: Some(host.clone()),
                ..Default::default()
            },
        );
        let card = ArtifactCard {
            system: Some("x86_64-linux".into()),
            digest: Some(host.clone()),
            systems: Some(systems),
            ..Default::default()
        };
        let prefixes = card_prefixes(&image_ref, &card);
        assert_eq!(prefixes.len(), 3, "{prefixes:?}");
        assert!(prefixes[0].ends_with("agents/deepwriter/tags/v1"));
        assert!(prefixes
            .iter()
            .any(|p| p.ends_with(&format!("digests/sha256-{}", "a".repeat(64)))));
        assert!(prefixes
            .iter()
            .any(|p| p.ends_with(&format!("digests/sha256-{}", "b".repeat(64)))));
        assert_eq!(card_prefixes(&image_ref, &ArtifactCard::default()).len(), 1);
    }
}
