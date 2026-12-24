//! Push a rig image to an OCI registry, and pull one into a chroot store.
//!
//! The tag names one index. Its manifests are the rig image for each system
//! (`artifactType` set) and, with `--runnable`, a container image per system
//! listed first, so `docker pull` of the same tag finds something it can run
//! while rig selects its own manifest by artifact type. The card is a blob
//! the index names in `org.slopkit.rig.card`, and also an artifact manifest
//! whose `subject` is the index, for registries that list referrers.
//!
//! A pull reads the index, the host's manifest, the config and the card,
//! then downloads only the layers whose store paths the store lacks — in
//! parallel — and installs them the way an archive import does.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::core::card::{ArtifactCard, CardSystemClosure};
use crate::core::error::RigError;
use crate::core::image_ref::ImageKind;
use crate::oci::archive::{CARD_ARTIFACT_TYPE, CARD_MEDIA_TYPE, EMPTY_MEDIA_TYPE};
use crate::oci::distribution::{OciRef, Registry, Sent};
use crate::oci::image::{BlobStore, ImageConfig};
use crate::oci::import::{install, nar_dir, unpack_layer};
use crate::oci::manifest::{
    layer_store_path_info, Descriptor, ImageIndex, ImageManifest, Platform, AGENT_ARTIFACT_TYPE,
    INDEX_MEDIA_TYPE, LAYER_ARTIFACT_TYPE,
};
use crate::registry::local_images::{open_rig_db, record_pulled_image, PulledImage};
use crate::registry::pull::{realized_if_present, PullResult, RealizedImage};

/// Index annotation naming the card blob.
pub const ANNOTATION_CARD: &str = "org.slopkit.rig.card";
const PARALLEL: usize = 8;

/// What [`push_image`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pushed {
    pub index_digest: String,
    /// Blobs sent, linked from another repository of the registry, and
    /// already in this repository.
    pub uploaded: usize,
    pub mounted: usize,
    pub reused: usize,
}

/// Which repository of a registry holds each blob this machine pushed there,
/// so a push into a sibling repository mounts shared layers instead of
/// sending them (`$XDG_CACHE_HOME/rig/oci/registries/<host>.json`).
struct MountIndex {
    path: PathBuf,
    blobs: BTreeMap<String, String>,
}

impl MountIndex {
    fn load(blobs: &BlobStore, registry: &str) -> Self {
        let file: String = registry
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let path = blobs.root().join("registries").join(format!("{file}.json"));
        let blobs = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self { path, blobs }
    }

    fn sources(&self, target: &str) -> Vec<String> {
        let set: BTreeSet<&String> = self.blobs.values().filter(|r| *r != target).collect();
        set.into_iter().cloned().collect()
    }

    /// Best effort: a lost index only costs uploads.
    fn save(&self) {
        if let Some(dir) = self.path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        if let Ok(bytes) = serde_json::to_vec(&self.blobs) {
            let tmp = self.path.with_extension("json.tmp");
            if fs::write(&tmp, bytes).is_ok() {
                let _ = fs::rename(tmp, &self.path);
            }
        }
    }
}

enum BlobSource {
    File(PathBuf, u64),
    Bytes(Vec<u8>),
}

