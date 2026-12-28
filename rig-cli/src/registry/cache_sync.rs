//! Binary-cache sizes and upload.
//!
//! What a published image costs to pull and what the repo has to hold: walk the
//! closure of the store paths a publish copied, give each pull unit the NARs only
//! it needs, and push that closure to S3 — replacing the metadata a stale remote
//! copy would otherwise keep, skipping everything already there.
//!
//! Layer sources, cards, tags and the publish flow belong to their own modules.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use futures_util::stream::{self, StreamExt};

use crate::core::async_rt::block_on;
use crate::core::error::RigError;
use crate::registry::publish::log;
use crate::registry::pull::cache_object_prefix;
use crate::registry::s3::S3Client;
use rig_nix::cache::{copy_to_cache, default_cache_dir};
use rig_nix::narinfo::{parse_narinfo, store_path_hash, NarinfoEntry};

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
fn walk_local_closures(cache_dir: &Path, store_paths: &[String]) -> Vec<NarinfoEntry> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for store_path in store_paths {
        visit_local(cache_dir, &store_path_hash(store_path), &mut seen, &mut out);
    }
    out
}

/// Unique narinfo closure from a local `file://` cache.
fn walk_local_closure(cache_dir: &Path, store_path: &str) -> Vec<NarinfoEntry> {
    walk_local_closures(cache_dir, &[store_path.to_string()])
}

fn closure_file_size(entries: &[NarinfoEntry]) -> u64 {
    entries.iter().map(|entry| entry.file_size).sum()
}

pub(crate) fn local_closure_file_size(cache_dir: &Path, store_path: &str) -> u64 {
    closure_file_size(&walk_local_closure(cache_dir, store_path))
}

