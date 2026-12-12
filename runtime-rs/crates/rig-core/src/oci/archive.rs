//! A rig image as one file: an OCI image-layout tar (`oci-layout`,
//! `index.json`, `blobs/sha256/…`), the same manifests and blobs a registry
//! push sends.
//!
//! `index.json` names two things: the per-system image index (tagged with
//! `org.opencontainers.image.ref.name`) and the card, an artifact manifest
//! whose `subject` is that index. The card stays outside the image manifests,
//! so it never changes a digest.
//!
//! The writer puts the small JSON blobs before the layers, so the reader can
//! stream: it learns which layers it needs before they arrive and never holds
//! one in memory. An archive in another order still reads; large blobs that
//! arrive before their manifest are spilled to a directory first.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::core::error::RigError;
use crate::oci::image::BlobStore;
use crate::oci::layer::base_header;
use crate::oci::manifest::{
    canonical_json, Descriptor, ImageIndex, ImageManifest, Platform, INDEX_MEDIA_TYPE,
    MANIFEST_MEDIA_TYPE,
};

pub const CARD_MEDIA_TYPE: &str = "application/vnd.slopkit.rig.card.v1+json";
pub const CARD_ARTIFACT_TYPE: &str = "application/vnd.slopkit.rig.card.v1";
pub const EMPTY_MEDIA_TYPE: &str = "application/vnd.oci.empty.v1+json";
pub const ANNOTATION_REF_NAME: &str = "org.opencontainers.image.ref.name";
const OCI_LAYOUT: &[u8] = br#"{"imageLayoutVersion":"1.0.0"}"#;
/// Blobs larger than this are never held in memory by the reader.
const SMALL_BLOB: u64 = 16 * 1024 * 1024;

/// What [`write_archive`] wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveSummary {
    /// Digest of the per-system image index.
    pub index_digest: String,
    pub layers: usize,
    pub bytes: u64,
}

/// What goes into one archive.
pub struct ArchiveContents<'a> {
    /// One rig manifest per system; their blobs are in the blob store.
    pub images: &'a [(String, ImageManifest)],
    /// `docker run`-able manifests per system ([`crate::oci::runnable`]).
    pub runnable: &'a [(String, ImageManifest)],
    pub card_json: &'a [u8],
    /// The tag (`org.opencontainers.image.ref.name` of the rig index).
    pub tag: &'a str,
    /// `name:tag` a container engine loads the runnable image as.
    pub runnable_name: &'a str,
    /// Layer digests to leave out: what the receiving store already holds
    /// (a closure push). Such an archive reads only with
    /// [`read_archive_with`] and a `present` that vouches for them.
    pub omit: Option<&'a BTreeSet<String>>,
}

