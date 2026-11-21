//! `rig publish` and `rig repo remove`.
//!
//! Ports `rig/src/lib/publish.ts` and `rig/src/lib/repo-remove.ts`: evaluate the
//! workspace, build session roots, copy NARs into a local `file://` binary cache,
//! sync that cache to S3, write each requested tag's business card, and upsert
//! the repo catalog. Sizes come from the local cache's `narinfo` files.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use regex::Regex;
use serde_json::json;

use crate::core::async_rt::block_on;
use crate::core::avatar::svg_avatar;
use crate::core::card::{
    ArtifactCard, CardFlake, CardSystemClosure, CardSystemLayer, CardVersion, RepoCatalog,
};
use crate::core::error::RigError;
use crate::core::fs::chmod_tree_writable;
use crate::core::image_ref::{format_image_ref, parse_image_ref, ImageKind, ImageRef};
use rig_nix::system::{host_nix_system, parse_nix_system, NixSystem};

use crate::core::nix_system::try_closure_for_system;
use crate::core::paths::normalize_lexical;
use crate::core::time::now_rfc3339_millis;
use crate::registry::card_build::{
    build_agent_card, build_layer_card, catalog_entry_from_card, layer_ref, stamp_published_card,
    upsert_catalog_entry, website_url, AgentCardOptions, LayerCardOptions,
};
use crate::registry::card_html::{render_artifact_card, render_repo_home};
use crate::registry::catalog::{list_agents, list_layers, AgentInfo, LayerInfo};
use crate::registry::pull::{
    cache_object_prefix, cache_url, flake_metadata, object_prefix, parse_layer_ref,
    write_flake_ref, FlakeRefRecord, KitConfig,
};
use crate::registry::s3::{public_object_url, split_s3_repo, S3Client, S3Credentials};
use crate::session::secrets_s3::load_s3_credentials;
use rig_nix::bin::resolve_nix;
use rig_nix::build::{build_out_path, flake_installable};
use rig_nix::cache::{copy_to_cache, default_cache_dir};
use rig_nix::command;
use rig_nix::eval::{eval_agent, eval_catalog, eval_layer, LayerMeta};
use rig_nix::narinfo::{parse_narinfo, store_path_hash, NarinfoEntry};
use rig_nix::prefetch;
use rig_nix::process::failure_detail;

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
/// first requested tag, so `--tag v1` probes and publishes `@v1` — it never
/// implies `@latest`.
pub fn catalog_publish_images(
    repo: &str,
    layers: &[String],
    agents: &[String],
    tag: &str,
) -> Vec<String> {
    let base = repo.trim_end_matches('/');
    let mut images = Vec::new();
    for layer in layers {
        images.push(format!("{base}/layers/{layer}@{tag}"));
    }
    for agent in agents {
        images.push(format!("{base}/agents/{agent}@{tag}"));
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
    if existing.store_path.as_deref() != Some(store_path) {
        return false;
    }
    if let Some(materialize) = materialize_store_path {
        return existing.materialize_store_path.as_deref().unwrap_or("") == materialize;
    }
    true
}

pub(crate) struct AvatarFile {
    pub(crate) bytes: Vec<u8>,
    pub(crate) content_type: &'static str,
    pub(crate) file: &'static str,
}

pub(crate) fn avatar_file(root: &Path, name: &str) -> AvatarFile {
    let png = root
        .join("assets")
        .join("avatars")
        .join(format!("avatar-{name}.png"));
    if png.exists() {
        if let Ok(bytes) = std::fs::read(&png) {
            return AvatarFile {
                bytes,
                content_type: "image/png",
                file: "avatar.png",
            };
        }
    }
    AvatarFile {
        bytes: svg_avatar(name),
        content_type: "image/svg+xml",
        file: "avatar.svg",
    }
}

fn put_text(client: &S3Client, key: &str, text: &str, content_type: &str) -> Result<(), RigError> {
    block_on(client.put(key, text.as_bytes(), content_type))
}

/// Write `card.json`, the HTML page, and the avatar for one tag. Tags are
/// authoritative: publishing `@v1` never writes `@latest` — pass `--tag latest`
/// (or a ref tagged `latest`) to move the moving tag.
fn write_card_objects(
    client: &S3Client,
    root: &Path,
    image_ref: &ImageRef,
    card: &ArtifactCard,
) -> Result<(), RigError> {
    let prefix = object_prefix(image_ref);
    let html = render_artifact_card(card);
    let json = serde_json::to_string_pretty(card)
        .map_err(|e| RigError::new(format!("cannot encode card.json: {e}")))?;
    put_text(
        client,
        &format!("{prefix}/card.json"),
        &json,
        "application/json",
    )?;
    put_text(client, &prefix, &html, "text/html; charset=utf-8")?;
    let avatar = avatar_file(root, &image_ref.name);
    let key = format!("{prefix}/{}", avatar.file);
    block_on(client.put(&key, &avatar.bytes, avatar.content_type))?;
    Ok(())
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

/// Unique narinfo closure from a local `file://` cache.
pub fn walk_local_closure(cache_dir: &Path, store_path: &str) -> Vec<NarinfoEntry> {
    let mut out = Vec::new();
    visit_local(
        cache_dir,
        &store_path_hash(store_path),
        &mut HashSet::new(),
        &mut out,
    );
    out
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

fn walk_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), RigError> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| RigError::new(format!("cannot read {}: {e}", dir.display())))?;
    for entry in entries {
        let entry =
            entry.map_err(|e| RigError::new(format!("cannot read {}: {e}", dir.display())))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|e| RigError::new(format!("cannot stat {}: {e}", path.display())))?;
        if file_type.is_dir() {
            walk_files(&path, out)?;
        } else {
            out.push(path);
        }
    }
    Ok(())
}

