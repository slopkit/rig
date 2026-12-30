//! `rig pull`: the registry pull path.
//!
//! Ports `rig/src/lib/pull-image.ts`, `realize-image.ts`, and the registry
//! configuration bits of `registry.ts` (`findKitConfig`, `loadKitConfig`,
//! `loadUserRepositories`, `parseLayerRef`, `pullLayer`). This module is the
//! only place the CLI resolves a named repository and fetches a `card.json`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::core::card::{ArtifactCard, CardFlake};
use crate::core::env::env_first;
use crate::core::error::RigError;
use crate::core::image_ref::{
    assert_safe_segment, format_image_ref, is_image_repo_ref, parse_image_ref, ImageKind, ImageRef,
};
use rig_nix::system::NixSystem;

use crate::core::nix_system::apply_host_closure;
use crate::core::paths::Paths;
use crate::core::time::now_rfc3339_secs;
use crate::registry::catalog::fetch_public_text;
use crate::registry::local_images::realized_store_path;
use crate::registry::s3::{public_object_url, split_s3_repo};
use rig_nix::bin::resolve_nix;
use rig_nix::cache::copy_from_cache;
use rig_nix::command;
use rig_nix::prefetch;
use rig_nix::process::failure_detail;

/// Default repository for bare `name@tag` image pulls.
pub const DEFAULT_IMAGE_REPOSITORY: &str = "https://repo.slopkit.dev";

const FLAKE_REF_FILE: &str = "flake-ref.json";

/// One named registry declaration in `rig.toml`.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct RegistryLayers {
    #[serde(rename = "baseUrl", default)]
    pub base_url: String,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct RegistryDecl {
    #[serde(default)]
    pub layers: Option<RegistryLayers>,
}

/// Project registry config plus the user-global repository fallbacks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KitConfig {
    pub registries: BTreeMap<String, RegistryDecl>,
    pub repositories: Vec<String>,
}

/// A parsed `registry/name@tag` layer reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerRef {
    pub registry: String,
    pub name: String,
    pub tag: String,
}

/// Cached / published registry record — a flake URL plus its lock.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct FlakeLockInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nar_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rev: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dirty_rev: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlakeRefRecord {
    pub kind: String,
    pub url: String,
    pub locked: FlakeLockInfo,
    pub registry: String,
    pub name: String,
    pub tag: String,
    pub resolved_at: String,
}

/// A pull of a published image.
#[derive(Debug, Clone)]
pub struct PullResult {
    pub image: String,
    pub card: ArtifactCard,
    pub store_path: Option<String>,
    pub materialize_store_path: Option<String>,
    pub cache_url: String,
    pub flake_path: Option<String>,
}

/// Realized dest-store paths after [`realize_pulled_image`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RealizedImage {
    pub root: PathBuf,
    pub materialize: PathBuf,
}

