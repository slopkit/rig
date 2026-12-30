//! Build a rig image's OCI manifest from a closure.
//!
//! Layers live in a content-addressed blob store (`<cache>/oci/blobs/sha256/`).
//! A store path never changes, so its encoded layer is cached by path
//! (`<cache>/oci/paths/<encoding>/<hash>-<name>.json`) and encoded once per machine:
//! publish, export and push of images that share glibc all reuse one blob.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::core::error::RigError;
use crate::oci::layer::{
    encode_store_path, sha256_digest, store_path_base, EncodedLayer, LAYER_MEDIA_TYPE,
};
use crate::oci::manifest::{
    canonical_json, store_path_layer, Descriptor, ImageManifest, StorePathInfo,
    AGENT_ARTIFACT_TYPE, ANNOTATION_HOME, ANNOTATION_ROOT, ANNOTATION_TITLE, CONFIG_MEDIA_TYPE,
    LAYER_ARTIFACT_TYPE,
};

/// What the build produced. Its bytes are the manifest's config blob, so it
/// holds only build outputs: renaming a tag or editing a description leaves
/// the digest alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageConfig {
    /// `agent` or `layer`.
    pub kind: String,
    pub name: String,
    /// Nix system (`x86_64-linux`).
    pub system: String,
    /// Session root (agents) or the layer's package root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_path: Option<String>,
    /// Materialized home (agents).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub materialize_store_path: Option<String>,
}

impl ImageConfig {
    fn artifact_type(&self) -> &'static str {
        if self.kind == "layer" {
            LAYER_ARTIFACT_TYPE
        } else {
            AGENT_ARTIFACT_TYPE
        }
    }

    /// Refuse a config that names anything but store paths as its roots.
    pub fn check(&self) -> Result<(), RigError> {
        Ok(rig_nix::store_path::check_all(&self.roots())?)
    }

    /// The store paths the image is built from: its closure roots.
    pub fn roots(&self) -> Vec<String> {
        self.store_path
            .iter()
            .chain(self.materialize_store_path.iter())
            .cloned()
            .collect()
    }
}

/// Bump when [`crate::oci::layer`] writes different bytes for the same tree.
const LAYER_ENCODING: &str = "e1";