/// Push `images` (and `runnable`, both per system, blobs in `blobs`) and the
/// card to `target`'s tag.
pub fn push_image(
    blobs: &BlobStore,
    target: &OciRef,
    images: &[(String, ImageManifest)],
    runnable: &[(String, ImageManifest)],
    card_json: &[u8],
) -> Result<Pushed, RigError> {
    if target.digest.is_some() {
        return Err(RigError::new(
            "push to a tag, not a digest: the digest is what the push produces",
        ));
    }
    let mut mounts = MountIndex::load(blobs, &target.registry);
    let registry = Arc::new(
        Registry::new(target, true)?.with_mount_sources(mounts.sources(&target.repository)),
    );
    let card = Descriptor::of(CARD_MEDIA_TYPE, card_json);
    let empty = Descriptor::of(EMPTY_MEDIA_TYPE, b"{}");

    let mut sources: BTreeMap<String, BlobSource> = BTreeMap::new();
    sources.insert(card.digest.clone(), BlobSource::Bytes(card_json.to_vec()));
    sources.insert(empty.digest.clone(), BlobSource::Bytes(b"{}".to_vec()));
    for (_, manifest) in images.iter().chain(runnable) {
        let config = blobs
            .read(&manifest.config.digest)
            .map_err(|e| RigError::new(format!("the config blob is missing: {e}")))?;
        sources.insert(manifest.config.digest.clone(), BlobSource::Bytes(config));
        for layer in &manifest.layers {
            sources
                .entry(layer.digest.clone())
                .or_insert_with(|| BlobSource::File(blobs.blob_path(&layer.digest), layer.size));
        }
    }

    crate::core::async_rt::block_on(async {
        let (uploaded, mounted, reused) = upload_blobs(&registry, &mut mounts, sources).await?;

        for (_, manifest) in images.iter().chain(runnable) {
            let descriptor = manifest.descriptor();
            registry
                .put_manifest(
                    &descriptor.digest,
                    &manifest.media_type,
                    &manifest.to_bytes(),
                )
                .await?;
        }
        let index = registry_index(images, runnable, &card.digest)?;
        let index_bytes = index.to_bytes();
        let mut index_descriptor = Descriptor::of(INDEX_MEDIA_TYPE, &index_bytes);
        index_descriptor.artifact_type = index.artifact_type.clone();
        registry
            .put_manifest(target.tag_or_latest(), INDEX_MEDIA_TYPE, &index_bytes)
            .await?;
        let mut card_manifest =
            ImageManifest::new(CARD_ARTIFACT_TYPE, empty, vec![card], BTreeMap::new());
        card_manifest.subject = Some(index_descriptor.clone());
        registry
            .put_manifest(
                &card_manifest.descriptor().digest,
                &card_manifest.media_type,
                &card_manifest.to_bytes(),
            )
            .await?;
        Ok(Pushed {
            index_digest: index_descriptor.digest,
            uploaded,
            mounted,
            reused,
        })
    })
}

/// Upload `sources` the repository lacks, mounting from a sibling
/// repository where the index knows one; returns (uploaded, mounted, reused).
async fn upload_blobs(
    registry: &Arc<Registry>,
    mounts: &mut MountIndex,
    sources: BTreeMap<String, BlobSource>,
) -> Result<(usize, usize, usize), RigError> {
    let gate = Arc::new(tokio::sync::Semaphore::new(PARALLEL));
    let mut tasks = tokio::task::JoinSet::new();
    for (digest, source) in sources {
        let registry = registry.clone();
        let gate = gate.clone();
        let from = mounts.blobs.get(&digest).cloned();
        tasks.spawn(async move {
            let _permit = gate.acquire_owned().await.expect("semaphore");
            let from = from.as_deref();
            let sent = match source {
                BlobSource::File(path, size) => {
                    registry.push_blob_file(&digest, size, &path, from).await
                }
                BlobSource::Bytes(bytes) => registry.push_blob_bytes(&digest, &bytes, from).await,
            };
            sent.map(|sent| (digest, sent))
        });
    }
    let (mut uploaded, mut mounted, mut reused) = (0, 0, 0);
    let mut failure = None;
    while let Some(result) = tasks.join_next().await {
        match result.map_err(|e| RigError::new(format!("an upload task failed: {e}"))) {
            Ok(Ok((digest, sent))) => {
                match sent {
                    Sent::Uploaded => uploaded += 1,
                    Sent::Mounted => mounted += 1,
                    Sent::Present => reused += 1,
                }
                mounts
                    .blobs
                    .insert(digest, registry.repository().to_string());
            }
            Ok(Err(err)) | Err(err) => {
                failure.get_or_insert(err);
            }
        }
    }
    // What made it is recorded even when a sibling upload failed.
    mounts.save();
    match failure {
        Some(err) => Err(err),
        None => Ok((uploaded, mounted, reused)),
    }
}

/// Push the one manifest an OCI layout file names (an overlay) to
/// `target`'s tag: its blobs are extracted into `staging`, sent unless the
/// repository has them, and the manifest goes up at the tag.
pub fn push_layout_file(
    file: &Path,
    target: &OciRef,
    cache: &BlobStore,
    staging: &Path,
) -> Result<Pushed, RigError> {
    if target.digest.is_some() {
        return Err(RigError::new(
            "push to a tag, not a digest: the digest is what the push produces",
        ));
    }
    fs::create_dir_all(staging)
        .map_err(|e| RigError::new(format!("cannot create {}: {e}", staging.display())))?;
    let result = push_layout_into(file, target, cache, staging);
    let _ = fs::remove_dir_all(staging);
    result
}