/// Case-insensitive scheme prefix test (mirrors `/^scheme/i` in TS).
fn has_prefix_ci(raw: &str, prefix: &str) -> bool {
    raw.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

/// True when `rig pull` should treat `reference` as a published image.
pub fn is_image_pull_ref(reference: &str, cfg: &KitConfig) -> bool {
    if reference.starts_with('-') {
        return false;
    }
    has_prefix_ci(reference, "s3://")
        || has_prefix_ci(reference, "http://")
        || has_prefix_ci(reference, "https://")
        || reference.contains("/agents/")
        || reference.contains("/layers/")
        || is_image_repo_ref(reference)
        || (!cfg.repositories.is_empty() && !reference.contains('/'))
}

/// Candidate image refs for a raw `rig pull` argument.
pub fn resolve_image_name(
    raw: &str,
    cfg: &KitConfig,
    kind: Option<ImageKind>,
) -> Result<Vec<ImageRef>, RigError> {
    let default_kind = kind.unwrap_or(ImageKind::Agent);
    if let Ok(parsed) = parse_image_ref(raw, None, default_kind) {
        if kind.is_some() || raw.contains("/agents/") || raw.contains("/layers/") {
            return Ok(vec![parsed]);
        }
        if is_image_repo_ref(raw) {
            let agent = parse_image_ref(raw, None, ImageKind::Agent)?;
            let layer = parse_image_ref(raw, None, ImageKind::Layer)?;
            return Ok(vec![agent, layer]);
        }
        return Ok(vec![parsed]);
    }

    // Bare `name[:tag][#sha256:…]` — walk the configured repositories, then
    // the kinds. Parse against a placeholder repo so the name, tag and digest
    // rules stay in `parse_image_ref`.
    let bare = parse_image_ref(raw, Some("https://repositories.invalid"), default_kind)?;
    let (name, tag, digest) = (bare.name, bare.tag, bare.digest);
    let kinds: Vec<ImageKind> = match kind {
        Some(kind) => vec![kind],
        None => vec![ImageKind::Agent, ImageKind::Layer],
    };
    let mut candidates = Vec::new();
    for repo in &cfg.repositories {
        for k in &kinds {
            candidates.push(ImageRef {
                repo: repo.clone(),
                kind: *k,
                name: name.clone(),
                tag: tag.clone(),
                digest: digest.clone(),
            });
        }
    }
    if candidates.is_empty() {
        return Err(RigError::new(format!(
            "image '{raw}' has no repository URL and $XDG_CONFIG_HOME/rig/config.toml repositories is empty"
        )));
    }
    Ok(candidates)
}

/// Object key prefix for an image:
/// `[bucketPrefix/]agents|layers/<name>/tags/<tag>` (or `/digests/sha256-<hex>`).
pub fn object_prefix(image_ref: &ImageRef) -> String {
    let split = split_s3_repo(&image_ref.repo);
    let base = if split.bucket_prefix.is_empty() {
        String::new()
    } else {
        format!("{}/", split.bucket_prefix)
    };
    format!("{base}{}", crate::core::image_ref::image_path(image_ref))
}

/// Object key prefix of a repository's binary cache (`[bucketPrefix/]cache`).
pub fn cache_object_prefix(repo: &str) -> String {
    let split = split_s3_repo(repo);
    if split.bucket_prefix.is_empty() {
        "cache".to_string()
    } else {
        format!("{}/cache", split.bucket_prefix)
    }
}

/// Public binary-cache URL for a repository (`<repo>/cache`).
pub fn cache_url(repo: &str) -> String {
    public_object_url(repo, &cache_object_prefix(repo))
}

/// Anonymous HTTPS GET, shared with the catalog reader. `None` on 404; an error
/// on any other non-2xx. Takes a shared client so a candidate loop reuses one
/// TLS pool. `fetch_card` is its only remaining caller here.
async fn fetch_card(
    client: &reqwest::Client,
    image_ref: &ImageRef,
) -> Result<Option<ArtifactCard>, RigError> {
    let key = format!("{}/card.json", object_prefix(image_ref));
    let url = public_object_url(&image_ref.repo, &key);
    let Some(text) = fetch_public_text(client, &url).await? else {
        return Ok(None);
    };
    let invalid = |e: String| RigError::new(format!("invalid card.json at {url}: {e}"));
    let card: ArtifactCard = serde_json::from_str(&text).map_err(|e| invalid(e.to_string()))?;
    card.check().map_err(|e| invalid(e.message))?;
    Ok(Some(card))
}

/// Fetch and select a published image for the host system.
pub fn pull_image(raw: &str, cfg: &KitConfig, system: NixSystem) -> Result<PullResult, RigError> {
    pull_image_with_kind(raw, cfg, system, None)
}

/// Fetch a published image forcing the layer kind (`rig layer add`).
pub fn pull_layer_image(
    raw: &str,
    cfg: &KitConfig,
    system: NixSystem,
) -> Result<PullResult, RigError> {
    pull_image_with_kind(raw, cfg, system, Some(ImageKind::Layer))
}

fn pull_image_with_kind(
    raw: &str,
    cfg: &KitConfig,
    system: NixSystem,
    kind: Option<ImageKind>,
) -> Result<PullResult, RigError> {
    let candidates = resolve_image_name(raw, cfg, kind)?;
    // One client (TLS pool) and one runtime for the whole candidate walk.
    let client = crate::core::http::redirecting_client(std::time::Duration::from_secs(30))?;
    let mut chosen: Option<(ImageRef, ArtifactCard)> = None;
    let mut errors: Vec<String> = Vec::new();
    crate::core::async_rt::block_on(async {
        for candidate in &candidates {
            match fetch_card(&client, candidate).await {
                Ok(Some(card)) => {
                    chosen = Some((candidate.clone(), card));
                    break;
                }
                Ok(None) => {}
                Err(e) => errors.push(format!("{}: {}", format_image_ref(candidate), e.message)),
            }
        }
    });
    let Some((image_ref, card)) = chosen else {
        let suffix = errors
            .first()
            .map(|first| format!(": {first}"))
            .unwrap_or_default();
        return Err(RigError::new(format!(
            "could not pull '{raw}' from {} candidate(s){suffix}",
            candidates.len()
        )));
    };

    let selected = apply_host_closure(card, system)?;
    if let Some(pinned) = &image_ref.digest {
        verify_pinned_digest(&selected, pinned, system)?;
    }
    if selected.store_path.is_none() && selected.kind != ImageKind::Layer {
        return Err(RigError::new(format!(
            "card for {} has no storePath — republish the image",
            format_image_ref(&image_ref)
        )));
    }
    let substituter = selected
        .cache_url
        .clone()
        .filter(|cache| !cache.is_empty())
        .unwrap_or_else(|| cache_url(&image_ref.repo));
    let flake_path = match (&selected.kind, &selected.flake) {
        (ImageKind::Layer, Some(flake)) => Some(prefetch_layer_flake(flake)?),
        _ => None,
    };

    Ok(PullResult {
        image: format_image_ref(&image_ref),
        store_path: selected.store_path.clone(),
        materialize_store_path: selected.materialize_store_path.clone(),
        cache_url: substituter,
        flake_path,
        card: selected,
    })
}

/// A digest-pinned ref must name this host's image, not another system's.
pub fn verify_pinned_digest(
    card: &ArtifactCard,
    pinned: &str,
    system: NixSystem,
) -> Result<(), RigError> {
    if card.digest.as_deref() == Some(pinned) {
        return Ok(());
    }
    let other = card.systems.as_ref().and_then(|systems| {
        systems
            .iter()
            .find(|(_, closure)| closure.digest.as_deref() == Some(pinned))
            .map(|(name, _)| name.clone())
    });
    Err(RigError::new(match other {
        Some(other) => format!(
            "{pinned} is the {other} image of {}; this host is {} — pin {} instead",
            card.name,
            system.as_str(),
            card.digest.as_deref().unwrap_or("its digest")
        ),
        None => format!(
            "{} does not have image {pinned} (its {} image is {})",
            card.name,
            system.as_str(),
            card.digest.as_deref().unwrap_or("not digested")
        ),
    }))
}

/// How a run gets its image: `missing` uses the local inventory and pulls
/// only what is absent, `always` asks the registry first, `never` stays
/// offline. No policy at all means `missing` for a digest pin and, for a
/// moving tag, the registry first with the inventory as the offline fallback
/// ([`PullPlan::for_ref`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PullPolicy {
    Missing,
    Always,
    Never,
}