/// A content-addressed blob directory.
#[derive(Debug, Clone)]
pub struct BlobStore {
    root: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CachedLayer {
    digest: String,
    size: u64,
    diff_id: String,
}

impl BlobStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// `<cache_dir>/oci`.
    pub fn in_cache(cache_dir: &Path) -> Self {
        Self::new(cache_dir.join("oci"))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn blob_path(&self, digest: &str) -> PathBuf {
        let hex = digest.strip_prefix("sha256:").unwrap_or(digest);
        self.root.join("blobs").join("sha256").join(hex)
    }

    pub fn has_blob(&self, digest: &str) -> bool {
        self.blob_path(digest).is_file()
    }

    /// Store bytes under their digest.
    pub fn put(&self, media_type: &str, bytes: &[u8]) -> io::Result<Descriptor> {
        let descriptor = Descriptor::of(media_type, bytes);
        let path = self.blob_path(&descriptor.digest);
        if !path.is_file() {
            crate::core::atomic::write(&path, bytes)?;
        }
        Ok(descriptor)
    }

    pub fn read(&self, digest: &str) -> io::Result<Vec<u8>> {
        fs::read(self.blob_path(digest))
    }

    /// Keyed by the encoding too: a change to the layer encoder must not
    /// reuse blobs the old one wrote.
    fn path_entry(&self, base: &str) -> PathBuf {
        self.root
            .join("paths")
            .join(LAYER_ENCODING)
            .join(format!("{base}.json"))
    }

    /// A cached layer record, when its blob is still present at that size.
    fn cached_layer(&self, entry: &Path) -> Option<EncodedLayer> {
        let text = fs::read_to_string(entry).ok()?;
        let cached = serde_json::from_str::<CachedLayer>(&text).ok()?;
        let blob = self.blob_path(&cached.digest);
        if fs::metadata(blob).map(|m| m.len()).ok() != Some(cached.size) {
            return None;
        }
        Some(EncodedLayer {
            digest: cached.digest,
            size: cached.size,
            diff_id: cached.diff_id,
        })
    }

    /// Record a layer under its cache entry.
    fn write_cached(&self, entry: &Path, encoded: &EncodedLayer) -> io::Result<()> {
        let cached = CachedLayer {
            digest: encoded.digest.clone(),
            size: encoded.size,
            diff_id: encoded.diff_id.clone(),
        };
        crate::core::atomic::write(entry, serde_json::to_vec(&cached).expect("json"))
    }

    /// The layer for one store path, encoding it only when no valid cached
    /// blob exists. `source` is where the path's files are on disk.
    pub fn layer(&self, store_path: &str, source: &Path) -> io::Result<EncodedLayer> {
        let base = store_path_base(store_path)?.to_string();
        let entry = self.path_entry(&base);
        if let Some(cached) = self.cached_layer(&entry) {
            return Ok(cached);
        }
        let encoded = self.put_layer(&base, |out| encode_store_path(source, store_path, out))?;
        self.write_cached(&entry, &encoded)?;
        Ok(encoded)
    }

    /// A layer built from immutable inputs that `key` names completely (store
    /// paths never change), encoded once and then reused.
    pub fn keyed_layer(
        &self,
        label: &str,
        key: &str,
        encode: impl FnOnce(&mut io::BufWriter<fs::File>) -> io::Result<EncodedLayer>,
    ) -> io::Result<EncodedLayer> {
        let entry = self
            .root
            .join("paths")
            .join(LAYER_ENCODING)
            .join("keyed")
            .join(format!(
                "{}.json",
                sha256_digest(key.as_bytes()).trim_start_matches("sha256:")
            ));
        if let Some(cached) = self.cached_layer(&entry) {
            return Ok(cached);
        }
        let encoded = self.put_layer(label, encode)?;
        self.write_cached(&entry, &encoded)?;
        Ok(encoded)
    }

    /// Encode a layer into a staging file named after `label`, then move it
    /// under its digest. The staging name is unique per call: images encoded at
    /// the same time share store paths, and two writers of one file would leave
    /// the second without anything to move.
    pub fn put_layer(
        &self,
        label: &str,
        encode: impl FnOnce(&mut io::BufWriter<fs::File>) -> io::Result<EncodedLayer>,
    ) -> io::Result<EncodedLayer> {
        static SEQUENCE: AtomicUsize = AtomicUsize::new(0);
        let staging = self.root.join("tmp").join(format!(
            "{label}.{}.{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        if let Some(parent) = staging.parent() {
            fs::create_dir_all(parent)?;
        }
        let encoded = {
            let file = fs::File::create(&staging)?;
            let mut writer = io::BufWriter::new(file);
            let encoded = encode(&mut writer)?;
            io::Write::flush(&mut writer)?;
            encoded
        };
        let blob = self.blob_path(&encoded.digest);
        if let Some(parent) = blob.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(&staging, &blob)?;
        Ok(encoded)
    }
}

/// Where a store path's files are: under `real_root` for a chroot store
/// (`$RIG_DATA_DIR/store`), else the path itself.
pub fn store_path_source(real_root: Option<&Path>, store_path: &str) -> PathBuf {
    match real_root {
        Some(root) => root.join(store_path.trim_start_matches('/')),
        None => PathBuf::from(store_path),
    }
}

/// Encode a closure (in parallel, reusing cached layers) and build the image
/// manifest. Returns the manifest; the config blob and every layer are in
/// `blobs`.
pub fn build_image(
    blobs: &BlobStore,
    config: &ImageConfig,
    closure: &[StorePathInfo],
    real_root: Option<&Path>,
) -> Result<ImageManifest, RigError> {
    let config_bytes = canonical_json(config);
    let config_descriptor = blobs
        .put(CONFIG_MEDIA_TYPE, &config_bytes)
        .map_err(|e| RigError::new(format!("cannot write the image config: {e}")))?;

    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<Result<Descriptor, RigError>>> = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(closure.len().max(1));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                let at = next.fetch_add(1, Ordering::SeqCst);
                let Some(info) = closure.get(at) else { return };
                let source = store_path_source(real_root, &info.store_path);
                let result = blobs
                    .layer(&info.store_path, &source)
                    .map(|layer| store_path_layer(&layer.digest, layer.size, info))
                    .map_err(|e| RigError::new(format!("cannot encode {}: {e}", info.store_path)));
                results.lock().expect("layer results").push(result);
            });
        }
    });
    let layers = results
        .into_inner()
        .expect("layer results")
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;

    let mut annotations = BTreeMap::new();
    annotations.insert(ANNOTATION_TITLE.to_string(), config.name.clone());
    if let Some(root) = &config.store_path {
        annotations.insert(ANNOTATION_ROOT.to_string(), root.clone());
    }
    if let Some(home) = &config.materialize_store_path {
        annotations.insert(ANNOTATION_HOME.to_string(), home.clone());
    }
    let manifest = ImageManifest::new(
        config.artifact_type(),
        config_descriptor,
        layers,
        annotations,
    );
    debug_assert!(manifest
        .layers
        .iter()
        .all(|l| l.media_type == LAYER_MEDIA_TYPE));
    blobs
        .put(&manifest.media_type, &manifest.to_bytes())
        .map_err(|e| RigError::new(format!("cannot write the image manifest: {e}")))?;
    Ok(manifest)
}

