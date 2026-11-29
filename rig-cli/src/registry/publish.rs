//! `rig publish` and `rig repo remove`.
//!
//! Ports `rig/src/lib/publish.ts` and `rig/src/lib/repo-remove.ts`: evaluate the
//! workspace, build session roots, copy NARs into a local `file://` binary cache,
//! sync that cache to S3, write each requested tag's business card, and upsert
//! the repo catalog. Sizes come from the local cache's `narinfo` files.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use regex::Regex;

use crate::core::async_rt::block_on;
use crate::core::card::{
    ArtifactCard, CardFlake, CardSystemClosure, CardSystemLayer, CardVersion, RepoCatalog,
};
use crate::core::error::RigError;
use crate::core::image_ref::{format_image_ref, parse_image_ref, ImageKind, ImageRef};
use rig_nix::system::{host_nix_system, parse_nix_system, NixSystem};

use crate::core::nix_system::try_closure_for_system;
use crate::core::time::now_rfc3339_millis;
use crate::registry::avatar::{avatar_file, AvatarFile};
use crate::registry::card_build::{
    build_agent_card, build_layer_card, catalog_entry_from_card, layer_ref, stamp_published_card,
    upsert_catalog_entry, website_url, AgentCardOptions, LayerCardOptions,
};
use crate::registry::card_html::{render_artifact_card, render_repo_home};
use crate::registry::catalog::{list_agents, list_layers, AgentInfo, LayerInfo};
use crate::registry::layer_source::{archive_resolved_layer, copy_dir_all};
use crate::registry::pull::{
    cache_object_prefix, cache_url, flake_metadata, object_prefix, parse_layer_ref,
    write_flake_ref, FlakeRefRecord, KitConfig,
};
use crate::registry::s3::{public_object_url, split_s3_repo, S3Client, S3Credentials};
use rig_core::session::secrets_s3::load_s3_credentials;
use rig_nix::build::{build_out_path, flake_installable};
use rig_nix::cache::{copy_to_cache, default_cache_dir};
use rig_nix::eval::{eval_agent, eval_catalog, eval_layer};
use rig_nix::narinfo::{parse_narinfo, store_path_hash, NarinfoEntry};

/// Default repository for bare image refs.
pub const DEFAULT_REPOSITORY: &str = "https://repo.slopkit.dev";