impl PullPolicy {
    pub fn parse(raw: &str) -> Result<Self, RigError> {
        match raw {
            "missing" => Ok(Self::Missing),
            "always" => Ok(Self::Always),
            "never" => Ok(Self::Never),
            other => Err(RigError::new(format!(
                "--pull takes missing, always or never, not '{other}'"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Always => "always",
            Self::Never => "never",
        }
    }
}

/// What a resolver does for one ref.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullPlan {
    /// The inventory, else the registry.
    LocalFirst,
    /// The registry, else (offline) the inventory.
    RemoteFirst,
    /// The registry only.
    RemoteOnly,
    /// The inventory only.
    LocalOnly,
}

impl PullPlan {
    pub fn for_ref(policy: Option<PullPolicy>, pinned: bool) -> Self {
        match policy {
            Some(PullPolicy::Missing) => Self::LocalFirst,
            Some(PullPolicy::Always) => Self::RemoteOnly,
            Some(PullPolicy::Never) => Self::LocalOnly,
            None if pinned => Self::LocalFirst,
            None => Self::RemoteFirst,
        }
    }
}

/// A pull result from the local inventory, no network: the recorded card with
/// this host's closure applied. An older rig may have recorded a card it did
/// not check.
pub fn local_pull_result(
    image: &str,
    card: ArtifactCard,
    system: NixSystem,
) -> Result<PullResult, RigError> {
    card.check()?;
    let selected = apply_host_closure(card, system)?;
    let cache_url = selected.cache_url.clone().unwrap_or_default();
    Ok(PullResult {
        image: image.to_string(),
        store_path: selected.store_path.clone(),
        materialize_store_path: selected.materialize_store_path.clone(),
        cache_url,
        flake_path: None,
        card: selected,
    })
}

/// The realized paths when every store path is already in `dest_store`.
pub fn realized_if_present(pulled: &PullResult, dest_store: &Path) -> Option<RealizedImage> {
    let root_path = pulled.store_path.as_ref()?;
    let root = realized_store_path(dest_store, root_path);
    if !root.exists() {
        return None;
    }
    let materialize = match &pulled.materialize_store_path {
        Some(home) => {
            let path = realized_store_path(dest_store, home);
            if !path.exists() {
                return None;
            }
            path
        }
        None => outputs_from_unpacked_image(&root),
    };
    Some(RealizedImage { root, materialize })
}

/// Validate a published layer flake archive URL.
pub fn validate_card_flake_url(raw: &str) -> Result<(), RigError> {
    fn invalid(raw: &str) -> RigError {
        RigError::new(format!("invalid layer flake archive URL '{raw}'"))
    }
    let url = url::Url::parse(raw).map_err(|_| invalid(raw))?;
    if url.scheme() != "https" || url.host_str().is_none() {
        return Err(invalid(raw));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(invalid(raw));
    }
    if !layer_flake_path().is_match(url.path()) {
        return Err(invalid(raw));
    }
    Ok(())
}

fn layer_flake_path() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(
            r"^/(?:[^/]+/)?layers/[A-Za-z0-9._-]+/(?:tags/[A-Za-z0-9._-]+|digests/sha256-[0-9a-f]{64})/flake\.tar\.gz$",
        )
        .unwrap()
    })
}