/// Metadata files are tiny and must win over a stale remote copy: a narinfo
/// that points at a missing NAR is exactly the break this repairs, and skipping
/// it because the key already exists would preserve the break forever.
fn cache_file_overwrites(rel: &str) -> bool {
    rel.ends_with(".narinfo") || rel == "nix-cache-info"
}

/// Upload every file in a local binary cache once. Content-addressed files that
/// already exist remotely are skipped.
pub fn sync_binary_cache_to_s3(
    client: &S3Client,
    repo: &str,
    local_dir: &Path,
) -> Result<(u64, u64), RigError> {
    if !local_dir.exists() {
        return Err(RigError::new(format!(
            "binary cache dir missing: {}",
            local_dir.display()
        )));
    }
    let prefix = cache_object_prefix(repo);
    let mut files = Vec::new();
    walk_files(local_dir, &mut files)?;
    files.sort();
    let mut uploaded = 0u64;
    let mut skipped = 0u64;
    for file in files {
        let rel = file
            .strip_prefix(local_dir)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        let key = format!("{prefix}/{rel}");
        if !cache_file_overwrites(&rel) && block_on(client.head(&key))? {
            skipped += 1;
            continue;
        }
        let bytes = std::fs::read(&file)
            .map_err(|e| RigError::new(format!("cannot read {}: {e}", file.display())))?;
        log(&format!("cache {rel}: uploading ({} B)", bytes.len()));
        block_on(client.put(&key, &bytes, cache_content_type(&rel)))?;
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
) -> Result<u64, RigError> {
    let cache_dir = default_cache_dir();
    copy_to_cache(&cache_dir, store_paths)?;
    let (uploaded, _skipped) = sync_binary_cache_to_s3(client, repo, &cache_dir)?;
    Ok(uploaded)
}

// ---------------------------------------------------------------------------
// Layer flake archive
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerFlakeArchive {
    pub bytes: Vec<u8>,
    pub nar_hash: String,
    pub file_name: String,
}

fn safe_layer_rel(path: &str) -> Result<String, RigError> {
    if path.is_empty()
        || Path::new(path).is_absolute()
        || path.split(['/', '\\']).any(|part| part == "..")
    {
        return Err(RigError::new(format!("unsafe layer path '{path}'")));
    }
    Ok(path.to_string())
}

/// Reject layer imports that escape the layer root. Pure, filesystem-read only
/// (no `nix`), so it is directly testable. `root` must already be absolute.
pub fn check_layer_imports(root: &Path, name: &str) -> Result<(), RigError> {
    let root = normalize_lexical(root);
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut queue = vec![root.join("flake.nix")];
    while let Some(file) = queue.pop() {
        if !seen.insert(file.clone()) {
            continue;
        }
        if !file.is_file() {
            continue;
        }
        let body = std::fs::read_to_string(&file)
            .map_err(|e| RigError::new(format!("cannot read {}: {e}", file.display())))?;
        for raw in rig_nix::source::import_targets(&body) {
            let base = file.parent().unwrap_or(Path::new("."));
            let target = normalize_lexical(&base.join(&raw));
            if target.strip_prefix(&root).is_err() {
                return Err(RigError::new(format!(
                    "layer '{name}' imports a path outside the layer ({}); the flake archive must be self-contained",
                    target.display()
                )));
            }
            if target.is_file() {
                queue.push(target);
            }
        }
    }
    Ok(())
}

/// The exact `nix eval --impure --raw --expr <typeOf layer>` argv.
pub fn layer_eval_argv(nix: &Path, source_dir: &Path) -> Vec<String> {
    let expr = format!(
        "builtins.typeOf ((builtins.getFlake \"path:{}\").layer)",
        source_dir.display()
    );
    let mut argv = command::prefix(nix);
    argv.push("eval".to_string());
    argv.push("--impure".to_string());
    argv.push("--raw".to_string());
    argv.push("--expr".to_string());
    argv.push(expr);
    argv
}

/// The exact `nix hash path <local path>` argv.
///
/// A local-only command: it hashes a directory on this host and never touches a
/// flake, so it asks for `nix-command` alone.
pub fn hash_path_argv(nix: &Path, source: &Path) -> Vec<String> {
    let mut argv = command::local_prefix(nix);
    argv.push("hash".to_string());
    argv.push("path".to_string());
    argv.push(source.to_string_lossy().into_owned());
    argv
}

/// Make sure the source tree is a self-contained, evaluable layer flake.
pub fn validate_layer_flake(source_dir: &Path, name: &str) -> Result<(), RigError> {
    let root = normalize_lexical(
        &std::path::absolute(source_dir).unwrap_or_else(|_| source_dir.to_path_buf()),
    );
    if !root.join("flake.nix").exists() {
        return Err(RigError::new(format!(
            "layer '{name}' cannot be published: missing flake.nix"
        )));
    }
    check_layer_imports(&root, name)?;

    let nix = resolve_nix()?;
    let argv = layer_eval_argv(&nix, &root);
    let output = command::run(&argv, &command::cache_dir(), None)?;
    if !output.status.success() || String::from_utf8_lossy(&output.stdout).trim() != "lambda" {
        return Err(RigError::new(format!(
            "layer '{name}' cannot be published: flake has no evaluable layer output"
        )));
    }
    Ok(())
}

fn unique_staging(tag: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir().join(format!("rig-{tag}-{}-{n}", std::process::id()))
}

/// Remove publish staging, tolerating Nix's read-only trees.
pub fn remove_publish_staging(path: &Path) {
    if !path.exists() {
        return;
    }
    chmod_tree_writable(path);
    let _ = std::fs::remove_dir_all(path);
}

fn copy_dir_all(src: &Path, dst: &Path) -> Result<(), RigError> {
    std::fs::create_dir_all(dst)
        .map_err(|e| RigError::new(format!("cannot create {}: {e}", dst.display())))?;
    for entry in std::fs::read_dir(src)
        .map_err(|e| RigError::new(format!("cannot read {}: {e}", src.display())))?
    {
        let entry =
            entry.map_err(|e| RigError::new(format!("cannot read {}: {e}", src.display())))?;
        let file_type = entry
            .file_type()
            .map_err(|e| RigError::new(format!("cannot stat {:?}: {e}", entry.path())))?;
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_all(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)
                .map_err(|e| RigError::new(format!("cannot copy {:?}: {e}", entry.path())))?;
        }
    }
    Ok(())
}