/// Write the archive for `contents`, all of whose blobs are in `blobs`.
pub fn write_archive<W: Write>(
    blobs: &BlobStore,
    contents: &ArchiveContents,
    out: W,
) -> Result<ArchiveSummary, RigError> {
    let ArchiveContents {
        images,
        runnable,
        card_json,
        tag: ref_name,
        runnable_name,
        omit,
    } = *contents;
    let Some((_, first)) = images.first() else {
        return Err(RigError::new("nothing to export: no system's image"));
    };
    let artifact_type = first.artifact_type.clone().unwrap_or_default();
    let platforms = images
        .iter()
        .map(|(system, manifest)| {
            Platform::from_nix_system(system)
                .map(|platform| (platform, manifest.descriptor()))
                .ok_or_else(|| RigError::new(format!("no OCI platform for system {system}")))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let index = ImageIndex::new(&artifact_type, platforms);
    let index_bytes = index.to_bytes();
    let mut index_descriptor = Descriptor::of(INDEX_MEDIA_TYPE, &index_bytes);
    index_descriptor.artifact_type = index.artifact_type.clone();

    let empty = Descriptor::of(EMPTY_MEDIA_TYPE, b"{}");
    let card = Descriptor::of(CARD_MEDIA_TYPE, card_json);
    let mut card_manifest =
        ImageManifest::new(CARD_ARTIFACT_TYPE, empty, vec![card], BTreeMap::new());
    card_manifest.subject = Some(index_descriptor.clone());
    let card_manifest_bytes = card_manifest.to_bytes();

    let mut tagged = index_descriptor.clone();
    tagged
        .annotations
        .insert(ANNOTATION_REF_NAME.to_string(), ref_name.to_string());
    let mut manifests = Vec::new();
    // A container engine loads the entries it understands; the runnable
    // images come first so `docker load` and `podman load` find them.
    for (system, manifest) in runnable {
        let mut descriptor = manifest.descriptor();
        descriptor.platform = Platform::from_nix_system(system);
        descriptor
            .annotations
            .insert(ANNOTATION_REF_NAME.to_string(), runnable_name.to_string());
        descriptor.annotations.insert(
            "io.containerd.image.name".to_string(),
            runnable_name.to_string(),
        );
        manifests.push(descriptor);
    }
    manifests.push(tagged);
    manifests.push(card_manifest.descriptor());
    let top = ImageIndex {
        schema_version: 2,
        media_type: INDEX_MEDIA_TYPE.to_string(),
        artifact_type: None,
        manifests,
        annotations: BTreeMap::new(),
    };

    let mut tar = tar::Builder::new(CountingWriter {
        inner: out,
        count: 0,
    });
    let io_err = |e: io::Error| RigError::new(format!("cannot write the archive: {e}"));
    append_bytes(&mut tar, "oci-layout", OCI_LAYOUT).map_err(io_err)?;
    append_bytes(&mut tar, "index.json", &canonical_json(&top)).map_err(io_err)?;
    if !runnable.is_empty() {
        // Docker's legacy `manifest.json`, naming the same blobs: `podman load`
        // refuses an OCI layout holding more than one image, and both engines
        // read this one. Only the host-loadable first system is listed.
        let (_, first) = &runnable[0];
        let legacy = serde_json::json!([{
            "Config": blob_name(&first.config.digest),
            "RepoTags": [runnable_name],
            "Layers": first.layers.iter().map(|l| blob_name(&l.digest)).collect::<Vec<_>>(),
        }]);
        append_bytes(&mut tar, "manifest.json", &canonical_json(&legacy)).map_err(io_err)?;
    }
    for dir in ["blobs/", "blobs/sha256/"] {
        let mut header = base_header(tar::EntryType::Directory, 0o555);
        tar.append_data(&mut header, dir, io::empty())
            .map_err(io_err)?;
    }

    let mut written = BTreeSet::new();
    let mut put = |tar: &mut tar::Builder<_>, digest: &str, bytes: &[u8]| -> io::Result<()> {
        if written.insert(digest.to_string()) {
            append_bytes(tar, &blob_name(digest), bytes)?;
        }
        Ok(())
    };
    put(&mut tar, &index_descriptor.digest, &index_bytes).map_err(io_err)?;
    put(
        &mut tar,
        &card_manifest.descriptor().digest,
        &card_manifest_bytes,
    )
    .map_err(io_err)?;
    put(&mut tar, &card_manifest.config.digest, b"{}").map_err(io_err)?;
    put(&mut tar, &card_manifest.layers[0].digest, card_json).map_err(io_err)?;
    for (_, manifest) in images {
        put(
            &mut tar,
            &manifest.descriptor().digest,
            &manifest.to_bytes(),
        )
        .map_err(io_err)?;
        let config = blobs
            .read(&manifest.config.digest)
            .map_err(|e| RigError::new(format!("the image config blob is missing: {e}")))?;
        put(&mut tar, &manifest.config.digest, &config).map_err(io_err)?;
    }
    for (_, manifest) in runnable {
        put(
            &mut tar,
            &manifest.descriptor().digest,
            &manifest.to_bytes(),
        )
        .map_err(io_err)?;
        let config = blobs
            .read(&manifest.config.digest)
            .map_err(|e| RigError::new(format!("the runnable config blob is missing: {e}")))?;
        put(&mut tar, &manifest.config.digest, &config).map_err(io_err)?;
    }
    let mut layers = 0;
    for (_, manifest) in images.iter().chain(runnable) {
        for layer in &manifest.layers {
            if omit.is_some_and(|omit| omit.contains(&layer.digest))
                || !written.insert(layer.digest.clone())
            {
                continue;
            }
            let path = blobs.blob_path(&layer.digest);
            let file = fs::File::open(&path).map_err(|e| {
                RigError::new(format!("layer blob {} is missing: {e}", layer.digest))
            })?;
            let mut header = base_header(tar::EntryType::Regular, 0o444);
            header.set_size(layer.size);
            tar.append_data(&mut header, blob_name(&layer.digest), file)
                .map_err(io_err)?;
            layers += 1;
        }
    }
    let counting = tar.into_inner().map_err(io_err)?;
    Ok(ArchiveSummary {
        index_digest: index_descriptor.digest,
        layers,
        bytes: counting.count,
    })
}

pub(crate) fn blob_name(digest: &str) -> String {
    format!(
        "blobs/sha256/{}",
        digest.strip_prefix("sha256:").unwrap_or(digest)
    )
}

pub(crate) fn append_bytes<W: Write>(
    tar: &mut tar::Builder<W>,
    name: &str,
    bytes: &[u8],
) -> io::Result<()> {
    let mut header = base_header(tar::EntryType::Regular, 0o444);
    header.set_size(bytes.len() as u64);
    tar.append_data(&mut header, name, bytes)
}

struct CountingWriter<W> {
    inner: W,
    count: u64,
}

impl<W: Write> Write for CountingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.count += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// What [`read_archive`] found for one system.
#[derive(Debug, Clone)]
pub struct ReadArchive {
    pub ref_name: Option<String>,
    pub index: ImageIndex,
    pub manifest: ImageManifest,
    pub config: Vec<u8>,
    pub card: Vec<u8>,
}

impl ReadArchive {
    /// `sha256:<hex>` of this system's manifest: the image's identity.
    pub fn manifest_digest(&self) -> String {
        self.manifest.descriptor().digest
    }
}

/// Stream an archive, handing each layer of `system`'s manifest to
/// `on_layer` exactly once with a reader over its compressed bytes. Every
/// blob's digest is checked, including layers `on_layer` does not read.
pub fn read_archive<R: Read>(
    input: R,
    system: &str,
    spill_dir: &Path,
    on_layer: impl FnMut(&Descriptor, &mut dyn Read) -> Result<(), RigError>,
) -> Result<ReadArchive, RigError> {
    read_archive_with(input, system, spill_dir, on_layer, |_| false)
}

/// [`read_archive`], where a layer the archive leaves out is fine when
/// `present` says the receiver already has it.
pub fn read_archive_with<R: Read>(
    input: R,
    system: &str,
    spill_dir: &Path,
    mut on_layer: impl FnMut(&Descriptor, &mut dyn Read) -> Result<(), RigError>,
    present: impl Fn(&Descriptor) -> bool,
) -> Result<ReadArchive, RigError> {
    let mut state = ReadState::default();
    let mut archive = tar::Archive::new(input);
    let entries = archive
        .entries()
        .map_err(|e| RigError::new(format!("not a tar archive: {e}")))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| RigError::new(format!("unreadable archive: {e}")))?;
        let name = entry
            .path()
            .map_err(|e| RigError::new(format!("unreadable archive entry: {e}")))?
            .to_string_lossy()
            .into_owned();
        let name = name.trim_start_matches("./").to_string();
        if name == "oci-layout" {
            let mut text = String::new();
            entry
                .read_to_string(&mut text)
                .map_err(|e| RigError::new(format!("unreadable oci-layout: {e}")))?;
            if !text.contains("\"1.0.0\"") {
                return Err(RigError::new(format!("unsupported OCI layout {text}")));
            }
            state.layout = true;
        } else if name == "index.json" {
            let mut bytes = Vec::new();
            entry
                .read_to_end(&mut bytes)
                .map_err(|e| RigError::new(format!("unreadable index.json: {e}")))?;
            state.top = Some(parse(&bytes, "index.json")?);
        } else if let Some(hex) = name.strip_prefix("blobs/sha256/") {
            if hex.is_empty() {
                continue;
            }
            let digest = format!("sha256:{hex}");
            let size = entry.header().size().unwrap_or(0);
            if let Some(layer) = state.layers.get(&digest).cloned() {
                state.deliver(&layer, &mut entry, &mut on_layer)?;
            } else if state.manifest.is_some() && state.card.is_some() && size > SMALL_BLOB {
                // Everything this import needs is known: a large blob nothing
                // here names (a runnable image's grouped layer) is skipped.
                io::copy(&mut entry, &mut io::sink())
                    .map_err(|e| RigError::new(format!("unreadable archive: {e}")))?;
            } else if size <= SMALL_BLOB {
                let bytes = read_verified(&mut entry, &digest)?;
                state.small.insert(digest, bytes);
            } else {
                fs::create_dir_all(spill_dir).map_err(|e| {
                    RigError::new(format!("cannot create {}: {e}", spill_dir.display()))
                })?;
                let path = spill_dir.join(hex);
                let mut file = fs::File::create(&path)
                    .map_err(|e| RigError::new(format!("cannot spill a blob: {e}")))?;
                io::copy(&mut entry, &mut file)
                    .map_err(|e| RigError::new(format!("cannot spill a blob: {e}")))?;
                state.spilled.insert(digest, path);
            }
        }
        state.resolve(system)?;
    }
    if !state.layout {
        return Err(RigError::new(
            "not a rig image: the archive has no oci-layout",
        ));
    }
    state.resolve(system)?;
    let Some(manifest) = state.manifest.clone() else {
        return Err(state.missing_manifest(system));
    };
    for (digest, path) in std::mem::take(&mut state.spilled) {
        if let Some(layer) = state.layers.get(&digest).cloned() {
            let mut file = fs::File::open(&path)
                .map_err(|e| RigError::new(format!("cannot read a spilled blob: {e}")))?;
            state.deliver(&layer, &mut file, &mut on_layer)?;
        }
        let _ = fs::remove_file(path);
    }
    for layer in &manifest.layers {
        if !state.delivered.contains(&layer.digest) && !present(layer) {
            return Err(RigError::new(format!(
                "the archive is missing the layer for {}",
                layer
                    .annotations
                    .get(crate::oci::manifest::ANNOTATION_STORE_PATH)
                    .map(String::as_str)
                    .unwrap_or(&layer.digest)
            )));
        }
    }
    let config = state
        .small
        .get(&manifest.config.digest)
        .cloned()
        .ok_or_else(|| RigError::new("the archive is missing the image config"))?;
    let card = state
        .card
        .clone()
        .ok_or_else(|| RigError::new("the archive is missing the card"))?;
    Ok(ReadArchive {
        ref_name: state.ref_name.clone(),
        index: state.index.clone().expect("resolved with the manifest"),
        manifest,
        config,
        card,
    })
}