/// `nix flake prefetch` a layer archive, checking the card's `narHash`.
pub fn prefetch_layer_flake(flake: &CardFlake) -> Result<String, RigError> {
    validate_card_flake_url(&flake.url)?;
    let nix = resolve_nix()?;
    let argv = prefetch::argv(&nix, &flake.url);
    let stdout = run_nix(
        &argv,
        &format!("could not prefetch layer flake {}", flake.url),
    )?;
    let parsed = prefetch::parse(&stdout).map_err(|e| {
        RigError::new(format!(
            "could not prefetch layer flake {}: invalid JSON: {e}",
            flake.url
        ))
    })?;
    let Some(store_path) = parsed.store_path.as_deref() else {
        return Err(RigError::new(format!(
            "could not prefetch layer flake {}: no store path",
            flake.url
        )));
    };
    let actual = parsed.lock_hash().unwrap_or_default();
    if actual != flake.nar_hash.as_str() {
        return Err(RigError::new(format!(
            "layer flake {} does not match the card lock ({} != {})",
            flake.url, actual, flake.nar_hash
        )));
    }
    Ok(store_path.to_string())
}

/// Realize a pulled image's store paths into `dest_store`, skipping present paths.
pub fn realize_pulled_image(
    pulled: &PullResult,
    dest_store: &Path,
) -> Result<RealizedImage, RigError> {
    let paths: Vec<String> = if let Some(root) = &pulled.store_path {
        let mut paths = vec![root.clone()];
        if let Some(home) = &pulled.materialize_store_path {
            paths.push(home.clone());
        }
        paths
    } else {
        pulled
            .card
            .layers
            .iter()
            .filter_map(|layer| layer.store_path.clone())
            .filter(|path| !path.is_empty())
            .collect()
    };
    if !paths.is_empty() {
        // `nix copy` reuses every path of the closure the store has; each must
        // be what this cache names for it, or another party chose its content.
        // A trusted registry's pull evicts what an untrusted install planted.
        let target = crate::registry::store_trust::StoreTarget::chroot(dest_store);
        let trusted = crate::registry::store_trust::is_trusted_pull(&pulled.image);
        // Any present path of the closure, not only the roots, is reused. An
        // empty store reuses nothing, so it needs no closure query.
        let closure = if target.holds_any()? {
            rig_nix::cache::closure_nar_hashes(&pulled.cache_url, &paths)
                .map_err(|e| RigError::new(e.message))?
        } else {
            Vec::new()
        };
        let infos = || {
            closure
                .iter()
                .map(|(path, hash)| (path.as_str(), hash.as_str()))
        };
        let evict = target.plan(infos(), trusted)?;
        if !evict.is_empty() {
            let deleted = target.evict(dest_store, &evict)?;
            eprintln!(
                "rig: {} pulled from a trusted registry: evicted {} store path(s) an untrusted install put there with other content: {}",
                pulled.image,
                deleted.len(),
                deleted.join(" ")
            );
            // Nothing else may stand in for the image now.
            target.plan(infos(), false)?;
        }
        let recorded: Vec<&str> = if closure.is_empty() {
            paths.iter().map(String::as_str).collect()
        } else {
            closure.iter().map(|(path, _)| path.as_str()).collect()
        };
        // Trusted or not: until the copy is done and recorded, nobody vouches
        // for a path this pull is the one to install.
        target.claim_untrusted(recorded.iter().copied(), &pulled.image)?;
        copy_from_cache(&pulled.cache_url, dest_store, &paths)?;
        let source = if trusted {
            crate::registry::store_trust::PathSource::Trusted
        } else {
            crate::registry::store_trust::PathSource::Untrusted
        };
        target.record(recorded, source, &pulled.image)?;
    }

    let Some(root_path) = &pulled.store_path else {
        return Ok(RealizedImage {
            root: dest_store.to_path_buf(),
            materialize: dest_store.to_path_buf(),
        });
    };
    let root = realized_store_path(dest_store, root_path);
    let materialize = match &pulled.materialize_store_path {
        Some(home) => realized_store_path(dest_store, home),
        None => outputs_from_unpacked_image(&root),
    };
    Ok(RealizedImage { root, materialize })
}

/// Port of `outputsFromUnpackedImage`: a root with `bin/` or `home/agent` is a
/// home, not a materialize root.
fn outputs_from_unpacked_image(unpacked: &Path) -> PathBuf {
    let home = unpacked.join("home").join("agent");
    if unpacked.join("bin").exists() || home.exists() {
        let _ = std::fs::create_dir_all(&home);
        home
    } else {
        unpacked.to_path_buf()
    }
}

// ---------------------------------------------------------------------------
// Registry config (`registry.ts`)
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
struct ProjectToml {
    #[serde(default)]
    registries: BTreeMap<String, RegistryDecl>,
}

fn parse_kit_toml(text: &str) -> Result<KitConfig, RigError> {
    let parsed: ProjectToml =
        toml::from_str(text).map_err(|e| RigError::new(format!("invalid rig.toml: {e}")))?;
    Ok(KitConfig {
        registries: parsed.registries,
        repositories: Vec::new(),
    })
}