/// The image of `config`'s roots as they are in `store` (a `--store` URI,
/// or the default store), whose files are under `real_root` for a chroot
/// store.
pub fn image_from_store(
    blobs: &BlobStore,
    config: &ImageConfig,
    store: Option<&str>,
    real_root: Option<&Path>,
) -> Result<ImageManifest, RigError> {
    build_image(blobs, config, &closure_of(config, store)?, real_root)
}

/// The closure of `config`'s roots in `store` (or the default store).
pub fn closure_of(
    config: &ImageConfig,
    store: Option<&str>,
) -> Result<Vec<StorePathInfo>, RigError> {
    Ok(rig_nix::path_info::closure(&config.roots(), store)
        .map_err(|e| RigError::new(e.message))?
        .into_iter()
        .map(|info| StorePathInfo {
            store_path: info.path,
            nar_hash: info.nar_hash,
            nar_size: info.nar_size,
            references: info.references,
        })
        .collect())
}

/// `local?root=<dir>`: the store URI of a chroot store.
pub fn chroot_store_uri(root: &Path) -> String {
    format!("local?root={}", root.display())
}

/// `sha256:<hex>` of a manifest, as a card and an image ref spell it.
pub fn manifest_digest(manifest: &ImageManifest) -> String {
    sha256_digest(&manifest.to_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store_with_paths(names: &[&str]) -> (tempfile::TempDir, Vec<StorePathInfo>) {
        let root = tempfile::tempdir().unwrap();
        let mut infos = Vec::new();
        for (i, name) in names.iter().enumerate() {
            let hash: String = std::iter::repeat_n(char::from(b'a' + i as u8), 32).collect();
            let store_path = format!("/nix/store/{hash}-{name}");
            let dir = root.path().join(store_path.trim_start_matches('/'));
            fs::create_dir_all(dir.join("bin")).unwrap();
            fs::write(dir.join("bin").join(name), format!("{name}\n")).unwrap();
            infos.push(StorePathInfo {
                store_path,
                nar_hash: format!("sha256-{name}="),
                nar_size: 100,
                references: vec![],
            });
        }
        (root, infos)
    }

    fn config(infos: &[StorePathInfo]) -> ImageConfig {
        ImageConfig {
            kind: "agent".into(),
            name: "demo".into(),
            system: "x86_64-linux".into(),
            store_path: Some(infos[0].store_path.clone()),
            materialize_store_path: None,
        }
    }

    #[test]
    fn a_closure_builds_the_same_digest_in_any_order_and_any_cache() {
        let (store, infos) = store_with_paths(&["bash", "glibc", "git"]);
        let cache_a = tempfile::tempdir().unwrap();
        let cache_b = tempfile::tempdir().unwrap();
        let a = build_image(
            &BlobStore::new(cache_a.path()),
            &config(&infos),
            &infos,
            Some(store.path()),
        )
        .unwrap();
        let mut reversed = infos.clone();
        reversed.reverse();
        let b = build_image(
            &BlobStore::new(cache_b.path()),
            &config(&infos),
            &reversed,
            Some(store.path()),
        )
        .unwrap();
        assert_eq!(manifest_digest(&a), manifest_digest(&b));
        assert_eq!(a.layers.len(), 3);
        let blobs = BlobStore::new(cache_a.path());
        assert!(blobs.has_blob(&manifest_digest(&a)));
        assert!(blobs.has_blob(&a.config.digest));
        assert!(a.layers.iter().all(|l| blobs.has_blob(&l.digest)));
    }

    #[test]
    fn images_encoded_at_once_may_share_store_paths() {
        let (store, infos) = store_with_paths(&["shared", "other"]);
        let cache = tempfile::tempdir().unwrap();
        let blobs = BlobStore::new(cache.path());
        let shared = &infos[0].store_path;
        let source = store_path_source(Some(store.path()), shared);
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    // Every thread is past the "is it cached" check before the
                    // first one moves its file into place.
                    blobs
                        .put_layer("shared", |out| {
                            start.wait();
                            encode_store_path(&source, shared, out)
                        })
                        .unwrap();
                });
            }
        });
    }

    #[test]
    fn a_cached_layer_is_not_encoded_again() {
        let (store, infos) = store_with_paths(&["bash"]);
        let cache = tempfile::tempdir().unwrap();
        let blobs = BlobStore::new(cache.path());
        let source = store_path_source(Some(store.path()), &infos[0].store_path);
        let first = blobs.layer(&infos[0].store_path, &source).unwrap();
        // Changing the files proves the second call read the cache, which is
        // right because a store path never changes.
        fs::write(source.join("bin/bash"), "changed\n").unwrap();
        let second = blobs.layer(&infos[0].store_path, &source).unwrap();
        assert_eq!(first, second);
        // A missing blob is re-encoded.
        fs::remove_file(blobs.blob_path(&first.digest)).unwrap();
        let third = blobs.layer(&infos[0].store_path, &source).unwrap();
        assert_ne!(first.digest, third.digest);
    }

    #[test]
    fn the_config_holds_build_outputs_only() {
        let (_, infos) = store_with_paths(&["bash"]);
        let text = String::from_utf8(canonical_json(&config(&infos))).unwrap();
        assert!(text.contains("\"storePath\""));
        assert!(!text.contains("tag"));
    }

    /// `RIG_TEST_STORE_PATH=/nix/store/… cargo test -p rig-core real_closure -- --ignored`
    #[test]
    #[ignore = "needs nix and a real store path"]
    fn a_real_closure_digests_the_same_twice() {
        let path = crate::core::env::var("RIG_TEST_STORE_PATH").expect("RIG_TEST_STORE_PATH");
        let closure: Vec<StorePathInfo> =
            rig_nix::path_info::closure(std::slice::from_ref(&path), None)
                .unwrap()
                .into_iter()
                .map(|info| StorePathInfo {
                    store_path: info.path,
                    nar_hash: info.nar_hash,
                    nar_size: info.nar_size,
                    references: info.references,
                })
                .collect();
        let config = ImageConfig {
            kind: "layer".into(),
            name: "real".into(),
            system: "x86_64-linux".into(),
            store_path: Some(path),
            materialize_store_path: None,
        };
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let started = std::time::Instant::now();
        let one = build_image(&BlobStore::new(a.path()), &config, &closure, None).unwrap();
        let cold = started.elapsed();
        let two = build_image(&BlobStore::new(b.path()), &config, &closure, None).unwrap();
        let started = std::time::Instant::now();
        let again = build_image(&BlobStore::new(a.path()), &config, &closure, None).unwrap();
        let warm = started.elapsed();
        assert_eq!(manifest_digest(&one), manifest_digest(&two));
        assert_eq!(manifest_digest(&one), manifest_digest(&again));
        eprintln!(
            "{} paths, digest {}, cold {cold:?}, warm {warm:?}",
            closure.len(),
            manifest_digest(&one)
        );
    }
}