#[derive(Default)]
struct ReadState {
    layout: bool,
    top: Option<ImageIndex>,
    small: HashMap<String, Vec<u8>>,
    spilled: BTreeMap<String, PathBuf>,
    ref_name: Option<String>,
    index: Option<ImageIndex>,
    manifest: Option<ImageManifest>,
    card: Option<Vec<u8>>,
    layers: HashMap<String, Descriptor>,
    delivered: BTreeSet<String>,
}

impl ReadState {
    /// Walk index.json → image index → this system's manifest, and the card,
    /// as far as the blobs read so far allow.
    fn resolve(&mut self, system: &str) -> Result<(), RigError> {
        let Some(top) = &self.top else { return Ok(()) };
        if self.index.is_none() {
            let Some(entry) = top
                .manifests
                .iter()
                .find(|d| d.media_type == INDEX_MEDIA_TYPE)
            else {
                return Err(RigError::new("index.json names no image index"));
            };
            if let Some(bytes) = self.small.get(&entry.digest) {
                self.ref_name = entry.annotations.get(ANNOTATION_REF_NAME).cloned();
                self.index = Some(parse(bytes, "the image index")?);
            }
        }
        if self.card.is_none() {
            let card_manifest = top.manifests.iter().find(|d| {
                d.media_type == MANIFEST_MEDIA_TYPE
                    && d.artifact_type.as_deref() == Some(CARD_ARTIFACT_TYPE)
            });
            if let Some(bytes) = card_manifest.and_then(|d| self.small.get(&d.digest)) {
                let manifest: ImageManifest = parse(bytes, "the card manifest")?;
                if let Some(card) = manifest
                    .layers
                    .first()
                    .and_then(|l| self.small.get(&l.digest))
                {
                    self.card = Some(card.clone());
                }
            }
        }
        if self.manifest.is_none() {
            if let Some(index) = &self.index {
                let Some(entry) = index.for_system(system) else {
                    return Err(self.missing_manifest(system));
                };
                if let Some(bytes) = self.small.get(&entry.digest) {
                    let manifest: ImageManifest = parse(bytes, "the image manifest")?;
                    for layer in &manifest.layers {
                        self.layers.insert(layer.digest.clone(), layer.clone());
                    }
                    self.manifest = Some(manifest);
                }
            }
        }
        Ok(())
    }