/// Walk up from `cwd` for `rig.toml`/`kit.toml`, honoring `RIG_CONFIG`.
pub fn find_kit_config(cwd: &Path) -> Option<PathBuf> {
    if let Some(path) = env_first(&["RIG_CONFIG", "KIT_CONFIG"]) {
        let candidate = PathBuf::from(path);
        if candidate.exists() {
            return Some(candidate);
        }
    }
    let mut dir = cwd.to_path_buf();
    for _ in 0..12 {
        for name in ["rig.toml", "kit.toml"] {
            let candidate = dir.join(name);
            if candidate.exists() {
                return Some(candidate);
            }
        }
        match dir.parent() {
            Some(parent) if parent != dir => dir = parent.to_path_buf(),
            _ => break,
        }
    }
    None
}

fn is_windows_abs(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes.get(2), Some(b'/') | Some(b'\\'))
}

/// Load a project `rig.toml` plus the user-global repositories.
pub fn load_kit_config(path: &Path) -> Result<KitConfig, RigError> {
    let mut cfg = if path.exists() {
        let text = std::fs::read_to_string(path)
            .map_err(|e| RigError::new(format!("cannot read {}: {e}", path.display())))?;
        parse_kit_toml(&text)?
    } else {
        KitConfig::default()
    };
    if let Some(base_dir) = path.parent() {
        for reg in cfg.registries.values_mut() {
            let Some(layers) = &mut reg.layers else {
                continue;
            };
            let url = layers.base_url.clone();
            if url.is_empty() || crate::core::url::has_http_scheme(&url) {
                continue;
            }
            if url.starts_with('/') || is_windows_abs(&url) {
                continue;
            }
            layers.base_url = base_dir.join(url).to_string_lossy().into_owned();
        }
    }
    cfg.repositories = load_user_repositories();
    Ok(cfg)
}

/// Top-level `repositories = [ … ]` from a TOML document.
pub fn parse_repository_list(text: &str) -> Vec<String> {
    let Ok(value) = toml::from_str::<toml::Value>(text) else {
        return Vec::new();
    };
    let Some(items) = value.get("repositories").and_then(toml::Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        if let Some(item) = item.as_str() {
            let trimmed = item.trim_end_matches('/');
            if !trimmed.is_empty() {
                out.push(trimmed.to_string());
            }
        }
    }
    out
}

/// Ordered `repositories` from the user-global config, defaulting to the
/// public repository when absent or empty.
pub fn load_user_repositories() -> Vec<String> {
    let text = std::fs::read_to_string(crate::core::paths::Paths::from_env().user_config_path())
        .unwrap_or_default();
    let list = parse_repository_list(&text);
    if list.is_empty() {
        vec![DEFAULT_IMAGE_REPOSITORY.to_string()]
    } else {
        list
    }
}

/// Parse `registry/name@tag` (tag defaults to `latest`).
pub fn parse_layer_ref(reference: &str) -> Result<LayerRef, RigError> {
    if reference.contains('@') {
        return Err(RigError::new(format!(
            "invalid layer '{reference}' — tags use ':' (registry/name:tag)"
        )));
    }
    let (body, tag) = match reference.rfind(':') {
        Some(colon) if colon > 0 => {
            let tag = &reference[colon + 1..];
            (
                &reference[..colon],
                if tag.is_empty() { "latest" } else { tag },
            )
        }
        _ => (reference, "latest"),
    };
    let (registry, name) = match body.find('/') {
        Some(slash) => (&body[..slash], &body[slash + 1..]),
        None => ("local", body),
    };
    assert_safe_segment("registry", registry)?;
    assert_safe_segment("layer name", name)?;
    assert_safe_segment("tag", tag)?;
    Ok(LayerRef {
        registry: registry.to_string(),
        name: name.to_string(),
        tag: tag.to_string(),
    })
}

/// Resolve a layer ref to a flake-ref cache directory (`flake-ref.json`).
pub fn pull_layer(reference: &str, cfg: &KitConfig, cache_dir: &Path) -> Result<PathBuf, RigError> {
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
                "registry '{}' has no layers.baseUrl (nix/oci pull not implemented in this slice)",
                parsed.registry
            ))
        })?;

    let dest = cache_dir
        .join(&parsed.registry)
        .join(&parsed.name)
        .join(&parsed.tag);
    if dest.exists() {
        std::fs::remove_dir_all(&dest)
            .map_err(|e| RigError::new(format!("cannot clear {}: {e}", dest.display())))?;
    }

    let flake_url = if crate::core::url::has_http_scheme(&base_url) {
        pull_http_flake_ref(&base_url, &parsed.name, &parsed.tag)?
    } else {
        resolve_local_flake_url(Path::new(&base_url), &parsed.name, &parsed.tag)?
    };
    let locked = flake_metadata(&flake_url)?;
    write_flake_ref(
        &dest,
        &FlakeRefRecord {
            kind: "flake".to_string(),
            url: flake_url,
            locked,
            registry: parsed.registry,
            name: parsed.name,
            tag: parsed.tag,
            resolved_at: now_rfc3339_secs(),
        },
    )?;
    Ok(dest)
}