fn push_layout_into(
    file: &Path,
    target: &OciRef,
    cache: &BlobStore,
    staging: &Path,
) -> Result<Pushed, RigError> {
    let input = fs::File::open(file)
        .map_err(|e| RigError::new(format!("cannot open {}: {e}", file.display())))?;
    let mut archive = tar::Archive::new(std::io::BufReader::new(input));
    let mut index: Option<ImageIndex> = None;
    let mut blobs: BTreeMap<String, PathBuf> = BTreeMap::new();
    for entry in archive
        .entries()
        .map_err(|e| RigError::new(format!("{} is not a tar archive: {e}", file.display())))?
    {
        let mut entry = entry.map_err(|e| RigError::new(format!("unreadable archive: {e}")))?;
        let name = entry
            .path()
            .map_err(|e| RigError::new(format!("unreadable archive: {e}")))?
            .to_string_lossy()
            .into_owned();
        if name == "index.json" {
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut bytes)
                .map_err(|e| RigError::new(format!("unreadable index.json: {e}")))?;
            index = Some(parse(&bytes, "index.json")?);
        } else if let Some(hex) = name.strip_prefix("blobs/sha256/") {
            if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(RigError::new(format!("unexpected archive entry {name}")));
            }
            let path = staging.join(hex);
            let mut out = fs::File::create(&path)
                .map_err(|e| RigError::new(format!("cannot write {}: {e}", path.display())))?;
            std::io::copy(&mut entry, &mut out)
                .map_err(|e| RigError::new(format!("cannot extract {name}: {e}")))?;
            let (digest, _) = crate::oci::layer::sha256_reader(
                fs::File::open(&path).map_err(|e| RigError::new(e.to_string()))?,
            )
            .map_err(|e| RigError::new(e.to_string()))?;
            if digest != format!("sha256:{hex}") {
                return Err(RigError::new(format!("{name} does not match its digest")));
            }
            blobs.insert(digest, path);
        }
    }
    let index =
        index.ok_or_else(|| RigError::new(format!("{} has no index.json", file.display())))?;
    let [top] = index.manifests.as_slice() else {
        return Err(RigError::new(format!(
            "{} names {} manifests; push takes a file with one",
            file.display(),
            index.manifests.len()
        )));
    };
    let manifest_path = blobs
        .get(&top.digest)
        .ok_or_else(|| RigError::new(format!("{} lacks its manifest blob", file.display())))?;
    let manifest_bytes =
        fs::read(manifest_path).map_err(|e| RigError::new(format!("unreadable manifest: {e}")))?;
    let manifest: ImageManifest = parse(&manifest_bytes, "the manifest")?;
    let mut sources = BTreeMap::new();
    for descriptor in std::iter::once(&manifest.config).chain(&manifest.layers) {
        let path = blobs.get(&descriptor.digest).ok_or_else(|| {
            RigError::new(format!(
                "{} lacks blob {}",
                file.display(),
                descriptor.digest
            ))
        })?;
        sources.insert(
            descriptor.digest.clone(),
            BlobSource::File(path.clone(), descriptor.size),
        );
    }
    let mut mounts = MountIndex::load(cache, &target.registry);
    let registry = Arc::new(
        Registry::new(target, true)?.with_mount_sources(mounts.sources(&target.repository)),
    );
    crate::core::async_rt::block_on(async {
        let (uploaded, mounted, reused) = upload_blobs(&registry, &mut mounts, sources).await?;
        registry
            .put_manifest(
                target.tag_or_latest(),
                &manifest.media_type,
                &manifest_bytes,
            )
            .await?;
        Ok(Pushed {
            index_digest: top.digest.clone(),
            uploaded,
            mounted,
            reused,
        })
    })
}