fn run_nix_json(argv: &[String], label: &str) -> Result<Vec<u8>, RigError> {
    let output = command::run(argv, &command::cache_dir(), None)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(RigError::new(format!("{label}: {}", stderr.trim())));
    }
    Ok(output.stdout)
}

/// Deterministic gzip archive of a layer flake plus its content lock.
pub fn archive_layer_flake(source_dir: &Path, name: &str) -> Result<LayerFlakeArchive, RigError> {
    validate_layer_flake(source_dir, name)?;
    let staging = unique_staging("layer");
    let archive = staging.join("flake.tar.gz");
    let result = (|| {
        std::fs::create_dir_all(staging.join("layer"))
            .map_err(|e| RigError::new(format!("cannot create staging: {e}")))?;
        copy_dir_all(source_dir, &staging.join("layer"))?;
        let status = Command::new("tar")
            .args([
                "-czf",
                archive.to_string_lossy().as_ref(),
                "--sort=name",
                "--mtime=@0",
                "--owner=0",
                "--group=0",
                "--numeric-owner",
                "-C",
                staging.to_string_lossy().as_ref(),
                "layer",
            ])
            .status()
            .map_err(|e| RigError::new(format!("could not archive layer '{name}': {e}")))?;
        if !status.success() {
            return Err(RigError::new(format!(
                "could not archive layer '{name}': tar exited with {status}"
            )));
        }
        let bytes = std::fs::read(&archive)
            .map_err(|e| RigError::new(format!("cannot read archive: {e}")))?;
        let nix = resolve_nix()?;
        let source = std::path::absolute(source_dir).unwrap_or_else(|_| source_dir.to_path_buf());
        let argv = prefetch::argv(&nix, &format!("path:{}", source.display()));
        let prefetched = run_nix_json(&argv, &format!("could not lock layer '{name}'"))
            .ok()
            .and_then(|stdout| prefetch::parse(&stdout).ok())
            .and_then(|value| value.hash());
        let nar_hash = match prefetched {
            Some(hash) => hash,
            None => {
                let argv = hash_path_argv(&nix, &source);
                let hashed = command::run(&argv, &command::cache_dir(), None)
                    .map_err(|e| RigError::new(format!("could not hash layer '{name}': {e}")))?;
                let printed = String::from_utf8_lossy(&hashed.stdout).trim().to_string();
                if hashed.status.success() && printed.starts_with("sha256-") {
                    printed
                } else {
                    return Err(RigError::new(format!(
                        "could not lock layer '{name}': Nix returned no narHash"
                    )));
                }
            }
        };
        Ok(LayerFlakeArchive {
            bytes,
            nar_hash,
            file_name: "flake.tar.gz".to_string(),
        })
    })();
    remove_publish_staging(&staging);
    result
}

#[derive(Debug)]
struct ResolvedLayerSource {
    dir: PathBuf,
    ephemeral: bool,
}

fn existing_layer_source(root: &Path, layer: &LayerMeta) -> Option<PathBuf> {
    if !layer.dir.is_empty() {
        let dir = PathBuf::from(&layer.dir);
        if dir.exists() {
            return Some(dir);
        }
    }
    let checkout = root.join("layers").join(&layer.name);
    if checkout.join("flake.nix").exists() {
        return Some(checkout);
    }
    None
}

fn locked_input_url(locked: &serde_json::Value) -> Option<String> {
    if let Some(url) = locked.get("url").and_then(serde_json::Value::as_str) {
        if !url.is_empty() {
            return Some(url.to_string());
        }
    }
    let node_type = locked.get("type").and_then(serde_json::Value::as_str);
    if node_type == Some("github") {
        let owner = locked.get("owner").and_then(serde_json::Value::as_str)?;
        let repo = locked.get("repo").and_then(serde_json::Value::as_str)?;
        let rev = locked.get("rev").and_then(serde_json::Value::as_str)?;
        return Some(format!("github:{owner}/{repo}/{rev}"));
    }
    None
}

/// The source tree of a layer's locked input, fetched when the workspace has no
/// copy of it.
///
/// The answer has two shapes, and they are not the same question:
///
/// - `Ok(None)` — there is nothing remote to fetch: no lock, no node for the
///   layer, or a `path` node that is not on this disk. The caller falls through
///   to publishing the layer from its eval export, as it always has.
/// - `Err` — the lock names something to fetch and the fetch did not produce a
///   usable tree: nix missing, a non-zero exit, output that is not the prefetch
///   JSON, no store path in it, or a store path without a `flake.nix`. The
///   operator can act on every one of those, and none of them is "the layer has
///   no source".
///
/// Collapsing the second into `.ok()?` is what used to turn a certificate
/// failure into "layer '<name>' source directory is missing; cannot publish a
/// flake archive", with nix's own words dropped on the floor.
fn prefetch_locked_layer_input(root: &Path, name: &str) -> Result<Option<PathBuf>, RigError> {
    let lock_path = root.join("flake.lock");
    if !lock_path.exists() {
        return Ok(None);
    }
    let Ok(text) = std::fs::read_to_string(&lock_path) else {
        return Ok(None);
    };
    let Ok(lock) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Ok(None);
    };
    let Some(locked) = lock
        .get("nodes")
        .and_then(|nodes| nodes.get(name))
        .and_then(|node| node.get("locked"))
    else {
        return Ok(None);
    };
    if locked.get("type").and_then(serde_json::Value::as_str) == Some("path") {
        // A local path input: whatever is on disk is the answer, and its absence
        // is the fall-through the caller has always taken.
        return Ok(locked
            .get("path")
            .and_then(serde_json::Value::as_str)
            .map(PathBuf::from)
            .filter(|candidate| candidate.join("flake.nix").exists()));
    }
    let Some(url) = locked_input_url(locked) else {
        return Ok(None);
    };
    let nix = resolve_nix().map_err(|err| locked_input_fetch_error(name, &url, &err.message))?;
    let argv = prefetch::argv(&nix, &url);
    let output = command::run(&argv, &command::cache_dir(), None)
        .map_err(|err| locked_input_fetch_error(name, &url, &err.message))?;
    if !output.status.success() {
        return Err(locked_input_fetch_error(
            name,
            &url,
            &failure_detail(&output),
        ));
    }
    let parsed = prefetch::parse(&output.stdout).map_err(|err| {
        locked_input_fetch_error(name, &url, &format!("unreadable prefetch output: {err}"))
    })?;
    let store_path = parsed
        .store_path
        .ok_or_else(|| locked_input_fetch_error(name, &url, "nix printed no store path"))?;
    let candidate = PathBuf::from(&store_path);
    if !candidate.join("flake.nix").exists() {
        return Err(locked_input_fetch_error(
            name,
            &url,
            &format!("the prefetched tree at {store_path} has no flake.nix"),
        ));
    }
    Ok(Some(candidate))
}