pub fn write_flake_ref(dir: &Path, record: &FlakeRefRecord) -> Result<(), RigError> {
    let json = serde_json::to_string_pretty(record)
        .map_err(|e| RigError::new(format!("cannot encode flake-ref.json: {e}")))?;
    let path = dir.join(FLAKE_REF_FILE);
    crate::core::atomic::write(&path, format!("{json}\n"))
        .map_err(|e| RigError::new(format!("cannot write {}: {e}", dir.display())))
}

fn read_flake_ref_url(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let record: FlakeRefRecord = serde_json::from_str(&text).ok()?;
    (!record.url.is_empty()).then_some(record.url)
}

fn resolve_local_flake_url(base_url: &Path, name: &str, tag: &str) -> Result<String, RigError> {
    let tagged = base_url.join(name).join(tag);
    if let Some(url) = read_flake_ref_url(&tagged.join(FLAKE_REF_FILE)) {
        return Ok(url);
    }
    if tagged.join("flake.nix").exists() {
        return Ok(format!("path:{}", absolute(&tagged).display()));
    }
    let live = base_url.join(name);
    if live.join("flake.nix").exists() {
        return Ok(format!("path:{}", absolute(&live).display()));
    }
    if let Some(url) = read_flake_ref_url(&live.join(FLAKE_REF_FILE)) {
        return Ok(url);
    }
    Err(RigError::new(format!(
        "layer '{name}' not found as a flake under {} (need flake.nix or {FLAKE_REF_FILE})",
        base_url.display()
    )))
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn pull_http_flake_ref(base_url: &str, name: &str, tag: &str) -> Result<String, RigError> {
    assert_safe_segment("layer name", name)?;
    assert_safe_segment("tag", tag)?;
    let root = base_url.trim_end_matches('/');
    let url = format!("{root}/{name}/{tag}/{FLAKE_REF_FILE}");
    let client = crate::core::http::redirecting_client(std::time::Duration::from_secs(30))?;
    let text =
        crate::core::async_rt::block_on(fetch_public_text(&client, &url))?.ok_or_else(|| {
            RigError::new(format!(
            "failed to fetch {url}: 404 (registries serve {FLAKE_REF_FILE}, not file manifests)"
        ))
        })?;
    let record: FlakeRefRecord = serde_json::from_str(&text)
        .map_err(|_| RigError::new(format!("invalid {FLAKE_REF_FILE} at {url}")))?;
    if record.kind != "flake" || record.url.is_empty() {
        return Err(RigError::new(format!("invalid {FLAKE_REF_FILE} at {url}")));
    }
    Ok(record.url)
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct NixFlakeMeta {
    url: Option<String>,
    path: Option<String>,
    last_modified: Option<i64>,
    locked: Option<FlakeLockInfo>,
    locks: Option<NixLocks>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct NixLocks {
    nodes: Option<NixNodes>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct NixNodes {
    root: Option<NixRoot>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct NixRoot {
    locked: Option<FlakeLockInfo>,
}

/// The exact `nix flake metadata --json <url>` argv.
pub fn flake_metadata_argv(nix: &Path, url: &str) -> Vec<String> {
    let mut argv = command::prefix(nix);
    argv.push("flake".to_string());
    argv.push("metadata".to_string());
    argv.push("--json".to_string());
    argv.push(url.to_string());
    argv
}

/// Run `nix flake metadata --json` and extract lock fields.
pub fn flake_metadata(url: &str) -> Result<FlakeLockInfo, RigError> {
    let nix = resolve_nix()?;
    let argv = flake_metadata_argv(&nix, url);
    let stdout = run_nix(&argv, &format!("nix flake metadata failed for {url}"))?;
    let meta: NixFlakeMeta = serde_json::from_slice(&stdout)
        .map_err(|e| RigError::new(format!("invalid nix flake metadata for {url}: {e}")))?;
    let locked = meta
        .locked
        .or_else(|| {
            meta.locks
                .and_then(|locks| locks.nodes)
                .and_then(|nodes| nodes.root)
                .and_then(|root| root.locked)
        })
        .unwrap_or_default();
    Ok(FlakeLockInfo {
        last_modified: locked.last_modified.or(meta.last_modified),
        nar_hash: locked.nar_hash,
        rev: locked.rev,
        dirty_rev: locked.dirty_rev,
        path: locked.path.or(meta.path),
        url: locked.url.or(meta.url).or_else(|| Some(url.to_string())),
    })
}

fn run_nix(argv: &[String], label: &str) -> Result<Vec<u8>, RigError> {
    let output = command::run(argv, &command::cache_dir(), None)?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    Err(RigError::new(format!(
        "{label}: {}",
        failure_detail(&output)
    )))
}

/// `$RIG_CACHE_DIR`/`$KIT_CACHE_DIR`, else `$XDG_CACHE_HOME/rig/layers`.
pub fn layer_cache_dir() -> PathBuf {
    if let Some(dir) = env_first(&["RIG_CACHE_DIR", "KIT_CACHE_DIR"]) {
        return PathBuf::from(dir);
    }
    Paths::from_env().cache_dir().join("layers")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pull_plan_follows_the_policy_and_the_pin() {
        assert_eq!(PullPlan::for_ref(None, true), PullPlan::LocalFirst);
        assert_eq!(PullPlan::for_ref(None, false), PullPlan::RemoteFirst);
        assert_eq!(
            PullPlan::for_ref(Some(PullPolicy::Missing), false),
            PullPlan::LocalFirst
        );
        assert_eq!(
            PullPlan::for_ref(Some(PullPolicy::Always), true),
            PullPlan::RemoteOnly
        );
        assert_eq!(
            PullPlan::for_ref(Some(PullPolicy::Never), false),
            PullPlan::LocalOnly
        );
        for raw in ["missing", "always", "never"] {
            assert_eq!(PullPolicy::parse(raw).unwrap().as_str(), raw);
        }
        assert!(PullPolicy::parse("sometimes").is_err());
    }

    #[test]
    fn a_pin_must_name_this_hosts_image() {
        use crate::core::card::CardSystemClosure;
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
        let card = ArtifactCard {
            name: "deepwriter".into(),
            digest: Some(host.clone()),
            systems: Some(systems),
            ..Default::default()
        };
        let system = rig_nix::system::parse_nix_system("x86_64-linux").unwrap();
        assert!(verify_pinned_digest(&card, &host, system).is_ok());
        let err = verify_pinned_digest(&card, &arm, system).unwrap_err();
        assert!(err.message.contains("aarch64-linux"), "{}", err.message);
        let err = verify_pinned_digest(&card, "sha256:00", system).unwrap_err();
        assert!(
            err.message.contains("does not have image"),
            "{}",
            err.message
        );
    }

    #[test]
    fn flake_metadata_argv_is_the_feature_prefix_then_the_ref() {
        assert_eq!(
            flake_metadata_argv(Path::new("/nix/bin/nix"), "git+https://example/rig"),
            {
                let mut expected = command::prefix(Path::new("/nix/bin/nix"));
                expected.extend(
                    ["flake", "metadata", "--json", "git+https://example/rig"]
                        .into_iter()
                        .map(String::from),
                );
                expected
            }
        );
    }

    fn cfg(repositories: &[&str]) -> KitConfig {
        KitConfig {
            registries: BTreeMap::new(),
            repositories: repositories.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn is_image_pull_ref_table() {
        let none = cfg(&[]);
        assert!(!is_image_pull_ref("-x", &none));
        assert!(is_image_pull_ref("s3://bucket/agents/x", &none));
        assert!(is_image_pull_ref("https://host/agents/x", &none));
        assert!(is_image_pull_ref("http://host/layers/x", &none));
        assert!(is_image_pull_ref("repo.slopkit.dev/x", &none));
        assert!(is_image_pull_ref("host.tld/agents/x", &none));
        assert!(!is_image_pull_ref("local/x", &none));
        assert!(!is_image_pull_ref("deepwriter", &none));

        let some = cfg(&["https://repo.slopkit.dev"]);
        assert!(is_image_pull_ref("deepwriter", &some));
        assert!(is_image_pull_ref("deepwriter:v1", &some));
        assert!(!is_image_pull_ref("a/b", &some));
    }

    #[test]
    fn is_image_pull_ref_does_not_panic_on_multibyte_after_a_short_prefix() {
        // `abcdé` is 6 bytes; the scheme test slices the first 5 bytes, which
        // lands inside the two-byte `é`. The old `raw[..n]` panicked here.
        let none = cfg(&[]);
        assert!(!is_image_pull_ref("abcdé", &none));
        assert!(!has_prefix_ci("abcdé", "s3://"));
        assert!(!has_prefix_ci("abé", "http://"));
        assert!(has_prefix_ci("https://x", "HTTPS://"));
    }

    #[test]
    fn resolve_image_name_returns_a_single_direct_ref() {
        let config = cfg(&["https://a"]);
        let got = resolve_image_name("s3://bucket/agents/x:v1", &config, None).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].repo, "s3://bucket");
        assert_eq!(got[0].kind, ImageKind::Agent);
        assert_eq!(got[0].name, "x");
        assert_eq!(got[0].tag, "v1");
    }

    #[test]
    fn resolve_image_name_expands_a_host_repo_ref_to_both_kinds() {
        let config = cfg(&["https://a"]);
        let got = resolve_image_name("repo.slopkit.dev/x:2", &config, None).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].repo, "https://repo.slopkit.dev");
        assert_eq!(got[0].kind, ImageKind::Agent);
        assert_eq!(got[0].name, "x");
        assert_eq!(got[0].tag, "2");
        assert_eq!(got[1].kind, ImageKind::Layer);
    }

    #[test]
    fn resolve_image_name_walks_repositories_times_kinds() {
        let config = cfg(&["https://a", "https://b"]);
        let got = resolve_image_name("deepwriter:stable", &config, None).unwrap();
        assert_eq!(got.len(), 4);
        assert_eq!(got[0].repo, "https://a");
        assert_eq!(got[0].kind, ImageKind::Agent);
        assert_eq!(got[1].repo, "https://a");
        assert_eq!(got[1].kind, ImageKind::Layer);
        assert_eq!(got[2].repo, "https://b");
        assert_eq!(got[2].kind, ImageKind::Agent);
        assert_eq!(got[3].repo, "https://b");
        assert_eq!(got[3].kind, ImageKind::Layer);
        assert!(got
            .iter()
            .all(|c| c.name == "deepwriter" && c.tag == "stable"));

        let layers =
            resolve_image_name("deepwriter:stable", &config, Some(ImageKind::Layer)).unwrap();
        assert_eq!(layers.len(), 2);
        assert!(layers.iter().all(|c| c.kind == ImageKind::Layer));

        let latest = resolve_image_name("deepwriter", &config, None).unwrap();
        assert_eq!(latest[0].tag, "latest");
    }

    #[test]
    fn resolve_image_name_errors_without_repositories() {
        let empty = cfg(&[]);
        let err = resolve_image_name("deepwriter:stable", &empty, None).unwrap_err();
        assert_eq!(
            err.message,
            "image 'deepwriter:stable' has no repository URL and $XDG_CONFIG_HOME/rig/config.toml repositories is empty"
        );
    }

    #[test]
    fn object_prefix_and_cache_url_match_repo_layout() {
        let image_ref = ImageRef {
            repo: "https://repo.slopkit.dev".to_string(),
            kind: ImageKind::Agent,
            name: "deepwriter".to_string(),
            tag: "latest".to_string(),
            digest: None,
        };
        assert_eq!(object_prefix(&image_ref), "agents/deepwriter/tags/latest");
        assert_eq!(
            cache_url("https://repo.slopkit.dev"),
            "https://repo.slopkit.dev/cache"
        );

        let s3_ref = ImageRef {
            repo: "s3://bucket/prefix".to_string(),
            kind: ImageKind::Layer,
            name: "base".to_string(),
            tag: "1".to_string(),
            digest: None,
        };
        assert_eq!(object_prefix(&s3_ref), "prefix/layers/base/tags/1");
        assert_eq!(
            cache_url("s3://bucket/prefix"),
            "https://bucket.s3.amazonaws.com/prefix/cache"
        );
    }

    #[test]
    fn parse_layer_ref_splits_registry_and_defaults_tag() {
        assert_eq!(
            parse_layer_ref("slopkit/gitlab:1.2.0").unwrap(),
            LayerRef {
                registry: "slopkit".to_string(),
                name: "gitlab".to_string(),
                tag: "1.2.0".to_string(),
            }
        );
        assert_eq!(
            parse_layer_ref("gitlab").unwrap(),
            LayerRef {
                registry: "local".to_string(),
                name: "gitlab".to_string(),
                tag: "latest".to_string(),
            }
        );
        assert_eq!(
            parse_layer_ref("slopkit/gitlab:").unwrap().tag,
            "latest".to_string()
        );
        assert!(parse_layer_ref("slopkit/../x").is_err());
        assert!(parse_layer_ref("slopkit/gitlab@1").is_err());
    }

    #[test]
    fn parse_repository_list_reads_multiline_and_strips_slashes() {
        let text = "repositories = [\n  \"https://a/\", # comment\n  's3://b',\n]\n";
        assert_eq!(
            parse_repository_list(text),
            vec!["https://a".to_string(), "s3://b".to_string()]
        );
        assert!(parse_repository_list("registries = {}\n").is_empty());
        assert!(parse_repository_list("not = [").is_empty());
    }

    #[test]
    fn validate_card_flake_url_accepts_published_layers_only() {
        assert!(validate_card_flake_url(
            "https://repo.slopkit.dev/layers/base/tags/latest/flake.tar.gz"
        )
        .is_ok());
        assert!(validate_card_flake_url(
            "https://repo.slopkit.dev/x/layers/base/tags/latest/flake.tar.gz"
        )
        .is_ok());
        for bad in [
            "http://repo.slopkit.dev/layers/base/tags/latest/flake.tar.gz",
            "https://repo.slopkit.dev/agents/base/tags/latest/flake.tar.gz",
            "https://repo.slopkit.dev/layers/base/tags/latest/flake.tar.gz?x=1",
            "not a url",
        ] {
            assert!(
                validate_card_flake_url(bad).is_err(),
                "expected {bad:?} to be rejected"
            );
        }
    }
}