    fn missing_manifest(&self, system: &str) -> RigError {
        let systems: Vec<String> = self
            .index
            .iter()
            .flat_map(|index| &index.manifests)
            .filter_map(|d| d.platform.as_ref().and_then(Platform::nix_system))
            .collect();
        if systems.is_empty() {
            RigError::new("the archive has no image manifest")
        } else {
            RigError::new(format!(
                "the archive has no {system} image (it has {}); export it with --system {system}",
                systems.join(", ")
            ))
        }
    }

    fn deliver(
        &mut self,
        layer: &Descriptor,
        input: &mut dyn Read,
        on_layer: &mut impl FnMut(&Descriptor, &mut dyn Read) -> Result<(), RigError>,
    ) -> Result<(), RigError> {
        if !self.delivered.insert(layer.digest.clone()) {
            return io::copy(input, &mut io::sink())
                .map(|_| ())
                .map_err(|e| RigError::new(format!("unreadable archive: {e}")));
        }
        let mut verified = VerifyingReader {
            inner: input,
            hasher: Sha256::new(),
        };
        on_layer(layer, &mut verified)?;
        io::copy(&mut verified, &mut io::sink())
            .map_err(|e| RigError::new(format!("unreadable archive: {e}")))?;
        let got = format!("sha256:{}", hex::encode(verified.hasher.finalize()));
        if got != layer.digest {
            return Err(RigError::new(format!(
                "layer blob {} is corrupt: its bytes hash to {got}",
                layer.digest
            )));
        }
        Ok(())
    }
}

struct VerifyingReader<'a> {
    inner: &'a mut dyn Read,
    hasher: Sha256,
}

impl Read for VerifyingReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.hasher.update(&buf[..n]);
        Ok(n)
    }
}

fn read_verified(input: &mut dyn Read, digest: &str) -> Result<Vec<u8>, RigError> {
    let mut bytes = Vec::new();
    input
        .read_to_end(&mut bytes)
        .map_err(|e| RigError::new(format!("unreadable archive: {e}")))?;
    let got = crate::oci::layer::sha256_digest(&bytes);
    if got != digest {
        return Err(RigError::new(format!(
            "blob {digest} is corrupt: its bytes hash to {got}"
        )));
    }
    Ok(bytes)
}

fn parse<T: serde::de::DeserializeOwned>(bytes: &[u8], what: &str) -> Result<T, RigError> {
    serde_json::from_slice(bytes).map_err(|e| RigError::new(format!("{what} is invalid: {e}")))
}