/// Report a locked-input fetch that ran and failed, naming the layer, the ref as
/// the lock holds it, and what nix said.
fn locked_input_fetch_error(name: &str, url: &str, detail: &str) -> RigError {
    RigError::new(format!(
        "layer '{name}' cannot be published: could not fetch its locked input '{url}': {detail}"
    ))
}

fn assert_reconstructable(layer: &LayerMeta) -> Result<(), RigError> {
    let blocked = !layer.packages.is_empty()
        || !layer.mcp.is_empty()
        || !layer.models.providers.is_empty()
        || layer.models.default.is_some()
        || !layer.scripts.is_empty()
        || !layer.triggers.is_empty()
        || layer.trigger_provider.is_some();
    if blocked {
        return Err(RigError::new(format!(
            "layer '{}' source directory is missing; cannot publish a flake archive",
            layer.name
        )));
    }
    Ok(())
}

/// Skill-only layers are fully described by the eval export; write that as a
/// self-contained flake when no source tree exists.
fn materialize_layer_source(layer: &LayerMeta) -> Result<PathBuf, RigError> {
    assert_reconstructable(layer)?;
    if !Regex::new(r"^[A-Za-z_][A-Za-z0-9_-]*$")
        .unwrap()
        .is_match(&layer.name)
    {
        return Err(RigError::new(format!("unsafe layer name '{}'", layer.name)));
    }
    let dir = unique_staging("layer-src");
    std::fs::create_dir_all(&dir)
        .map_err(|e| RigError::new(format!("cannot create {}: {e}", dir.display())))?;
    let mut skills = Vec::new();
    for skill in &layer.skills {
        safe_layer_rel(&skill.name)?;
        let mut path_json = serde_json::Value::Null;
        if let Some(path) = &skill.path {
            let source = PathBuf::from(path);
            if !source.exists() {
                return Err(RigError::new(format!(
                    "layer '{}' skill '{}' source is missing",
                    layer.name, skill.name
                )));
            }
            let rel = if source.is_dir() {
                format!("skills/{}", skill.name)
            } else {
                let base = source
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                format!("skills/{}/{base}", skill.name)
            };
            let target = dir.join(&rel);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    RigError::new(format!("cannot create {}: {e}", parent.display()))
                })?;
            }
            if source.is_dir() {
                copy_dir_all(&source, &target)?;
            } else {
                std::fs::copy(&source, &target)
                    .map_err(|e| RigError::new(format!("cannot copy {}: {e}", source.display())))?;
            }
            path_json = serde_json::Value::String(rel);
        }
        skills.push(json!({
            "name": skill.name,
            "repo": skill.repo,
            "skill": skill.skill,
            "rev": skill.rev,
            "hash": skill.hash,
            "path": path_json,
        }));
    }
    let mut files = serde_json::Map::new();
    for file in &layer.files {
        let rel = format!("files/{}", safe_layer_rel(&file.path)?);
        let source = PathBuf::from(&file.source);
        if !source.exists() {
            return Err(RigError::new(format!(
                "layer '{}' file '{}' source is missing",
                layer.name, file.path
            )));
        }
        let target = dir.join(&rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| RigError::new(format!("cannot create {}: {e}", parent.display())))?;
        }
        if source.is_dir() {
            copy_dir_all(&source, &target)?;
        } else {
            std::fs::copy(&source, &target)
                .map_err(|e| RigError::new(format!("cannot copy {}: {e}", source.display())))?;
        }
        files.insert(
            file.path.clone(),
            json!({ "source": rel, "mergeable": file.mergeable }),
        );
    }
    let spec = json!({
        "description": layer.description.clone(),
        "compose": layer.depends.clone(),
        "skills": skills,
        "files": files,
        "hooks": layer.hooks.iter().map(|hook| json!({ "id": hook.id, "command": hook.command })).collect::<Vec<_>>(),
        "secrets": layer.secrets.iter().map(|(name, secret)| (name.clone(), json!({
            "description": secret.description.clone(),
            "required": secret.required,
            "default": secret.default.clone(),
            "secret": secret.secret,
        }))).collect::<serde_json::Map<_, _>>(),
        "sandbox": {
            "networkAllow": layer.sandbox.network_allow.iter().map(|rule| json!({
                "domain": rule.domain.clone(),
                "ip": rule.ip.clone(),
                "cidr": rule.cidr.clone(),
            })).collect::<Vec<_>>(),
            "networkDeny": layer.sandbox.network_deny.iter().map(|rule| json!({
                "domain": rule.domain.clone(),
                "ip": rule.ip.clone(),
                "cidr": rule.cidr.clone(),
            })).collect::<Vec<_>>(),
            "fsWriteAllow": layer.sandbox.fs_write_allow.clone(),
            "fsWriteDeny": layer.sandbox.fs_write_deny.clone(),
        },
    });
    std::fs::write(
        dir.join("spec.json"),
        serde_json::to_string(&spec).unwrap_or_default(),
    )
    .map_err(|e| RigError::new(format!("cannot write spec.json: {e}")))?;
    std::fs::write(
        dir.join("flake.nix"),
        "{\n  description = \"rig layer\";\n  outputs = { self, ... }: {\n    layer = import ./default.nix;\n  };\n}\n",
    )
    .map_err(|e| RigError::new(format!("cannot write flake.nix: {e}")))?;
    const DEFAULT_NIX: &str = r#"{ lib, layers, ... }:
let
  spec = builtins.fromJSON (builtins.readFile ./spec.json);
  rel = p: ./. + ("/" + p);
  skill = s: {
    inherit (s) name;
  }
  // lib.optionalAttrs (s.repo != null) { inherit (s) repo; }
  // lib.optionalAttrs (s.skill != null) { inherit (s) skill; }
  // lib.optionalAttrs (s.rev != null) { inherit (s) rev; }
  // lib.optionalAttrs (s.hash != null) { inherit (s) hash; }
  // lib.optionalAttrs (s.path != null) { path = rel s.path; };
  file = f: {
    source = rel f.source;
    mergeable = f.mergeable;
  };
in
{
  description = spec.description;
  skills = map skill spec.skills;
  sandbox = {
    network.allow = spec.sandbox.networkAllow;
    network.deny = spec.sandbox.networkDeny;
    fs.writeAllow = spec.sandbox.fsWriteAllow;
    fs.writeDeny = spec.sandbox.fsWriteDeny;
  };
}
// lib.optionalAttrs (spec.compose != [ ]) {
  compose = map (name: layers.${name}) spec.compose;
}
// lib.optionalAttrs (spec.files != { }) {
  files = lib.mapAttrs (_: file) spec.files;
}
// lib.optionalAttrs (spec.hooks != [ ]) {
  hooks = spec.hooks;
}
// lib.optionalAttrs (spec.secrets != { }) {
  secrets = spec.secrets;
}
"#;
    std::fs::write(dir.join("default.nix"), DEFAULT_NIX)
        .map_err(|e| RigError::new(format!("cannot write default.nix: {e}")))?;
    Ok(dir)
}

/// Source tree for the published flake. Never skip the archive.
fn resolve_layer_source(root: &Path, layer: &LayerMeta) -> Result<ResolvedLayerSource, RigError> {
    if let Some(dir) = existing_layer_source(root, layer) {
        return Ok(ResolvedLayerSource {
            dir,
            ephemeral: false,
        });
    }
    if let Some(dir) = prefetch_locked_layer_input(root, &layer.name)? {
        return Ok(ResolvedLayerSource {
            dir,
            ephemeral: false,
        });
    }
    Ok(ResolvedLayerSource {
        dir: materialize_layer_source(layer)?,
        ephemeral: true,
    })
}

fn archive_resolved_layer(root: &Path, layer: &LayerMeta) -> Result<LayerFlakeArchive, RigError> {
    let source = resolve_layer_source(root, layer)?;
    let result = archive_layer_flake(&source.dir, &layer.name);
    if source.ephemeral {
        remove_publish_staging(&source.dir);
    }
    result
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
) -> Result<PublishedLayer, RigError> {
    log(&format!("layer {name}: evaluating"));
    let layer = eval_layer(root, name)?;
    let substituter = cache_url(repo);
    let reference = ImageRef {
        repo: repo.to_string(),
        kind: ImageKind::Layer,
        name: name.to_string(),
        tag: tag.to_string(),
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

    if !layer.packages.is_empty() {
        uploaded = push_paths_to_cache(client, repo, std::slice::from_ref(&store_path))?;
        size_bytes = local_closure_file_size(&default_cache_dir(), &store_path);
    }

    let next_versions = next_card_versions(tags, versions, size_bytes);
    let mut card: Option<ArtifactCard> = None;
    for tag in tags.iter() {
        let tag_ref = ImageRef {
            tag: tag.clone(),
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
            layer_closure(&store_path, size_bytes),
            remote_prev.as_ref(),
        );
        log(&format!("layer {name}: writing card @{tag}"));
        let archive_key = format!("{}/{}", object_prefix(&tag_ref), archive.file_name);
        block_on(client.put(&archive_key, &archive.bytes, "application/gzip"))?;
        write_card_objects(client, root, &tag_ref, &stamped)?;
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
            ..reference
        },
        store_path,
        uploaded,
        card,
        unchanged: false,
    })
}

fn layer_closure(store_path: &str, size_bytes: u64) -> CardSystemClosure {
    CardSystemClosure {
        store_path: (!store_path.is_empty()).then_some(store_path.to_string()),
        size_bytes: Some(size_bytes),
        ..CardSystemClosure::default()
    }
}

/// Publish one image (parsed from `image`) to its repository.
pub fn publish_image(
    root: &Path,
    image: &str,
    opts: PublishOpts,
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
    publish_image_with_client(root, &reference, &client, opts, system)
}