/// The tag's index: runnable images first (a container engine takes the first
/// platform match), then the rig manifests.
fn registry_index(
    images: &[(String, ImageManifest)],
    runnable: &[(String, ImageManifest)],
    card_digest: &str,
) -> Result<ImageIndex, RigError> {
    let platform = |system: &str| {
        Platform::from_nix_system(system)
            .ok_or_else(|| RigError::new(format!("no OCI platform for system {system}")))
    };
    let artifact_type = images
        .first()
        .and_then(|(_, m)| m.artifact_type.clone())
        .unwrap_or_else(|| AGENT_ARTIFACT_TYPE.to_string());
    let mut manifests = Vec::new();
    for (system, manifest) in runnable {
        let mut descriptor = manifest.descriptor();
        descriptor.platform = Some(platform(system)?);
        manifests.push(descriptor);
    }
    let rig = ImageIndex::new(
        &artifact_type,
        images
            .iter()
            .map(|(system, manifest)| Ok((platform(system)?, manifest.descriptor())))
            .collect::<Result<Vec<_>, RigError>>()?,
    );
    manifests.extend(rig.manifests);
    let mut annotations = BTreeMap::new();
    annotations.insert(ANNOTATION_CARD.to_string(), card_digest.to_string());
    Ok(ImageIndex {
        manifests,
        annotations,
        ..rig
    })
}

/// What [`pull_oci`] installed.
#[derive(Debug, Clone)]
pub struct OciPulled {
    /// The card, with this system's digest and store paths filled in.
    pub card: ArtifactCard,
    pub config: ImageConfig,
    pub manifest_digest: String,
    pub copied: Vec<String>,
    pub skipped: usize,
}

/// Pull `reference`'s image for `system` into `dest_store`.
pub fn pull_oci(
    reference: &OciRef,
    system: &str,
    dest_store: &Path,
    staging: &Path,
) -> Result<OciPulled, RigError> {
    let result = pull_into(reference, system, dest_store, staging);
    let _ = fs::remove_dir_all(staging);
    result
}

