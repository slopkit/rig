//! Binary-cache sizes and upload.
//!
//! What a published image will cost to pull and what the repo has to hold: walk
//! a local `file://` cache for a store path's closure, assign each pull unit the
//! NARs only it needs, and push the cache to S3 — rewriting the metadata files,
//! skipping a NAR that is already there.
//!
//! Layer sources, cards, tags and the publish flow live elsewhere.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::core::async_rt::block_on;
use crate::core::error::RigError;
use crate::registry::pull::cache_object_prefix;
use crate::registry::s3::S3Client;
use rig_nix::cache::{copy_to_cache, default_cache_dir};
use rig_nix::narinfo::{parse_narinfo, store_path_hash, NarinfoEntry};

use super::log;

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
pub(super) fn cache_file_overwrites(rel: &str) -> bool {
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

pub(super) fn push_paths_to_cache(
    client: &S3Client,
    repo: &str,
    store_paths: &[String],
) -> Result<u64, RigError> {
    let cache_dir = default_cache_dir();
    copy_to_cache(&cache_dir, store_paths)?;
    let (uploaded, _skipped) = sync_binary_cache_to_s3(client, repo, &cache_dir)?;
    Ok(uploaded)
}