fn log(message: &str) {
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
pub enum PublishAllArgs {
    One {
        image: String,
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

/// Validate the `rig publish` surface. Errors mirror `parsePublishArgs`.
pub fn parse_publish_args(
    reference: Option<&str>,
    all: bool,
    tags: &[String],
    system: Option<&str>,
) -> Result<PublishAllArgs, RigError> {
    let system = match system {
        Some(raw) => Some(parse_nix_system(raw)?),
        None => None,
    };
    if all {
        let repo = reference
            .map(str::trim)
            .filter(|repo| !repo.is_empty())
            .ok_or_else(|| {
                RigError::new("publish --all requires a repository (https://repo.slopkit.dev)")
            })?;
        return Ok(PublishAllArgs::All {
            repo: repo.to_string(),
            tags: normalize_publish_tags(tags),
            system,
        });
    }
    if !tags.is_empty() {
        return Err(RigError::new("publish --tag requires --all"));
    }
    let image = reference
        .map(str::trim)
        .filter(|image| !image.is_empty())
        .ok_or_else(|| RigError::new("publish requires an image or --all <repo>"))?;
    Ok(PublishAllArgs::One {
        image: image.to_string(),
        system,
    })
}

/// One URL per catalog layer/agent at the primary tag. The primary tag is the
/// first requested tag, so `--tag v1` probes and publishes `:v1` — it never
/// implies `:latest`.
pub fn catalog_publish_images(
    repo: &str,
    layers: &[String],
    agents: &[String],
    tag: &str,
) -> Vec<String> {
    let base = repo.trim_end_matches('/');
    let mut images = Vec::new();
    for layer in layers {
        images.push(format!("{base}/layers/{layer}/tags/{tag}"));
    }
    for agent in agents {
        images.push(format!("{base}/agents/{agent}/tags/{tag}"));
    }
    images
}

// ---------------------------------------------------------------------------
// Repo keys + cache URLs
// ---------------------------------------------------------------------------

/// Object key of a repository catalog. Shared with `rig-core`'s anonymous
/// reader so the two loaders agree on where `catalog.json` lives.
pub use rig_core::registry::catalog::catalog_key;

pub fn repo_index_key(repo: &str) -> String {
    let split = split_s3_repo(repo);
    if split.bucket_prefix.is_empty() {
        "index.html".to_string()
    } else {
        format!("{}/index.html", split.bucket_prefix)
    }
}

// ---------------------------------------------------------------------------
// Catalog loading (HTTPS first)
// ---------------------------------------------------------------------------

/// A source of repository catalog bytes. The real implementation reads the
/// anonymous HTTPS `catalog.json` first and falls back to authenticated S3.
pub trait CatalogFetch {
    fn fetch_public(&self, repo: &str) -> Result<Option<String>, RigError>;
    fn read_key(&self, key: &str) -> Result<Option<String>, RigError>;
}

/// S3 + anonymous HTTPS catalog reader.
pub struct S3CatalogFetch<'a> {
    pub client: &'a S3Client,
}

impl CatalogFetch for S3CatalogFetch<'_> {
    fn fetch_public(&self, repo: &str) -> Result<Option<String>, RigError> {
        // The anonymous-HTTPS leg both loaders share: `rig-core` owns the
        // request and the parse, `rig-cli` adds the authenticated S3 fallback.
        match rig_core::registry::catalog::load_public_catalog_text(repo) {
            Ok(text) => Ok(text),
            Err(error) => {
                // The public leg is an optimization. A transient failure must
                // not abort a publish before the authenticated S3 client —
                // which retries with a three-minute backoff — gets a chance.
                eprintln!(
                    "rig: public catalog read failed ({error}); falling back to authenticated S3"
                );
                Ok(None)
            }
        }
    }

    fn read_key(&self, key: &str) -> Result<Option<String>, RigError> {
        match block_on(self.client.get(key))? {
            Some(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
            None => Ok(None),
        }
    }
}

/// Load the repo catalog, preferring anonymous HTTPS over S3.
pub fn load_catalog(repo: &str, fetch: &dyn CatalogFetch) -> Result<RepoCatalog, RigError> {
    if let Some(raw) = fetch.fetch_public(repo)?.filter(|raw| !raw.is_empty()) {
        return rig_core::registry::catalog::parse_catalog(repo, &raw);
    }
    match fetch
        .read_key(&catalog_key(repo))?
        .filter(|raw| !raw.is_empty())
    {
        Some(raw) => rig_core::registry::catalog::parse_catalog(repo, &raw),
        None => Ok(rig_core::registry::catalog::empty_catalog(repo)),
    }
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
    let html = render_artifact_card(card);
    let json = serde_json::to_string_pretty(card)
        .map_err(|e| RigError::new(format!("cannot encode card.json: {e}")))?;
    for prefix in card_prefixes(image_ref, card) {
        put_text(
            client,
            &format!("{prefix}/card.json"),
            &json,
            "application/json",
        )?;
        put_text(client, &prefix, &html, "text/html; charset=utf-8")?;
        let key = format!("{prefix}/{}", avatar.file);
        block_on(client.put(&key, &avatar.bytes, avatar.content_type))?;
    }
    Ok(())
}

/// The tag's object prefix, then one per distinct digest in the card.
fn card_prefixes(image_ref: &ImageRef, card: &ArtifactCard) -> Vec<String> {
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

/// Write `catalog.json`, `index.html`, and the repo avatar.
pub fn write_repo_home(
    client: &S3Client,
    root: &Path,
    catalog: &RepoCatalog,
) -> Result<(), RigError> {
    let json = serde_json::to_string_pretty(catalog)
        .map_err(|e| RigError::new(format!("cannot encode catalog.json: {e}")))?;
    put_text(
        client,
        &catalog_key(&catalog.repo),
        &json,
        "application/json",
    )?;
    put_text(
        client,
        &repo_index_key(&catalog.repo),
        &render_repo_home(catalog),
        "text/html; charset=utf-8",
    )?;
    let avatar = avatar_file(root, "repo");
    let split = split_s3_repo(&catalog.repo);
    let key = if split.bucket_prefix.is_empty() {
        "avatar.png".to_string()
    } else {
        format!("{}/avatar.png", split.bucket_prefix)
    };
    block_on(client.put(&key, &avatar.bytes, avatar.content_type))
}

// ---------------------------------------------------------------------------
// narinfo sizes
// ---------------------------------------------------------------------------

fn visit_local(
    cache_dir: &Path,
    hash: &str,
    seen: &mut HashSet<String>,
    out: &mut Vec<NarinfoEntry>,
) {
    if !seen.insert(hash.to_string()) {
        return;
    }
    let path = cache_dir.join(format!("{hash}.narinfo"));
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    let mut entry = parse_narinfo(&text);
    if entry.hash.is_empty() {
        entry.hash = hash.to_string();
    }
    let references = entry.references.clone();
    out.push(entry);
    for reference in references {
        visit_local(cache_dir, &reference, seen, out);
    }
}

/// Unique narinfo closure for several store paths, read from a local `file://`
/// cache. A reference the units share is visited once, so a layer closure that
/// an agent closure also contains is not walked twice.
pub fn walk_local_closures(cache_dir: &Path, store_paths: &[String]) -> Vec<NarinfoEntry> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for store_path in store_paths {
        visit_local(cache_dir, &store_path_hash(store_path), &mut seen, &mut out);
    }
    out
}

/// Unique narinfo closure from a local `file://` cache.
pub fn walk_local_closure(cache_dir: &Path, store_path: &str) -> Vec<NarinfoEntry> {
    walk_local_closures(cache_dir, &[store_path.to_string()])
}

pub fn closure_file_size(entries: &[NarinfoEntry]) -> u64 {
    entries.iter().map(|entry| entry.file_size).sum()
}

pub fn local_closure_file_size(cache_dir: &Path, store_path: &str) -> u64 {
    closure_file_size(&walk_local_closure(cache_dir, store_path))
}

/// First unit that needs a NAR keeps its FileSize; later units skip it.
pub fn assign_incremental(units: Vec<(String, Vec<NarinfoEntry>)>) -> Vec<(String, u64)> {
    let mut seen: HashSet<String> = HashSet::new();
    units
        .into_iter()
        .map(|(name, entries)| {
            let mut size = 0u64;
            for entry in entries {
                if seen.insert(entry.hash) {
                    size += entry.file_size;
                }
            }
            (name, size)
        })
        .collect()
}

/// One pull unit (layer, root, or home).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardPullUnit {
    pub name: String,
    pub store_path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CardPullSizes {
    pub size_bytes: u64,
    pub home_size_bytes: u64,
    pub size_by_name: std::collections::BTreeMap<String, u64>,
}

/// Layer roots first, then agent root, then home.
pub fn agent_publish_pull_units(
    layers: &[(String, String)],
    store_path: &str,
    materialize_path: &str,
) -> Vec<CardPullUnit> {
    let mut units: Vec<CardPullUnit> = layers
        .iter()
        .map(|(name, store_path)| CardPullUnit {
            name: name.clone(),
            store_path: store_path.clone(),
        })
        .collect();
    units.push(CardPullUnit {
        name: "root".to_string(),
        store_path: store_path.to_string(),
    });
    units.push(CardPullUnit {
        name: "home".to_string(),
        store_path: materialize_path.to_string(),
    });
    units
}

/// Incremental FileSize per unit from a local `file://` cache.
pub fn card_pull_sizes(cache_dir: &Path, units: &[CardPullUnit]) -> CardPullSizes {
    let incremental = assign_incremental(
        units
            .iter()
            .map(|unit| {
                (
                    unit.name.clone(),
                    walk_local_closure(cache_dir, &unit.store_path),
                )
            })
            .collect(),
    );
    let size_by_name: std::collections::BTreeMap<String, u64> = incremental.into_iter().collect();
    CardPullSizes {
        size_bytes: size_by_name.values().sum(),
        home_size_bytes: size_by_name.get("home").copied().unwrap_or(0),
        size_by_name,
    }
}

// ---------------------------------------------------------------------------
// Binary-cache sync
// ---------------------------------------------------------------------------

/// The cache files a pull of `store_paths` reads: every narinfo in their
/// closure, the NAR each narinfo names, and `nix-cache-info`.
///
/// A publish used to walk the whole local cache directory, which keeps every
/// image ever built on the machine, so publishing one agent re-PUT thousands of
/// narinfos for images it never touched.
fn closure_cache_files(cache_dir: &Path, store_paths: &[String]) -> Vec<(String, PathBuf)> {
    let mut files: BTreeMap<String, PathBuf> = BTreeMap::new();
    for entry in walk_local_closures(cache_dir, store_paths) {
        if entry.hash.is_empty() {
            continue;
        }
        // A narinfo is only publishable with the NAR beside it; uploading the
        // narinfo alone is exactly the dangling entry a pull cannot realize.
        let Some(url) = entry.url.as_deref().filter(|url| relative_cache_path(url)) else {
            continue;
        };
        let nar = cache_dir.join(url);
        if !nar.is_file() {
            continue;
        }
        files.insert(url.to_string(), nar);
        files.insert(
            format!("{}.narinfo", entry.hash),
            cache_dir.join(format!("{}.narinfo", entry.hash)),
        );
    }
    let info = cache_dir.join("nix-cache-info");
    if info.is_file() {
        files.insert("nix-cache-info".to_string(), info);
    }
    files.into_iter().collect()
}

/// A narinfo `URL:` names a file inside the cache (`nar/<hash>.nar.xz`).
/// Anything else — an absolute URL, an escape — is not a file this publish can
/// upload.
fn relative_cache_path(url: &str) -> bool {
    !url.is_empty()
        && !url.contains("://")
        && !url.contains('\\')
        && !url.starts_with('/')
        && url
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

/// Metadata files a pull reads before any content, so they must win over a
/// stale remote copy: a narinfo that points at a missing NAR is exactly the
/// break the repair fixes, and trusting the key's existence would preserve it
/// forever. They are compared by size and replaced only when they differ, which
/// is the only case that repairs anything.
fn cache_metadata_file(rel: &str) -> bool {
    rel.ends_with(".narinfo") || rel == "nix-cache-info"
}

/// What one `rig publish` run has already ensured is in the remote cache.
///
/// One run publishes the layers and then every agent that composes them, so the
/// same closure is asked for several times. Recording each key with the local
/// size that was ensured skips the probe; a file rewritten in the meantime (a
/// repair) changes size and is uploaded again.
#[derive(Debug, Default)]
pub struct SyncedCache {
    keys: Mutex<HashMap<String, u64>>,
}

impl SyncedCache {
    fn contains(&self, key: &str, size: u64) -> bool {
        self.lock().get(key) == Some(&size)
    }

    fn remember(&self, key: &str, size: u64) {
        self.lock().insert(key.to_string(), size);
    }

    /// Layer publishes run on their own threads; a thread that panicked while
    /// holding the map does not make the other threads' bookkeeping wrong.
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, u64>> {
        self.keys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Upload the cache files a pull of `store_paths` needs. Content-addressed NARs
/// that already exist remotely are skipped, and so is metadata the remote copy
/// already matches, so republishing an unchanged closure uploads nothing while a
/// stale narinfo is still replaced.
pub fn sync_binary_cache_to_s3(
    client: &S3Client,
    repo: &str,
    local_dir: &Path,
    store_paths: &[String],
    synced: &SyncedCache,
) -> Result<(u64, u64), RigError> {
    if !local_dir.exists() {
        return Err(RigError::new(format!(
            "binary cache dir missing: {}",
            local_dir.display()
        )));
    }
    let prefix = cache_object_prefix(repo);
    let mut uploaded = 0u64;
    let mut skipped = 0u64;
    for (rel, file) in closure_cache_files(local_dir, store_paths) {
        let key = format!("{prefix}/{rel}");
        let size = std::fs::metadata(&file)
            .map_err(|e| RigError::new(format!("cannot stat {}: {e}", file.display())))?
            .len();
        if synced.contains(&key, size) {
            skipped += 1;
            continue;
        }
        let present = if cache_metadata_file(&rel) {
            block_on(client.head_size(&key))? == Some(size)
        } else {
            block_on(client.head(&key))?
        };
        if present {
            synced.remember(&key, size);
            skipped += 1;
            continue;
        }
        let bytes = std::fs::read(&file)
            .map_err(|e| RigError::new(format!("cannot read {}: {e}", file.display())))?;
        log(&format!("cache {rel}: uploading ({} B)", bytes.len()));
        block_on(client.put(&key, &bytes, cache_content_type(&rel)))?;
        synced.remember(&key, size);
        uploaded += 1;
    }
    log(&format!(
        "cache sync: uploaded {uploaded}, skipped {skipped}"
    ));
    Ok((uploaded, skipped))
}

fn cache_content_type(rel: &str) -> &'static str {
    if rel.ends_with(".narinfo") || rel == "nix-cache-info" {
        "text/plain"
    } else if rel.ends_with(".nar.xz") || rel.ends_with(".nar") {
        "application/x-nix-nar"
    } else {
        "application/octet-stream"
    }
}

fn push_paths_to_cache(
    client: &S3Client,
    repo: &str,
    store_paths: &[String],
    synced: &SyncedCache,
) -> Result<u64, RigError> {
    let cache_dir = default_cache_dir();
    copy_to_cache(&cache_dir, store_paths)?;
    let (uploaded, _skipped) =
        sync_binary_cache_to_s3(client, repo, &cache_dir, store_paths, synced)?;
    Ok(uploaded)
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

/// Options for [`publish_image`].
#[derive(Debug, Clone, Default)]
pub struct PublishOpts {
    /// Tags to write on change; default: the image ref's tag.
    pub tags: Option<Vec<String>>,
    /// Target Nix system; default: this host.
    pub system: Option<NixSystem>,
}

struct PublishedLayer {
    reference: ImageRef,
    store_path: String,
    uploaded: u64,
    card: ArtifactCard,
    unchanged: bool,
}

/// The `versions` list a card carries: every tag this publish writes first (in
/// order, stamped with this run's size), then the older versions whose tag is
/// not being rewritten. A new entry starts at zero pulls.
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
            pulls: 0,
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
        .get(&published.reference.name)
        .copied()
        .unwrap_or(published.card.size_bytes)
}

/// What an agent publish uploaded, and which layers it names.
struct PublishTotals {
    uploaded: u64,
    layers_published: Vec<String>,
}

/// Byte total and names of the layers this publish uploaded. A layer whose NARs
/// were all already in the cache contributes its `0` to the total and stays out
/// of the names. `publish_image`'s single-layer path is deliberately different:
/// it names the layer it was asked to publish whether or not that layer
/// uploaded anything.
fn publish_totals(layer_results: &[PublishedLayer]) -> PublishTotals {
    let uploaded: u64 = layer_results
        .iter()
        .map(|published| published.uploaded)
        .sum();
    let layers_published = layer_results
        .iter()
        .filter(|published| published.uploaded > 0)
        .map(|published| published.reference.name.clone())
        .collect();
    PublishTotals {
        uploaded,
        layers_published,
    }
}

fn versions_for(catalog: &RepoCatalog, kind: ImageKind, name: &str) -> Vec<CardVersion> {
    let list = if kind == ImageKind::Agent {
        &catalog.agents
    } else {
        &catalog.layers
    };
    list.iter()
        .find(|entry| entry.name == name)
        .map(|entry| entry.versions.clone())
        .unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
fn publish_layer_image(
    root: &Path,
    client: &S3Client,
    repo: &str,
    name: &str,
    tag: &str,
    tags: &[String],
    catalog: &RepoCatalog,
    system: NixSystem,
    synced: &SyncedCache,
) -> Result<PublishedLayer, RigError> {
    log(&format!("layer {name}: evaluating"));
    let layer = eval_layer(root, name)?;
    let substituter = cache_url(repo);
    let reference = ImageRef {
        repo: repo.to_string(),
        kind: ImageKind::Layer,
        name: name.to_string(),
        tag: tag.to_string(),
        digest: None,
    };
    let versions = versions_for(catalog, ImageKind::Layer, name);

    let mut store_path = String::new();
    let mut size_bytes = 0u64;
    let mut uploaded = 0u64;
    if !layer.packages.is_empty() {
        store_path = build_out_path(
            root,
            &flake_installable(
                root.to_string_lossy().as_ref(),
                &format!("layers-{name}-root"),
                system,
            ),
        )?;
    }

    let remote_prev = read_remote_card(client, &reference)?;
    if same_published_store(remote_prev.as_ref(), &store_path, system, None)
        && remote_prev
            .as_ref()
            .and_then(|card| card.flake.as_ref())
            .is_some()
    {
        log(&format!(
            "layer {name}: unchanged ({})",
            if store_path.is_empty() {
                "no storePath"
            } else {
                store_path.as_str()
            }
        ));
        return Ok(PublishedLayer {
            reference: reference.clone(),
            store_path,
            uploaded: 0,
            card: remote_prev.expect("checked is_some"),
            unchanged: true,
        });
    }

    let archive = archive_resolved_layer(root, &layer)?;

    let mut digest = None;
    if !layer.packages.is_empty() {
        uploaded = push_paths_to_cache(client, repo, std::slice::from_ref(&store_path), synced)?;
        size_bytes = local_closure_file_size(&default_cache_dir(), &store_path);
        digest = Some(image_digest(
            ImageKind::Layer,
            name,
            system,
            &store_path,
            None,
        )?);
    }

    // One decision for the whole artifact: the file name the card promises and
    // the bytes written under each tag come from this.
    let avatar = avatar_file(root, name);

    let next_versions = next_card_versions(tags, versions, size_bytes);
    let mut card: Option<ArtifactCard> = None;
    for tag in tags.iter() {
        let tag_ref = ImageRef {
            tag: tag.clone(),
            digest: None,
            ..reference.clone()
        };
        let flake_url = public_object_url(
            repo,
            &format!("{}/{}", object_prefix(&tag_ref), archive.file_name),
        );
        let built = build_layer_card(LayerCardOptions {
            root,
            repo,
            layer: &layer,
            tag,
            nar_hash: None,
            store_path: (!store_path.is_empty()).then_some(store_path.as_str()),
            cache_url: &substituter,
            size_bytes,
            versions: next_versions.clone(),
            flake: Some(CardFlake {
                url: flake_url,
                nar_hash: archive.nar_hash.clone(),
            }),
        });
        let stamped = stamp_published_card(
            built,
            system,
            layer_closure(&store_path, size_bytes, digest.clone()),
            remote_prev.as_ref(),
        );
        log(&format!("layer {name}: writing card :{tag}"));
        let archive_key = format!("{}/{}", object_prefix(&tag_ref), archive.file_name);
        block_on(client.put(&archive_key, &archive.bytes, "application/gzip"))?;
        write_card_objects(client, &tag_ref, &stamped, &avatar)?;
        card = Some(stamped);
    }
    let card = card.expect("at least one tag");
    let first_tag = tags
        .first()
        .cloned()
        .unwrap_or_else(|| "latest".to_string());
    Ok(PublishedLayer {
        reference: ImageRef {
            tag: first_tag,
            digest: None,
            ..reference
        },
        store_path,
        uploaded,
        card,
        unchanged: false,
    })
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
    let closure = rig_nix::path_info::closure(&config.roots(), None)
        .map_err(|e| RigError::new(e.message))?
        .into_iter()
        .map(|info| rig_core::oci::manifest::StorePathInfo {
            store_path: info.path,
            nar_hash: info.nar_hash,
            nar_size: info.nar_size,
            references: info.references,
        })
        .collect::<Vec<_>>();
    let blobs = rig_core::oci::image::BlobStore::in_cache(&rig_nix::command::cache_dir());
    let manifest = rig_core::oci::image::build_image(&blobs, &config, &closure, None)?;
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

/// Publish one image (parsed from `image`) to its repository.
///
/// `synced` is shared by every image one command publishes, so a path an image
/// already uploaded is not probed again by the next.
pub fn publish_image(
    root: &Path,
    image: &str,
    opts: PublishOpts,
    synced: &SyncedCache,
) -> Result<PublishResult, RigError> {
    let reference = parse_image_ref(image, None, ImageKind::Agent)?;
    let system = match opts.system {
        Some(system) => system,
        None => host_nix_system()?,
    };
    log(&format!("push {}", format_image_ref(&reference)));
    log("loading S3 credentials");
    let creds = load_s3_credentials(root)?;
    let client = S3Client::for_repo(&reference.repo, creds)?;
    publish_image_with_client(root, &reference, &client, opts, system, synced)
}

fn publish_image_with_client(
    root: &Path,
    reference: &ImageRef,
    client: &S3Client,
    opts: PublishOpts,
    system: NixSystem,
    synced: &SyncedCache,
) -> Result<PublishResult, RigError> {
    let tags_to_write = normalize_publish_tags(
        opts.tags
            .as_deref()
            .unwrap_or(std::slice::from_ref(&reference.tag)),
    );
    log(&format!("loading catalog from {}", reference.repo));
    let mut catalog = load_catalog(&reference.repo, &S3CatalogFetch { client })?;
    let substituter = cache_url(&reference.repo);

    if reference.kind == ImageKind::Layer {
        let published = publish_layer_image(
            root,
            client,
            &reference.repo,
            &reference.name,
            &reference.tag,
            &tags_to_write,
            &catalog,
            system,
            synced,
        )?;
        if !published.unchanged {
            upsert_catalog_entry(&mut catalog, catalog_entry_from_card(&published.card));
            log("writing catalog");
            write_repo_home(client, root, &catalog)?;
        }
        return Ok(PublishResult {
            image: format_image_ref(&published.reference),
            website: website_url(&published.reference),
            store_path: published.store_path,
            cache_url: substituter,
            uploaded: published.uploaded,
            layers_published: vec![published.reference.name.clone()],
        });
    }

    log(&format!("evaluating agent {}", reference.name));
    let nix_catalog = eval_catalog(root)?;
    let agent = eval_agent(root, &reference.name)?;
    let mut layer_names: Vec<String> = Vec::new();
    for name in &agent.compose {
        if !layer_names.contains(name) {
            layer_names.push(name.clone());
        }
    }

    // One thread per layer; join in compose order so `layersPublished` and the
    // catalog upsert order stay deterministic. The catalog is read-only while
    // the threads run and is updated sequentially afterwards.
    let catalog_ref = &catalog;
    let tags_ref = &tags_to_write;
    let layer_results: Vec<PublishedLayer> = std::thread::scope(|scope| {
        let handles: Vec<_> = layer_names
            .iter()
            .map(|name| {
                scope.spawn(move || {
                    publish_layer_image(
                        root,
                        client,
                        &reference.repo,
                        name,
                        &reference.tag,
                        tags_ref,
                        catalog_ref,
                        system,
                        synced,
                    )
                })
            })
            .collect();
        let mut results: Vec<PublishedLayer> = Vec::with_capacity(handles.len());
        for handle in handles {
            let published = handle.join().expect("layer publish thread panicked")?;
            results.push(published);
        }
        Ok::<Vec<PublishedLayer>, RigError>(results)
    })?;
    for published in layer_results
        .iter()
        .filter(|published| !published.unchanged)
    {
        upsert_catalog_entry(&mut catalog, catalog_entry_from_card(&published.card));
    }

    // Root and materialize are independent flake outputs: build both at once.
    let (store_path, materialize_path) = std::thread::scope(|scope| {
        let root_handle = scope.spawn(move || {
            build_out_path(
                root,
                &flake_installable(
                    root.to_string_lossy().as_ref(),
                    &format!("agents-{}-root", reference.name),
                    system,
                ),
            )
        });
        let home_handle = scope.spawn(move || {
            build_out_path(
                root,
                &flake_installable(
                    root.to_string_lossy().as_ref(),
                    &format!("agents-{}", reference.name),
                    system,
                ),
            )
        });
        let store_path = root_handle
            .join()
            .expect("agent root build thread panicked")?;
        let materialize_path = home_handle
            .join()
            .expect("agent materialize build thread panicked")?;
        Ok::<(String, String), RigError>((store_path, materialize_path))
    })?;

    let remote_prev = read_remote_card(client, reference)?;
    if same_published_store(
        remote_prev.as_ref(),
        &store_path,
        system,
        Some(&materialize_path),
    ) {
        log(&format!(
            "agent {}: unchanged ({store_path})",
            reference.name
        ));
        let totals = publish_totals(&layer_results);
        if layer_results.iter().any(|published| !published.unchanged) {
            log("writing catalog");
            write_repo_home(client, root, &catalog)?;
        }
        return Ok(PublishResult {
            image: format_image_ref(reference),
            website: website_url(reference),
            store_path,
            cache_url: substituter,
            uploaded: totals.uploaded,
            layers_published: totals.layers_published,
        });
    }

    let root_push = push_paths_to_cache(
        client,
        &reference.repo,
        std::slice::from_ref(&store_path),
        synced,
    )?;
    let home_push = push_paths_to_cache(
        client,
        &reference.repo,
        std::slice::from_ref(&materialize_path),
        synced,
    )?;

    let cache_dir = default_cache_dir();
    let units = agent_publish_pull_units(
        &layer_results
            .iter()
            .filter(|published| !published.store_path.is_empty())
            .map(|published| {
                (
                    published.reference.name.clone(),
                    published.store_path.clone(),
                )
            })
            .collect::<Vec<_>>(),
        &store_path,
        &materialize_path,
    );
    let sizes = card_pull_sizes(&cache_dir, &units);
    let digest = image_digest(
        ImageKind::Agent,
        &reference.name,
        system,
        &store_path,
        Some(&materialize_path),
    )?;
    let size_bytes = sizes.size_bytes;
    let home_size_bytes = sizes.home_size_bytes;

    let totals = publish_totals(&layer_results);
    let uploaded = totals.uploaded + root_push + home_push;

    let avatar = avatar_file(root, &reference.name);
    let next_versions = next_card_versions(
        &tags_to_write,
        versions_for(&catalog, ImageKind::Agent, &reference.name),
        size_bytes,
    );
    let primary_tag = if tags_to_write.iter().any(|tag| tag == "latest") {
        "latest".to_string()
    } else {
        tags_to_write
            .first()
            .cloned()
            .unwrap_or_else(|| "latest".to_string())
    };

    let mut card: Option<ArtifactCard> = None;
    for tag in tags_to_write.iter() {
        let layer_refs = layer_results
            .iter()
            .map(|published| {
                layer_ref(
                    &reference.repo,
                    &published.reference.name,
                    tag,
                    &published.store_path,
                    Some(published_layer_size(&sizes, published)),
                )
            })
            .collect();
        let built = build_agent_card(AgentCardOptions {
            root,
            repo: &reference.repo,
            agent: &agent,
            catalog: &nix_catalog,
            tag,
            nar_hash: None,
            store_path: store_path.as_str(),
            materialize_store_path: Some(materialize_path.as_str()),
            cache_url: &substituter,
            size_bytes,
            home_size_bytes: Some(home_size_bytes),
            layer_refs,
            versions: next_versions.clone(),
        });
        let layers_map: std::collections::BTreeMap<String, CardSystemLayer> = layer_results
            .iter()
            .filter(|published| !published.store_path.is_empty())
            .map(|published| {
                (
                    published.reference.name.clone(),
                    CardSystemLayer {
                        store_path: Some(published.store_path.clone()),
                        size_bytes: Some(published_layer_size(&sizes, published)),
                    },
                )
            })
            .collect();
        let closure = CardSystemClosure {
            digest: Some(digest.clone()),
            store_path: Some(store_path.clone()),
            materialize_store_path: Some(materialize_path.clone()),
            size_bytes: Some(size_bytes),
            home_size_bytes: Some(home_size_bytes),
            layers: Some(layers_map),
        };
        let stamped = stamp_published_card(built, system, closure, remote_prev.as_ref());
        log(&format!("writing card :{tag}"));
        let tag_ref = ImageRef {
            tag: tag.clone(),
            digest: None,
            ..reference.clone()
        };
        write_card_objects(client, &tag_ref, &stamped, &avatar)?;
        card = Some(stamped);
    }
    let card = card.expect("at least one tag");
    upsert_catalog_entry(&mut catalog, catalog_entry_from_card(&card));
    log("writing catalog");
    write_repo_home(client, root, &catalog)?;

    Ok(PublishResult {
        image: format_image_ref(&ImageRef {
            tag: primary_tag.clone(),
            digest: None,
            ..reference.clone()
        }),
        website: website_url(&ImageRef {
            tag: primary_tag,
            digest: None,
            ..reference.clone()
        }),
        store_path,
        cache_url: substituter,
        uploaded,
        layers_published: totals.layers_published,
    })
}

/// Publish every catalog layer then agent, writing every requested tag and
/// treating the first as the primary ref.
///
/// Entries that opt out of catalog-wide publishing are skipped, and so is every
/// agent that composes one: an agent root merges its composed layers' packages,
/// so publishing such an agent would build the opted-out layer anyway.
/// `rig publish <ref>` by name still works for any of them.
pub fn publish_all(
    root: &Path,
    repo: &str,
    tags: &[String],
    opts: PublishOpts,
) -> Result<Vec<PublishResult>, RigError> {
    let layers = list_layers(root)?;
    let agents = list_agents(root)?;
    let selection = bulk_publish_selection(&layers, &agents);
    for skipped in &selection.skipped {
        log(&format!(
            "skip {} {}: {}",
            skipped.kind.as_str(),
            skipped.name,
            skipped.reason
        ));
    }
    let publish_tags = normalize_publish_tags(tags);
    let primary = publish_tags
        .first()
        .cloned()
        .unwrap_or_else(|| "latest".to_string());
    let images = catalog_publish_images(repo, &selection.layers, &selection.agents, &primary);
    let mut results = Vec::new();
    let synced = SyncedCache::default();
    for image in images {
        results.push(publish_image(
            root,
            &image,
            PublishOpts {
                tags: Some(publish_tags.clone()),
                system: opts.system,
            },
            &synced,
        )?);
    }
    Ok(results)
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
    mut catalog: RepoCatalog,
) -> Result<RemoveRepoResult, RigError> {
    let list = if kind == ImageKind::Agent {
        &catalog.agents
    } else {
        &catalog.layers
    };
    let entry = list.iter().find(|entry| entry.name == name).cloned();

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
    if entry.is_some() && !dry_run {
        let list = if kind == ImageKind::Agent {
            &mut catalog.agents
        } else {
            &mut catalog.layers
        };
        list.retain(|candidate| candidate.name != name);
        catalog.updated_at = now_rfc3339_millis();
        write_repo_home(client, root, &catalog)?;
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
    use crate::core::card::{CardSystemClosure, RepoCatalogEntry};

    use crate::registry::pull::{RegistryDecl, RegistryLayers};
    use crate::registry::test_support::TempTree;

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

    #[test]
    fn cache_metadata_is_compared_not_trusted() {
        assert!(cache_metadata_file("abc.narinfo"));
        assert!(cache_metadata_file("nix-cache-info"));
        assert!(!cache_metadata_file("nar/abc.nar.xz"));
        assert!(!cache_metadata_file("nar/abc.nar.zst"));
    }

    #[test]
    fn sync_covers_the_closure_not_the_whole_cache() {
        let tree = TempTree::new("sync-closure");
        let root = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let dep = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let unrelated = "cccccccccccccccccccccccccccccccc";
        // The root's reference is what puts the dependency in the closure.
        tree.write(
            &format!("{root}.narinfo"),
            &format!("URL: nar/root.nar.xz\nReferences: {dep}\n"),
        );
        tree.write("nar/root.nar.xz", "x");
        tree.write(&format!("{dep}.narinfo"), "URL: nar/dep.nar.xz\n");
        tree.write("nar/dep.nar.xz", "x");
        // Another image's narinfo sits in the same cache dir. It is not in this
        // closure, so this publish must not touch it.
        tree.write(
            &format!("{unrelated}.narinfo"),
            "URL: nar/unrelated.nar.xz\n",
        );
        tree.write("nar/unrelated.nar.xz", "x");
        tree.write("nix-cache-info", "StoreDir: /nix/store\n");

        let files = closure_cache_files(tree.path(), &[format!("/nix/store/{root}-root")]);
        let rels: Vec<String> = files.into_iter().map(|(rel, _)| rel).collect();
        assert_eq!(
            rels,
            vec![
                format!("{root}.narinfo"),
                format!("{dep}.narinfo"),
                "nar/dep.nar.xz".to_string(),
                "nar/root.nar.xz".to_string(),
                "nix-cache-info".to_string()
            ]
        );
    }

    #[test]
    fn a_narinfo_without_its_nar_is_not_published() {
        let tree = TempTree::new("sync-dangling");
        let hash = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        tree.write(&format!("{hash}.narinfo"), "URL: nar/missing.nar.xz\n");
        let files = closure_cache_files(tree.path(), &[format!("/nix/store/{hash}-x")]);
        assert!(files.is_empty());
    }

    #[test]
    fn a_narinfo_url_must_stay_inside_the_cache() {
        assert!(relative_cache_path("nar/abc.nar.xz"));
        assert!(!relative_cache_path("../abc.nar.xz"));
        assert!(!relative_cache_path("nar/../../etc/passwd"));
        assert!(!relative_cache_path("/nix/store/abc.nar.xz"));
        assert!(!relative_cache_path("https://example.test/abc.nar.xz"));
        assert!(!relative_cache_path(""));
    }

    #[test]
    fn synced_cache_skips_a_key_until_its_size_changes() {
        let synced = SyncedCache::default();
        assert!(!synced.contains("cache/abc.narinfo", 10));
        synced.remember("cache/abc.narinfo", 10);
        assert!(synced.contains("cache/abc.narinfo", 10));
        // A repair rewrites the narinfo; the new size must be probed again.
        assert!(!synced.contains("cache/abc.narinfo", 11));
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

    #[test]
    fn parse_publish_errors_match_ts() {
        let tagged = vec!["dev".to_string()];
        assert_eq!(
            parse_publish_args(Some("repo.slopkit.dev/x:1"), false, &tagged, None)
                .unwrap_err()
                .message,
            "publish --tag requires --all"
        );
        assert_eq!(
            parse_publish_args(None, false, &tagged, None)
                .unwrap_err()
                .message,
            "publish --tag requires --all"
        );
        assert_eq!(
            parse_publish_args(None, false, &[], None)
                .unwrap_err()
                .message,
            "publish requires an image or --all <repo>"
        );
        assert_eq!(
            parse_publish_args(None, true, &[], None)
                .unwrap_err()
                .message,
            "publish --all requires a repository (https://repo.slopkit.dev)"
        );
        assert_eq!(
            parse_publish_args(Some("   "), true, &[], None)
                .unwrap_err()
                .message,
            "publish --all requires a repository (https://repo.slopkit.dev)"
        );
    }

    #[test]
    fn parse_publish_one_and_all() {
        assert_eq!(
            parse_publish_args(Some("repo.slopkit.dev/x:1"), false, &[], None).unwrap(),
            PublishAllArgs::One {
                image: "repo.slopkit.dev/x:1".to_string(),
                system: None,
            }
        );
        let all = parse_publish_args(
            Some("https://repo.slopkit.dev"),
            true,
            &["1".to_string(), "1".to_string(), String::new()],
            Some("aarch64-linux"),
        )
        .unwrap();
        assert_eq!(
            all,
            PublishAllArgs::All {
                repo: "https://repo.slopkit.dev".to_string(),
                tags: vec!["1".to_string()],
                system: Some(NixSystem::Aarch64Linux),
            }
        );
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

    #[test]
    fn catalog_images_use_the_primary_tag() {
        assert_eq!(
            catalog_publish_images(
                "https://repo.slopkit.dev/",
                &["base".to_string()],
                &["devops".to_string()],
                "v1"
            ),
            vec![
                "https://repo.slopkit.dev/layers/base/tags/v1".to_string(),
                "https://repo.slopkit.dev/agents/devops/tags/v1".to_string(),
            ]
        );
    }

    fn card_version(tag: &str, size_bytes: u64, pulls: u64) -> CardVersion {
        CardVersion {
            tag: tag.into(),
            published_at: format!("2026-01-01T00:00:0{pulls}.000Z"),
            size_bytes,
            pulls,
        }
    }

    fn published_layer(name: &str, uploaded: u64, card_size: u64) -> PublishedLayer {
        PublishedLayer {
            reference: ImageRef {
                repo: "https://repo.slopkit.dev".into(),
                kind: ImageKind::Layer,
                name: name.into(),
                tag: "v1".into(),
                digest: None,
            },
            store_path: format!("/nix/store/{name}"),
            uploaded,
            card: ArtifactCard {
                kind: ImageKind::Layer,
                name: name.into(),
                tag: "v1".into(),
                size_bytes: card_size,
                ..ArtifactCard::default()
            },
            unchanged: false,
        }
    }

    #[test]
    fn next_card_versions_rewrites_requested_tags_before_older_ones() {
        let previous = vec![card_version("v1", 1, 9), card_version("v2", 2, 4)];

        let next = next_card_versions(&["v1".to_string()], previous, 7);

        // The written tag comes first with this run's size and a fresh pull
        // count; the tag it replaced is gone rather than duplicated.
        let tags: Vec<&str> = next.iter().map(|version| version.tag.as_str()).collect();
        assert_eq!(tags, vec!["v1", "v2"]);
        assert_eq!(next[0].size_bytes, 7);
        assert_eq!(next[0].pulls, 0);
        assert_eq!(next[1].size_bytes, 2);
        assert_eq!(next[1].pulls, 4);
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
    fn publish_totals_sums_a_cached_layer_and_leaves_it_out_of_the_names() {
        let cached = published_layer("base", 0, 100);
        let fresh = published_layer("git", 10, 200);

        let totals = publish_totals(&[cached, fresh]);

        assert_eq!(totals.uploaded, 10);
        assert_eq!(totals.layers_published, vec!["git".to_string()]);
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

    struct MockCatalog {
        public: Option<String>,
        s3: Option<String>,
    }

    impl CatalogFetch for MockCatalog {
        fn fetch_public(&self, _repo: &str) -> Result<Option<String>, RigError> {
            Ok(self.public.clone())
        }
        fn read_key(&self, _key: &str) -> Result<Option<String>, RigError> {
            Ok(self.s3.clone())
        }
    }

    #[test]
    fn load_catalog_prefers_https() {
        let https =
            r#"{"repo":"https://repo.slopkit.dev","updatedAt":"x","agents":[],"layers":[]}"#;
        let s3 = r#"{"repo":"https://repo.slopkit.dev","updatedAt":"y","agents":[],"layers":[]}"#;
        let fetch = MockCatalog {
            public: Some(https.to_string()),
            s3: Some(s3.to_string()),
        };
        let catalog = load_catalog("https://repo.slopkit.dev", &fetch).unwrap();
        assert_eq!(catalog.updated_at, "x");
    }

    #[test]
    fn load_catalog_ignores_empty_public_body() {
        let fetch = MockCatalog {
            public: Some(String::new()),
            s3: Some(r#"{"repo":"r","updatedAt":"s3","agents":[],"layers":[]}"#.to_string()),
        };
        assert_eq!(
            load_catalog("https://repo.slopkit.dev", &fetch)
                .unwrap()
                .updated_at,
            "s3"
        );
    }

    #[test]
    fn load_catalog_falls_back_to_s3_then_empty() {
        let fetch = MockCatalog {
            public: None,
            s3: Some(r#"{"repo":"r","updatedAt":"y","agents":[],"layers":[]}"#.to_string()),
        };
        assert_eq!(
            load_catalog("https://repo.slopkit.dev", &fetch)
                .unwrap()
                .updated_at,
            "y"
        );
        let fetch = MockCatalog {
            public: None,
            s3: None,
        };
        let catalog = load_catalog("https://repo.slopkit.dev", &fetch).unwrap();
        assert!(catalog.agents.is_empty() && catalog.layers.is_empty());
        assert_eq!(catalog.repo, "https://repo.slopkit.dev");
    }

    #[test]
    fn narinfo_sizes_are_incremental() {
        let dir = std::env::temp_dir().join(format!("rig-narinfo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let write = |hash: &str, file_size: u64, refs: &str| {
            std::fs::write(
                dir.join(format!("{hash}.narinfo")),
                format!(
                    "StorePath: /nix/store/{hash}-x\nFileSize: {file_size}\nReferences: {refs}\n"
                ),
            )
            .unwrap();
        };
        let home = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let root = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let shared = "cccccccccccccccccccccccccccccccc";
        write(home, 10, shared);
        write(root, 20, shared);
        write(shared, 5, "");
        let sizes = card_pull_sizes(
            &dir,
            &[
                CardPullUnit {
                    name: "root".into(),
                    store_path: format!("/nix/store/{root}-x"),
                },
                CardPullUnit {
                    name: "home".into(),
                    store_path: format!("/nix/store/{home}-x"),
                },
            ],
        );
        assert_eq!(sizes.size_by_name.get("root"), Some(&25));
        assert_eq!(sizes.home_size_bytes, 10);
        assert_eq!(sizes.size_bytes, 35);
        let _ = std::fs::remove_dir_all(&dir);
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
    fn card_system_closure_default_is_empty() {
        assert_eq!(CardSystemClosure::default().store_path, None);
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

    /// The sync against a stub S3: one object map, answered by HEAD, written by
    /// PUT. Proves what actually leaves the machine, which the file-list unit
    /// tests cannot.
    #[test]
    fn sync_uploads_the_closure_once_and_replaces_only_what_differs() {
        use std::sync::Arc;

        use axum::body::Body;
        use axum::extract::State;
        use axum::http::{Method, StatusCode, Uri};
        use axum::response::{IntoResponse, Response};
        use axum::Router;

        type Objects = Arc<Mutex<HashMap<String, Vec<u8>>>>;

        async fn serve(
            State(objects): State<Objects>,
            method: Method,
            uri: Uri,
            body: axum::body::Bytes,
        ) -> Response {
            let path = uri.path().to_string();
            match method {
                Method::HEAD => match objects.lock().unwrap().get(&path) {
                    Some(bytes) => Response::new(Body::from(bytes.clone())),
                    None => StatusCode::NOT_FOUND.into_response(),
                },
                Method::PUT => {
                    objects.lock().unwrap().insert(path, body.to_vec());
                    StatusCode::OK.into_response()
                }
                _ => StatusCode::NOT_IMPLEMENTED.into_response(),
            }
        }

        let objects: Objects = Objects::default();
        let (address, server) = block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let app = Router::new().fallback(serve).with_state(objects.clone());
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            (address, server)
        });

        let cache = TempTree::new("sync-s3");
        let root = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let dep = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let unrelated = "cccccccccccccccccccccccccccccccc";
        let root_narinfo = format!(
            "StorePath: /nix/store/{root}-root\nFileSize: 4\nReferences: {dep}\nURL: nar/root.nar.xz\n"
        );
        cache.write(&format!("{root}.narinfo"), &root_narinfo);
        cache.write("nar/root.nar.xz", "root");
        cache.write(
            &format!("{dep}.narinfo"),
            &format!("StorePath: /nix/store/{dep}-dep\nFileSize: 3\nURL: nar/dep.nar.xz\n"),
        );
        cache.write("nar/dep.nar.xz", "dep");
        cache.write("nix-cache-info", "StoreDir: /nix/store\n");
        cache.write(
            &format!("{unrelated}.narinfo"),
            "URL: nar/unrelated.nar.xz\n",
        );
        cache.write("nar/unrelated.nar.xz", "x");

        let client = S3Client::new(
            S3Credentials {
                access_key_id: "key".to_string(),
                secret_access_key: "secret".to_string(),
                session_token: None,
                region: None,
                endpoint: None,
            },
            "repo",
            "garage",
            Some(format!("http://{address}")),
        )
        .unwrap();
        let store_paths = vec![format!("/nix/store/{root}-root")];
        let sync = |synced: &SyncedCache| {
            sync_binary_cache_to_s3(
                &client,
                "https://repo.test",
                cache.path(),
                &store_paths,
                synced,
            )
            .unwrap()
        };

        // The first publish writes the two narinfos, their NARs, and the cache
        // info. The unrelated image in the same dir stays out of it.
        let synced = SyncedCache::default();
        assert_eq!(sync(&synced), (5, 0));
        let keys: Vec<String> = objects.lock().unwrap().keys().cloned().collect();
        assert_eq!(keys.len(), 5);
        assert!(keys.iter().all(|key| !key.contains(unrelated)));

        // The run's own bookkeeping answers a second unit for the same closure.
        assert_eq!(sync(&synced), (0, 5));

        // A fresh run probes the remote instead: everything matches, so nothing
        // is uploaded again.
        assert_eq!(sync(&SyncedCache::default()), (0, 5));

        // A narinfo rewritten by a repair differs in size, so it is replaced.
        cache.write(
            &format!("{root}.narinfo"),
            &format!("{root_narinfo}NarHash: sha256-repaired\n"),
        );
        assert_eq!(sync(&SyncedCache::default()), (1, 4));

        // A NAR lost from the remote comes back without a narinfo PUT.
        objects
            .lock()
            .unwrap()
            .retain(|key, _| !key.ends_with("nar/dep.nar.xz"));
        assert_eq!(sync(&SyncedCache::default()), (1, 4));

        server.abort();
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