fn publish_image_with_client(
    root: &Path,
    reference: &ImageRef,
    client: &S3Client,
    opts: PublishOpts,
    system: NixSystem,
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

    let root_push =
        push_paths_to_cache(client, &reference.repo, std::slice::from_ref(&store_path))?;
    let home_push = push_paths_to_cache(
        client,
        &reference.repo,
        std::slice::from_ref(&materialize_path),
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
    let size_bytes = sizes.size_bytes;
    let home_size_bytes = sizes.home_size_bytes;

    let totals = publish_totals(&layer_results);
    let uploaded = totals.uploaded + root_push + home_push;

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
            store_path: Some(store_path.clone()),
            materialize_store_path: Some(materialize_path.clone()),
            size_bytes: Some(size_bytes),
            home_size_bytes: Some(home_size_bytes),
            layers: Some(layers_map),
        };
        let stamped = stamp_published_card(built, system, closure, remote_prev.as_ref());
        log(&format!("writing card @{tag}"));
        let tag_ref = ImageRef {
            tag: tag.clone(),
            ..reference.clone()
        };
        write_card_objects(client, root, &tag_ref, &stamped)?;
        card = Some(stamped);
    }
    let card = card.expect("at least one tag");
    upsert_catalog_entry(&mut catalog, catalog_entry_from_card(&card));
    log("writing catalog");
    write_repo_home(client, root, &catalog)?;

    Ok(PublishResult {
        image: format_image_ref(&ImageRef {
            tag: primary_tag.clone(),
            ..reference.clone()
        }),
        website: website_url(&ImageRef {
            tag: primary_tag,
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
    for image in images {
        results.push(publish_image(
            root,
            &image,
            PublishOpts {
                tags: Some(publish_tags.clone()),
                system: opts.system,
            },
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
    R.get_or_init(|| Regex::new(r"^(layers|agents)/([^/@]+)(?:@[^/]*)?$").unwrap())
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
    let name = match trimmed.rfind('@') {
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

    #[test]
    fn layer_eval_argv_asks_for_the_layer_output() {
        assert_eq!(
            layer_eval_argv(Path::new("/nix/bin/nix"), Path::new("/w/layers/x")),
            {
                let mut expected = command::prefix(Path::new("/nix/bin/nix"));
                expected.extend(
                    [
                        "eval",
                        "--impure",
                        "--raw",
                        "--expr",
                        "builtins.typeOf ((builtins.getFlake \"path:/w/layers/x\").layer)",
                    ]
                    .into_iter()
                    .map(String::from),
                );
                expected
            }
        );
    }

    #[test]
    fn hash_path_argv_asks_for_nix_command_only() {
        assert_eq!(
            hash_path_argv(Path::new("/nix/bin/nix"), Path::new("/w/layers/x")),
            {
                let mut expected = command::local_prefix(Path::new("/nix/bin/nix"));
                expected.extend(
                    ["hash", "path", "/w/layers/x"]
                        .into_iter()
                        .map(String::from),
                );
                expected
            }
        );
    }
    use crate::registry::pull::{RegistryDecl, RegistryLayers};
    use rig_nix::eval::{Trigger, TriggerProvider};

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
    fn cache_metadata_is_always_overwritten() {
        assert!(cache_file_overwrites("abc.narinfo"));
        assert!(cache_file_overwrites("nix-cache-info"));
        assert!(!cache_file_overwrites("nar/abc.nar.xz"));
        assert!(!cache_file_overwrites("nar/abc.nar.zst"));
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
            image: "https://repo.slopkit.dev/agents/x@latest".into(),
            website: "https://repo.slopkit.dev/agents/x@latest".into(),
            store_path: "/nix/store/a".into(),
            cache_url: "https://repo.slopkit.dev/cache".into(),
            uploaded: 3,
            layers_published: vec!["base".into(), "git".into()],
        };
        assert_eq!(
            format_publish_line(&same),
            "published https://repo.slopkit.dev/agents/x@latest storePath=/nix/store/a cache=https://repo.slopkit.dev/cache uploaded=3 layers=base,git"
        );

        let different = PublishResult {
            image: "s3://bucket/agents/x@1".into(),
            website: "https://bucket.s3.amazonaws.com/agents/x@1".into(),
            store_path: String::new(),
            cache_url: "c".into(),
            uploaded: 0,
            layers_published: Vec::new(),
        };
        assert_eq!(
            format_publish_line(&different),
            "published https://bucket.s3.amazonaws.com/agents/x@1 image=s3://bucket/agents/x@1 storePath= cache=c uploaded=0 layers=(none new)"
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
                "https://repo.slopkit.dev/layers/base@v1".to_string(),
                "https://repo.slopkit.dev/agents/devops@v1".to_string(),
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
            ..ArtifactCard::default()
        };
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
            resolve_repo_remove_target("layers/base@1", "https://repo.slopkit.dev", &catalog)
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
            resolve_repo_remove_target("devops@latest", "https://repo.slopkit.dev", &catalog)
                .unwrap()
                .kind,
            ImageKind::Agent
        );
        assert_eq!(
            resolve_repo_remove_target(
                "https://repo.slopkit.dev/agents/devops@1",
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
        let closure = layer_closure("", 0);
        assert!(closure.store_path.is_none());
        let closure = layer_closure("/nix/store/x", 5);
        assert_eq!(closure.store_path.as_deref(), Some("/nix/store/x"));
    }

    #[test]
    fn card_system_closure_default_is_empty() {
        assert_eq!(CardSystemClosure::default().store_path, None);
    }

    struct ImportTemp(PathBuf);

    impl ImportTemp {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("rig-layer-imports-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn write(&self, rel: &str, body: &str) {
            let path = self.0.join(rel);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(path, body).unwrap();
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for ImportTemp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn push_layer_rejects_unknown_http_and_non_flake_sources() {
        let tmp = ImportTemp::new("push-layer");
        tmp.write("src/default.nix", "{ ... }: { }\n");

        let err = push_layer(
            &tmp.path().join("src"),
            "nope/git@v1",
            &KitConfig::default(),
        )
        .unwrap_err();
        assert_eq!(err.message, "unknown registry 'nope'");

        let mut no_base = cfg_with_layer_registry("local", "");
        no_base.registries.get_mut("local").unwrap().layers = None;
        let err = push_layer(&tmp.path().join("src"), "local/git@v1", &no_base).unwrap_err();
        assert_eq!(err.message, "registry 'local' has no layers.baseUrl");

        let http = cfg_with_layer_registry("web", "https://example.test/layers");
        let err = push_layer(&tmp.path().join("src"), "web/git@v1", &http).unwrap_err();
        assert!(err.message.contains("push to http(s) registry 'web'"));

        let fs = cfg_with_layer_registry("fs", tmp.path().to_string_lossy().as_ref());
        let err = push_layer(&tmp.path().join("src"), "fs/git@v1", &fs).unwrap_err();
        assert!(err.message.contains("missing flake.nix"));
    }

    #[test]
    fn reconstructable_rejects_layers_with_triggers() {
        let mut triggers = LayerMeta {
            name: "webhook".into(),
            ..LayerMeta::default()
        };
        triggers
            .triggers
            .insert("mention".into(), Trigger::default());
        assert!(assert_reconstructable(&triggers).is_err());

        let provider = LayerMeta {
            name: "webhook".into(),
            trigger_provider: Some(TriggerProvider::default()),
            ..LayerMeta::default()
        };
        assert!(assert_reconstructable(&provider).is_err());

        // A skill-only layer is still reconstructable.
        let skills_only = LayerMeta {
            name: "skills-only".into(),
            ..LayerMeta::default()
        };
        assert!(assert_reconstructable(&skills_only).is_ok());
    }

    #[test]
    fn transitive_dotdot_import_inside_root_is_accepted() {
        let tmp = ImportTemp::new("inside");
        tmp.write("flake.nix", "import ./sub/x.nix\n");
        tmp.write("sub/x.nix", "import ../common.nix\n");
        tmp.write("common.nix", "{ }\n");
        assert!(check_layer_imports(tmp.path(), "inside").is_ok());
    }

    #[test]
    fn dotdot_import_escaping_root_is_rejected() {
        // `outside.nix` sits next to (not inside) the layer root.
        let parent = ImportTemp::new("outside");
        parent.write("outside.nix", "{ }\n");
        let root = parent.path().join("layer");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("flake.nix"), "import ./sub/x.nix\n").unwrap();
        std::fs::write(root.join("sub/x.nix"), "import ../../outside.nix\n").unwrap();
        let err = check_layer_imports(&root, "escape").unwrap_err();
        assert!(
            err.message.contains("imports a path outside the layer"),
            "got: {}",
            err.message
        );
    }

    fn catalog_layer(name: &str, dir: &str) -> LayerMeta {
        LayerMeta {
            name: name.to_string(),
            dir: dir.to_string(),
            ..LayerMeta::default()
        }
    }

    fn write_lock_node(root: &Path, name: &str, locked: serde_json::Value) {
        let lock = serde_json::json!({ "nodes": { name: { "locked": locked } } });
        std::fs::write(root.join("flake.lock"), lock.to_string()).unwrap();
    }

    #[test]
    fn resolve_layer_source_prefers_the_eval_exported_dir() {
        let tmp = ImportTemp::new("resolve-exported");
        tmp.write("layers/demo/flake.nix", "{ }\n");
        tmp.write("elsewhere/demo/flake.nix", "{ }\n");

        // The catalog's `dir` is where the composed layer came from.
        let resolved = resolve_layer_source(
            tmp.path(),
            &catalog_layer("demo", tmp.path().join("elsewhere/demo").to_str().unwrap()),
        )
        .unwrap();
        assert_eq!(resolved.dir, tmp.path().join("elsewhere/demo"));
        assert!(!resolved.ephemeral);

        // A stale export falls back to the workspace checkout.
        let resolved = resolve_layer_source(
            tmp.path(),
            &catalog_layer("demo", tmp.path().join("gone/demo").to_str().unwrap()),
        )
        .unwrap();
        assert_eq!(resolved.dir, tmp.path().join("layers/demo"));
        assert!(!resolved.ephemeral);
    }

    #[test]
    fn resolve_layer_source_prefers_the_workspace_copy_over_the_locked_input() {
        let tmp = ImportTemp::new("resolve-workspace");
        tmp.write("layers/demo/flake.nix", "{ }\n");
        tmp.write("vendor/demo/flake.nix", "{ }\n");
        write_lock_node(
            tmp.path(),
            "demo",
            serde_json::json!({
                "type": "path",
                "path": tmp.path().join("vendor/demo").to_str().unwrap(),
            }),
        );

        let resolved = resolve_layer_source(tmp.path(), &catalog_layer("demo", "")).unwrap();
        assert_eq!(resolved.dir, tmp.path().join("layers/demo"));
        assert!(!resolved.ephemeral);
    }

    #[test]
    fn resolve_layer_source_falls_back_to_the_locked_input() {
        let tmp = ImportTemp::new("resolve-locked");
        tmp.write("vendor/demo/flake.nix", "{ }\n");
        write_lock_node(
            tmp.path(),
            "demo",
            serde_json::json!({
                "type": "path",
                "path": tmp.path().join("vendor/demo").to_str().unwrap(),
            }),
        );

        let resolved = resolve_layer_source(tmp.path(), &catalog_layer("demo", "")).unwrap();
        assert_eq!(resolved.dir, tmp.path().join("vendor/demo"));
        assert!(!resolved.ephemeral);
    }

    #[test]
    fn resolve_layer_source_synthesizes_a_flake_for_a_skill_only_layer() {
        let tmp = ImportTemp::new("resolve-synth");

        let resolved = resolve_layer_source(tmp.path(), &catalog_layer("skills-only", "")).unwrap();

        assert!(resolved.ephemeral);
        assert!(resolved.dir.join("flake.nix").is_file());
        assert!(resolved.dir.join("default.nix").is_file());
        let spec: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(resolved.dir.join("spec.json")).unwrap())
                .unwrap();
        assert_eq!(spec["skills"], serde_json::json!([]));
        assert_eq!(spec["files"], serde_json::json!({}));

        // The synthesized tree is publish staging: it does not outlive the run.
        remove_publish_staging(&resolved.dir);
        assert!(!resolved.dir.exists());
    }

    #[test]
    fn a_layer_with_packages_and_no_source_is_not_synthesized() {
        let tmp = ImportTemp::new("resolve-blocked");
        let layer = LayerMeta {
            name: "git".into(),
            packages: vec!["git".into()],
            ..LayerMeta::default()
        };

        let err = resolve_layer_source(tmp.path(), &layer).unwrap_err();

        assert_eq!(
            err.message,
            "layer 'git' source directory is missing; cannot publish a flake archive"
        );
    }

    /// A fake S3 endpoint: `HEAD` answers 200 for a key the test seeded and 404
    /// otherwise, `PUT` records the key and answers 200. Real `S3Client` code
    /// drives it, so the sync's upload/skip decision is observed, not restated.
    struct FakeS3 {
        endpoint: String,
        puts: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl FakeS3 {
        fn start(existing: &[&str]) -> Self {
            use std::io::Write;

            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let present: std::collections::HashSet<String> =
                existing.iter().map(|key| key.to_string()).collect();
            let puts = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let recorded = std::sync::Arc::clone(&puts);
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    let Some((method, path)) = read_request(&mut stream) else {
                        continue;
                    };
                    let response = match method.as_str() {
                        "HEAD" if present.contains(&path) => "200 OK",
                        "HEAD" => "404 Not Found",
                        "PUT" => {
                            recorded.lock().unwrap().push(path);
                            "200 OK"
                        }
                        _ => "405 Method Not Allowed",
                    };
                    let _ = stream.write_all(
                        format!(
                            "HTTP/1.1 {response}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                        )
                        .as_bytes(),
                    );
                }
            });
            Self { endpoint, puts }
        }

        fn client(&self) -> S3Client {
            S3Client::for_repo(
                "s3://bucket",
                S3Credentials {
                    endpoint: Some(self.endpoint.clone()),
                    ..S3Credentials::default()
                },
            )
            .unwrap()
        }

        fn puts(&self) -> Vec<String> {
            self.puts.lock().unwrap().clone()
        }
    }

    /// Read one request off `stream` and drain its body; the sync answers on
    /// `connection: close`, so each request gets its own socket.
    fn read_request(stream: &mut std::net::TcpStream) -> Option<(String, String)> {
        use std::io::Read;

        let mut buf = Vec::new();
        let header_end = loop {
            if let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
                break pos + 4;
            }
            let mut chunk = [0u8; 4096];
            let read = stream.read(&mut chunk).ok()?;
            if read == 0 {
                return None;
            }
            buf.extend_from_slice(&chunk[..read]);
        };
        let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let mut lines = head.split("\r\n");
        let mut request = lines.next()?.split(' ');
        let method = request.next()?.to_string();
        let path = request.next()?.to_string();
        let body_len = lines
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
            .and_then(|(_, value)| value.trim().parse::<usize>().ok())
            .unwrap_or(0);
        let mut have = buf.len() - header_end;
        while have < body_len {
            let mut chunk = [0u8; 4096];
            let read = stream.read(&mut chunk).ok()?;
            if read == 0 {
                break;
            }
            have += read;
        }
        Some((method, path))
    }

    #[test]
    fn cache_sync_rewrites_metadata_and_skips_a_nar_already_uploaded() {
        let dir = std::env::temp_dir().join(format!("rig-cache-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("nar")).unwrap();
        std::fs::write(dir.join("nix-cache-info"), "StoreDir: /nix/store\n").unwrap();
        std::fs::write(dir.join("abc.narinfo"), "StorePath: /nix/store/abc-x\n").unwrap();
        std::fs::write(dir.join("nar/abc.nar.xz"), b"nar bytes").unwrap();

        // The remote already holds every object. A narinfo that points at a
        // missing NAR is the break a skip would preserve, so the two metadata
        // files are rewritten and only the content-addressed NAR is skipped.
        let remote = FakeS3::start(&[
            "/bucket/cache/nix-cache-info",
            "/bucket/cache/abc.narinfo",
            "/bucket/cache/nar/abc.nar.xz",
        ]);
        let counts = sync_binary_cache_to_s3(&remote.client(), "s3://bucket", &dir).unwrap();
        assert_eq!(counts, (2, 1));
        assert_eq!(
            remote.puts(),
            vec![
                "/bucket/cache/abc.narinfo".to_string(),
                "/bucket/cache/nix-cache-info".to_string(),
            ]
        );

        // An empty remote takes the whole cache, once.
        let empty = FakeS3::start(&[]);
        let counts = sync_binary_cache_to_s3(&empty.client(), "s3://bucket", &dir).unwrap();
        assert_eq!(counts, (3, 0));
        assert_eq!(
            empty.puts(),
            vec![
                "/bucket/cache/abc.narinfo".to_string(),
                "/bucket/cache/nar/abc.nar.xz".to_string(),
                "/bucket/cache/nix-cache-info".to_string(),
            ]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn archive_layer_flake_is_stable_for_the_same_tree() {
        if resolve_nix().is_err() {
            eprintln!("skipping archive_layer_flake_is_stable_for_the_same_tree: no nix on PATH");
            return;
        }
        let tmp = ImportTemp::new("archive");
        tmp.write(
            "flake.nix",
            "{ outputs = { self, ... }: { layer = import ./default.nix; }; }\n",
        );
        tmp.write(
            "default.nix",
            "{ lib, layers, ... }: { description = \"demo\"; }\n",
        );
        tmp.write("files/b.txt", "b\n");
        tmp.write("files/a.txt", "a\n");

        let first = archive_layer_flake(tmp.path(), "demo").unwrap();
        let second = archive_layer_flake(tmp.path(), "demo").unwrap();

        // A republish of an unchanged tree must not move the cache bytes.
        assert_eq!(first.nar_hash, second.nar_hash);
        assert_eq!(first.bytes, second.bytes);
        assert_eq!(first.file_name, "flake.tar.gz");
        assert!(first.nar_hash.starts_with("sha256-"));
    }
}