fn pull_into(
    reference: &OciRef,
    system: &str,
    dest_store: &Path,
    staging: &Path,
) -> Result<OciPulled, RigError> {
    let registry = Arc::new(Registry::new(reference, false)?);
    let blob_dir = staging.join("blobs");
    fs::create_dir_all(&blob_dir)
        .map_err(|e| RigError::new(format!("cannot create {}: {e}", blob_dir.display())))?;
    let nars = nar_dir(staging);
    fs::create_dir_all(&nars)
        .map_err(|e| RigError::new(format!("cannot create {}: {e}", nars.display())))?;

    let (manifest, card) = crate::core::async_rt::block_on(async {
        let Some((media_type, bytes)) = registry.get_manifest(&reference.reference()).await? else {
            return Err(RigError::new(format!("{reference} does not exist")));
        };
        let (manifest_bytes, card) = if media_type == INDEX_MEDIA_TYPE || is_index(&bytes) {
            let index: ImageIndex = parse(&bytes, "the image index")?;
            let descriptor = rig_manifest_for(&index, system).ok_or_else(|| {
                RigError::new(format!(
                    "{reference} has no rig image for {system} (it has {})",
                    systems_of(&index).join(", ")
                ))
            })?;
            let manifest = registry
                .get_manifest(&descriptor.digest)
                .await?
                .ok_or_else(|| {
                    RigError::new(format!(
                        "{reference}: manifest {} is missing",
                        descriptor.digest
                    ))
                })?
                .1;
            let card = match index.annotations.get(ANNOTATION_CARD) {
                Some(digest) => Some(parse::<ArtifactCard>(
                    &registry.get_blob_bytes(digest).await?,
                    "the card",
                )?),
                None => None,
            };
            (manifest, card)
        } else {
            (bytes, None)
        };
        let manifest: ImageManifest = parse(&manifest_bytes, "the image manifest")?;
        if manifest.artifact_type.as_deref() == Some(crate::oci::overlay::OVERLAY_ARTIFACT_TYPE) {
            return Err(RigError::new(format!(
                "{reference} {}: continue it with `rig run {reference}`, which decrypts it on your machine",
                crate::oci::overlay::OVERLAY_REF_MARKER
            )));
        }
        Ok::<_, RigError>((manifest, card))
    })?;
    if !matches!(
        manifest.artifact_type.as_deref(),
        Some(AGENT_ARTIFACT_TYPE) | Some(LAYER_ARTIFACT_TYPE)
    ) {
        return Err(RigError::new(format!(
            "{reference} is not a rig image; a container image runs with `docker run`"
        )));
    }
    let manifest_digest = manifest.descriptor().digest;
    // A pin names the index or this manifest; `get_manifest` already
    // checked the bytes it fetched against it.
    let config: ImageConfig = parse(
        &crate::core::async_rt::block_on(registry.get_blob_bytes(&manifest.config.digest))?,
        "the image config",
    )?;

    // Only the layers this store lacks are fetched.
    let mut wanted = Vec::new();
    let mut skipped = 0;
    let mut seen = BTreeSet::new();
    for layer in &manifest.layers {
        let info = layer_store_path_info(layer)
            .ok_or_else(|| RigError::new(format!("layer {} names no store path", layer.digest)))?;
        if !seen.insert(info.store_path.clone()) {
            continue;
        }
        // A present path is reused only with the content this image names.
        if crate::registry::store_trust::StoreTarget::chroot(dest_store)
            .reuse(&info.store_path, &info.nar_hash)?
        {
            skipped += 1;
        } else {
            wanted.push((layer.clone(), info));
        }
    }
    crate::core::async_rt::block_on(async {
        let gate = Arc::new(tokio::sync::Semaphore::new(PARALLEL));
        let mut tasks = tokio::task::JoinSet::new();
        for (layer, _) in &wanted {
            let registry = registry.clone();
            let gate = gate.clone();
            let digest = layer.digest.clone();
            let path = blob_dir.join(digest.trim_start_matches("sha256:"));
            tasks.spawn(async move {
                let _permit = gate.acquire_owned().await.expect("semaphore");
                registry.get_blob_to(&digest, &path).await
            });
        }
        while let Some(result) = tasks.join_next().await {
            result.map_err(|e| RigError::new(format!("a download task failed: {e}")))??;
        }
        Ok::<_, RigError>(())
    })?;
    // Decode in parallel: each layer is independent.
    let results: Vec<Result<(), RigError>> = std::thread::scope(|scope| {
        let handles: Vec<_> = wanted
            .iter()
            .map(|(layer, info)| {
                let path = blob_dir.join(layer.digest.trim_start_matches("sha256:"));
                let nars = &nars;
                scope.spawn(move || {
                    let mut file = fs::File::open(&path).map_err(|e| {
                        RigError::new(format!("cannot read {}: {e}", path.display()))
                    })?;
                    unpack_layer(info, &mut file, nars)?;
                    let _ = fs::remove_file(&path);
                    Ok(())
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err(RigError::new("a decode thread panicked")))
            })
            .collect()
    });
    results.into_iter().collect::<Result<Vec<()>, _>>()?;
    let copied: Vec<String> = wanted
        .into_iter()
        .map(|(_, info)| info.store_path)
        .collect();
    install(
        staging,
        &crate::oci::import::manifest_infos(&manifest),
        &format!("local?root={}", dest_store.display()),
        &copied,
    )?;
    // An OCI registry is nobody's to vouch for: its paths never evict.
    crate::registry::store_trust::StoreTarget::chroot(dest_store).record(
        copied.iter().map(String::as_str),
        crate::registry::store_trust::PathSource::Untrusted,
        "oci",
    )?;

    let mut card = card.unwrap_or_else(|| ArtifactCard {
        kind: if config.kind == "layer" {
            ImageKind::Layer
        } else {
            ImageKind::Agent
        },
        name: config.name.clone(),
        tag: reference.inventory_tag(),
        ..Default::default()
    });
    card.image = reference.display();
    card.tag = reference.inventory_tag();
    if card.system.as_deref().is_none_or(|s| s == system) {
        card.system = Some(system.to_string());
        card.digest = Some(manifest_digest.clone());
        card.store_path = config.store_path.clone();
        card.materialize_store_path = config.materialize_store_path.clone();
    }
    let entry = card
        .systems
        .get_or_insert_with(Default::default)
        .entry(system.to_string())
        .or_insert_with(CardSystemClosure::default);
    entry.digest = Some(manifest_digest.clone());
    entry.store_path = config.store_path.clone();
    entry.materialize_store_path = config.materialize_store_path.clone();
    Ok(OciPulled {
        card,
        config,
        manifest_digest,
        copied,
        skipped,
    })
}

/// `oci://host/repo[:tag][#sha256:…]` names an image in an OCI registry; any
/// other ref is a card repository's.
pub fn is_oci_ref(raw: &str) -> bool {
    raw.get(..6)
        .is_some_and(|head| head.eq_ignore_ascii_case("oci://"))
}

/// Pull an `oci://` ref into `$data_dir/store` and record it in the
/// inventory, the way a card pull does.
pub fn pull_oci_and_record(
    raw: &str,
    system: &str,
    data_dir: &Path,
) -> Result<(PullResult, RealizedImage, OciPulled), RigError> {
    let reference = OciRef::parse(raw)?;
    let staging = data_dir.join("tmp").join(format!(
        "oci-pull-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let store = data_dir.join("store");
    let pulled = pull_oci(&reference, system, &store, &staging)?;
    let result = PullResult {
        image: pulled.card.image.clone(),
        card: pulled.card.clone(),
        store_path: pulled.config.store_path.clone(),
        materialize_store_path: pulled.config.materialize_store_path.clone(),
        // Already installed: nothing to copy from a cache.
        cache_url: String::new(),
        flake_path: None,
    };
    let realized = realized_if_present(&result, &store).ok_or_else(|| {
        RigError::new(format!(
            "{raw} installed, but its root is not in {}",
            store.display()
        ))
    })?;
    let mut db = open_rig_db(data_dir)?;
    record_pulled_image(
        &mut db,
        &PulledImage {
            image: result.image.clone(),
            card: result.card.clone(),
            store_path: result.store_path.clone(),
            materialize_store_path: result.materialize_store_path.clone(),
        },
    )?;
    Ok((result, realized, pulled))
}

/// The rig manifest for `system`, skipping container images on the same
/// platform.
pub fn rig_manifest_for<'a>(index: &'a ImageIndex, system: &str) -> Option<&'a Descriptor> {
    index.manifests.iter().find(|descriptor| {
        matches!(
            descriptor.artifact_type.as_deref(),
            Some(AGENT_ARTIFACT_TYPE) | Some(LAYER_ARTIFACT_TYPE)
        ) && descriptor
            .platform
            .as_ref()
            .and_then(Platform::nix_system)
            .as_deref()
            == Some(system)
    })
}

fn systems_of(index: &ImageIndex) -> Vec<String> {
    let mut systems: Vec<String> = index
        .manifests
        .iter()
        .filter(|d| d.artifact_type.is_some())
        .filter_map(|d| d.platform.as_ref().and_then(Platform::nix_system))
        .collect();
    systems.dedup();
    if systems.is_empty() {
        systems.push("no rig image".into());
    }
    systems
}

fn is_index(bytes: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(bytes)
        .ok()
        .is_some_and(|v| v.get("manifests").is_some())
}

fn parse<T: serde::de::DeserializeOwned>(bytes: &[u8], what: &str) -> Result<T, RigError> {
    serde_json::from_slice(bytes).map_err(|e| RigError::new(format!("{what} is invalid: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(artifact: Option<&str>, digest: char) -> ImageManifest {
        let config = Descriptor {
            media_type: "x".into(),
            digest: format!("sha256:{}", digest.to_string().repeat(64)),
            size: 1,
            artifact_type: None,
            platform: None,
            annotations: BTreeMap::new(),
        };
        let mut m = ImageManifest::new(artifact.unwrap_or("x"), config, vec![], BTreeMap::new());
        m.artifact_type = artifact.map(str::to_string);
        m
    }

    #[test]
    fn rig_picks_its_manifest_and_a_container_engine_sees_the_runnable_first() {
        let images = vec![(
            "x86_64-linux".to_string(),
            manifest(Some(AGENT_ARTIFACT_TYPE), 'a'),
        )];
        let runnable = vec![("x86_64-linux".to_string(), manifest(None, 'b'))];
        let index = registry_index(&images, &runnable, "sha256:card").unwrap();
        assert_eq!(index.manifests.len(), 2);
        assert!(index.manifests[0].artifact_type.is_none(), "runnable first");
        let chosen = rig_manifest_for(&index, "x86_64-linux").unwrap();
        assert_eq!(chosen.digest, images[0].1.descriptor().digest);
        assert_eq!(index.annotations[ANNOTATION_CARD], "sha256:card");
        assert!(rig_manifest_for(&index, "aarch64-linux").is_none());
    }
}