/// First unit that needs a NAR keeps its FileSize; later units skip it.
fn assign_incremental(units: Vec<(String, Vec<NarinfoEntry>)>) -> Vec<(String, u64)> {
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
pub(crate) struct CardPullUnit {
    pub name: String,
    pub store_path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CardPullSizes {
    pub size_bytes: u64,
    pub home_size_bytes: u64,
    pub size_by_name: std::collections::BTreeMap<String, u64>,
}

/// Layer roots first, then agent root, then home.
pub(crate) fn agent_publish_pull_units(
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
pub(crate) fn card_pull_sizes(cache_dir: &Path, units: &[CardPullUnit]) -> CardPullSizes {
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

/// Cache files probed or uploaded at once, per image.
const CONCURRENCY: usize = 8;

/// What one `rig publish` run has already ensured is in the remote cache.
///
/// One run publishes the layers and then every agent that composes them, so the
/// same closure is asked for several times. Recording each key with the local
/// size that was ensured skips the probe; a file rewritten in the meantime (a
/// repair) changes size and is uploaded again.
///
/// The same goes for the pages of an unchanged image, kept apart in `pages`.
#[derive(Debug, Default)]
pub(crate) struct SyncedCache {
    keys: Mutex<HashMap<String, u64>>,
    pages: Mutex<HashSet<String>>,
    /// Store paths a published card names, see [`Self::trust`].
    published: Mutex<HashSet<String>>,
    /// Held while copying into the local cache. Images published at once share
    /// most of their closure; copying one after the other compresses each path
    /// once, and `nix copy` works on several paths by itself.
    copying: Mutex<()>,
}

impl SyncedCache {
    fn contains(&self, key: &str, size: u64) -> bool {
        self.lock().get(key) == Some(&size)
    }

    fn remember(&self, key: &str, size: u64) {
        self.lock().insert(key.to_string(), size);
    }

    /// Whether this run has not refreshed the page at `prefix` yet; asking
    /// marks it.
    pub(crate) fn first_refresh(&self, prefix: &str) -> bool {
        self.pages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(prefix.to_string())
    }

    /// A card on the remote names this store path. A card is written after its
    /// closure is uploaded, so nothing of that closure needs to be probed: the
    /// store path is the checksum both sides share.
    pub(crate) fn trust(&self, store_path: &str) {
        self.published
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(store_path.to_string());
    }

    /// Cache files of every trusted closure, as far as the local cache holds it.
    fn trusted_files(&self, local_dir: &Path) -> HashSet<String> {
        let published: Vec<String> = self
            .published
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .cloned()
            .collect();
        if published.is_empty() {
            return HashSet::new();
        }
        closure_cache_files(local_dir, &published)
            .into_iter()
            .map(|(rel, _)| rel)
            .collect()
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
/// stale narinfo is still replaced. Files of a closure a published card names
/// are not probed at all, see [`SyncedCache::trust`].
fn sync_binary_cache_to_s3(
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
    let trusted = synced.trusted_files(local_dir);
    let (known, unknown): (Vec<_>, Vec<_>) = closure_cache_files(local_dir, store_paths)
        .into_iter()
        .partition(|(rel, _)| trusted.contains(rel));
    let sent: Vec<Result<bool, RigError>> = block_on(
        stream::iter(&unknown)
            .map(|(rel, file)| ensure_remote(client, format!("{prefix}/{rel}"), rel, file, synced))
            .buffered(CONCURRENCY)
            .collect(),
    );
    let sent = sent.into_iter().collect::<Result<Vec<_>, _>>()?;
    let uploaded = sent.iter().filter(|sent| **sent).count() as u64;
    let skipped = (known.len() + sent.len()) as u64 - uploaded;
    log(&format!(
        "cache sync: uploaded {uploaded}, skipped {skipped}"
    ));
    Ok((uploaded, skipped))
}

/// Upload one cache file unless the remote has it. True when it was uploaded.
async fn ensure_remote(
    client: &S3Client,
    key: String,
    rel: &str,
    file: &Path,
    synced: &SyncedCache,
) -> Result<bool, RigError> {
    let size = std::fs::metadata(file)
        .map_err(|e| RigError::new(format!("cannot stat {}: {e}", file.display())))?
        .len();
    if synced.contains(&key, size) {
        return Ok(false);
    }
    let present = if cache_metadata_file(rel) {
        client.head_size(&key).await? == Some(size)
    } else {
        client.head(&key).await?
    };
    if !present {
        let bytes = std::fs::read(file)
            .map_err(|e| RigError::new(format!("cannot read {}: {e}", file.display())))?;
        log(&format!("cache {rel}: uploading ({} B)", bytes.len()));
        client.put(&key, &bytes, cache_content_type(rel)).await?;
    }
    synced.remember(&key, size);
    Ok(!present)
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

pub(crate) fn push_paths_to_cache(
    client: &S3Client,
    repo: &str,
    store_paths: &[String],
    synced: &SyncedCache,
) -> Result<u64, RigError> {
    let cache_dir = default_cache_dir();
    {
        let _copying = synced
            .copying
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        copy_to_cache(&cache_dir, store_paths)?;
    }
    let (uploaded, _skipped) =
        sync_binary_cache_to_s3(client, repo, &cache_dir, store_paths, synced)?;
    Ok(uploaded)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::registry::test_support::{StubS3, TempTree};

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

    /// A store path a remote card names needs no request: only what the new
    /// closure adds is probed and uploaded.
    #[test]
    fn a_published_closure_is_not_probed_again() {
        let s3 = StubS3::start();
        let cache = TempTree::new("sync-trust");
        let old = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let new = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let shared = "cccccccccccccccccccccccccccccccc";
        for (hash, references) in [(old, shared), (new, shared), (shared, "")] {
            cache.write(
                &format!("{hash}.narinfo"),
                &format!("URL: nar/{hash}.nar.zst\nReferences: {references}\n"),
            );
            cache.write(&format!("nar/{hash}.nar.zst"), hash);
        }
        cache.write("nix-cache-info", "StoreDir: /nix/store\n");
        let sync = |synced: &SyncedCache| {
            sync_binary_cache_to_s3(
                &s3.client,
                "https://repo.test",
                cache.path(),
                &[format!("/nix/store/{new}-root")],
                synced,
            )
            .unwrap()
        };

        // The stub is empty, so a probe of a shared file would upload it.
        let synced = SyncedCache::default();
        synced.trust(&format!("/nix/store/{old}-root"));
        assert_eq!(sync(&synced), (2, 3));
        let mut keys: Vec<String> = s3.objects().keys().cloned().collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                format!("/repo/cache/{new}.narinfo"),
                format!("/repo/cache/nar/{new}.nar.zst"),
            ]
        );
        // Without a card everything is probed, the cache info too.
        assert_eq!(sync(&SyncedCache::default()), (3, 2));
    }

    /// The sync against a stub S3: one object map, answered by HEAD, written by
    /// PUT. Proves what actually leaves the machine, which the file-list unit
    /// tests cannot.
    #[test]
    fn sync_uploads_the_closure_once_and_replaces_only_what_differs() {
        let s3 = StubS3::start();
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

        let store_paths = vec![format!("/nix/store/{root}-root")];
        let sync = |synced: &SyncedCache| {
            sync_binary_cache_to_s3(
                &s3.client,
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
        let keys: Vec<String> = s3.objects().keys().cloned().collect();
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
        s3.objects()
            .retain(|key, _| !key.ends_with("nar/dep.nar.xz"));
        assert_eq!(sync(&SyncedCache::default()), (1, 4));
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
}
