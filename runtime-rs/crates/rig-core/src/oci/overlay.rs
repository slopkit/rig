//! Session overlays: the state a session accumulated on top of its base
//! image, which an overlay names by digest but never contains.
//!
//! Two forms carry the same parts:
//!
//! - the **plain parts stream**, a tar of named parts (`overlay.json` first)
//!   that the runtime writes when it exports a session and reads when it
//!   forks one. It only travels over the runtime's authenticated channel;
//! - the **sealed file**, an OCI image layout whose one manifest
//!   (`artifactType` [`OVERLAY_ARTIFACT_TYPE`]) lists every part as an
//!   age-encrypted blob. Only the manifest is plaintext: part names and
//!   sizes, the base digest, the recipients' fingerprints, and the store
//!   paths of the store-path parts, so an import skips what it has.
//!
//! The CLI seals and unseals; the runtime never holds the user's keys.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::core::error::RigError;
use crate::oci::archive::{append_bytes, blob_name, EMPTY_MEDIA_TYPE};
use crate::oci::layer::{base_header, store_path_base, HashingWriter};
use crate::oci::manifest::{
    parse_json, store_path_layer, Descriptor, ImageManifest, StorePathInfo, INDEX_MEDIA_TYPE,
    MANIFEST_MEDIA_TYPE,
};

pub const OVERLAY_ARTIFACT_TYPE: &str = "application/vnd.slopkit.rig.overlay.v1";
pub const PART_MEDIA_TYPE: &str = "application/vnd.slopkit.rig.overlay.part.v1+age";
pub const ANNOTATION_PART: &str = "org.slopkit.rig.part";
pub const ANNOTATION_PART_SIZE: &str = "org.slopkit.rig.part.size";
pub const ANNOTATION_RECIPIENTS: &str = "org.slopkit.rig.recipients";
pub const ANNOTATION_BASE: &str = "org.slopkit.rig.base";

pub const PART_RECORD: &str = "overlay.json";
pub const PART_HOME: &str = "home.tar.zst";
pub const PART_TRANSCRIPT: &str = "transcript.ndjson.zst";
pub const PART_LOGS: &str = "logs.ndjson.zst";
pub const PART_SECRETS: &str = "secrets.json";
pub const PART_WORKDIR: &str = "workdir.tar.zst";
const OCI_LAYOUT: &[u8] = br#"{"imageLayoutVersion":"1.0.0"}"#;
const RECORD_LIMIT: u64 = 16 * 1024 * 1024;

/// `overlay.json`: what the importing runtime needs besides the files.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayRecord {
    pub version: u32,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The image ref the session was created from.
    pub agent: String,
    /// The base image's manifest digest for the exporting host's system.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_digest: Option<String>,
    pub system: String,
    pub backend: String,
    pub guest_workdir: String,
    /// The original workdir spec (`clone` keeps its origin).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workdir: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_turn: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<serde_json::Value>,
    /// `$HOME` paths the session deleted relative to the base home.
    #[serde(default)]
    pub deleted: Vec<String>,
    /// Store paths the session added (its `/nix` upper), one part each.
    #[serde(default)]
    pub store_paths: Vec<OverlayStorePath>,
    pub rig_version: String,
    pub exported_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayStorePath {
    pub store_path: String,
    pub nar_hash: String,
    pub nar_size: u64,
    #[serde(default)]
    pub references: Vec<String>,
}

impl From<&OverlayStorePath> for StorePathInfo {
    fn from(p: &OverlayStorePath) -> Self {
        StorePathInfo {
            store_path: p.store_path.clone(),
            nar_hash: p.nar_hash.clone(),
            nar_size: p.nar_size,
            references: p.references.clone(),
        }
    }
}

/// The part name of a store path: `store/<hash>-<name>.tar.zst`.
pub fn store_part(store_path: &str) -> Result<String, RigError> {
    let base =
        store_path_base(store_path).map_err(|e| RigError::new(format!("{store_path}: {e}")))?;
    Ok(format!("store/{base}.tar.zst"))
}

/// Part names are a fixed set plus store parts; anything else is refused,
/// so a part name never becomes a path outside where it is meant to go.
pub fn check_part_name(name: &str) -> Result<(), RigError> {
    let fixed = [
        PART_RECORD,
        PART_HOME,
        PART_TRANSCRIPT,
        PART_LOGS,
        PART_SECRETS,
        PART_WORKDIR,
    ];
    if fixed.contains(&name) {
        return Ok(());
    }
    if let Some(base) = name
        .strip_prefix("store/")
        .and_then(|rest| rest.strip_suffix(".tar.zst"))
    {
        if !base.is_empty()
            && !base.starts_with('.')
            && base
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+-._?=".contains(&b))
        {
            return Ok(());
        }
    }
    Err(RigError::new(format!("unknown overlay part '{name}'")))
}

/// Writes the plain parts stream.
pub struct PartsWriter<W: Write> {
    tar: tar::Builder<W>,
    wrote_record: bool,
}

impl<W: Write> PartsWriter<W> {
    pub fn new(out: W) -> Self {
        Self {
            tar: tar::Builder::new(out),
            wrote_record: false,
        }
    }

    pub fn record(&mut self, record: &OverlayRecord) -> Result<(), RigError> {
        let bytes = serde_json::to_vec_pretty(record)
            .map_err(|e| RigError::new(format!("cannot encode overlay.json: {e}")))?;
        append_bytes(&mut self.tar, PART_RECORD, &bytes).map_err(write_err)?;
        self.wrote_record = true;
        Ok(())
    }

    pub fn bytes(&mut self, name: &str, bytes: &[u8]) -> Result<(), RigError> {
        self.check(name)?;
        append_bytes(&mut self.tar, name, bytes).map_err(write_err)
    }

    pub fn file(&mut self, name: &str, path: &Path) -> Result<(), RigError> {
        self.check(name)?;
        let file = fs::File::open(path)
            .map_err(|e| RigError::new(format!("cannot read {}: {e}", path.display())))?;
        let size = file
            .metadata()
            .map_err(|e| RigError::new(format!("cannot read {}: {e}", path.display())))?
            .len();
        let mut header = base_header(tar::EntryType::Regular, 0o444);
        header.set_size(size);
        self.tar
            .append_data(&mut header, name, BufReader::new(file))
            .map_err(write_err)
    }

    pub fn finish(self) -> Result<W, RigError> {
        self.tar.into_inner().map_err(write_err)
    }

    fn check(&self, name: &str) -> Result<(), RigError> {
        if !self.wrote_record {
            return Err(RigError::new("overlay.json must be the first part"));
        }
        check_part_name(name)
    }
}

fn write_err(e: io::Error) -> RigError {
    RigError::new(format!("cannot write the overlay: {e}"))
}

/// Read the plain parts stream: `overlay.json`, then every other part in
/// order.
pub fn read_parts<R: Read>(
    input: R,
    mut on_part: impl FnMut(&OverlayRecord, &str, &mut dyn Read) -> Result<(), RigError>,
) -> Result<OverlayRecord, RigError> {
    let mut archive = tar::Archive::new(input);
    let mut record: Option<OverlayRecord> = None;
    for entry in archive
        .entries()
        .map_err(|e| RigError::new(format!("the overlay is not a tar stream: {e}")))?
    {
        let mut entry = entry.map_err(|e| RigError::new(format!("unreadable overlay: {e}")))?;
        let name = entry
            .path()
            .map_err(|e| RigError::new(format!("unreadable overlay part: {e}")))?
            .to_string_lossy()
            .into_owned();
        check_part_name(&name)?;
        match &record {
            None if name == PART_RECORD => {
                let mut bytes = Vec::new();
                (&mut entry)
                    .take(RECORD_LIMIT)
                    .read_to_end(&mut bytes)
                    .map_err(|e| RigError::new(format!("unreadable overlay.json: {e}")))?;
                let parsed: OverlayRecord = parse_json(&bytes, "overlay.json")?;
                if parsed.version != 1 {
                    return Err(RigError::new(format!(
                        "overlay version {} is not supported; update rig",
                        parsed.version
                    )));
                }
                record = Some(parsed);
            }
            None => {
                return Err(RigError::new(
                    "the overlay does not start with overlay.json",
                ))
            }
            Some(record) => on_part(record, &name, &mut entry)?,
        }
    }
    record.ok_or_else(|| RigError::new("the overlay is empty"))
}

/// What [`seal`] wrote.
#[derive(Debug, Clone)]
pub struct Sealed {
    pub record: OverlayRecord,
    pub manifest_digest: String,
    pub parts: usize,
    pub bytes: u64,
}

/// Encrypt a plain parts stream to `recipients` and write the sealed file to
/// `out`. Each part is encrypted into `staging` first (a tar entry needs its
/// size before its bytes), then the layout is written with its JSON first.
pub fn seal<R: Read>(
    parts: R,
    recipients: &[keys::Recipient],
    staging: &Path,
    out: &Path,
) -> Result<Sealed, RigError> {
    if recipients.is_empty() {
        return Err(RigError::new(
            "no recipients: add an SSH key to ~/.ssh or pass --to",
        ));
    }
    fs::create_dir_all(staging)
        .map_err(|e| RigError::new(format!("cannot create {}: {e}", staging.display())))?;
    let result = seal_into(parts, recipients, staging, out);
    let _ = fs::remove_dir_all(staging);
    result
}

fn seal_into<R: Read>(
    parts: R,
    recipients: &[keys::Recipient],
    staging: &Path,
    out: &Path,
) -> Result<Sealed, RigError> {
    let mut layers: Vec<(Descriptor, PathBuf)> = Vec::new();
    let record = read_parts(parts, |record, name, reader| {
        let staged = staging.join(format!("{}", layers.len() + 1));
        let (digest, size, plain) = encrypt_to(recipients, reader, &staged)?;
        let mut descriptor = match name.strip_prefix("store/") {
            Some(_) => {
                let info = record
                    .store_paths
                    .iter()
                    .find(|p| store_part(&p.store_path).ok().as_deref() == Some(name))
                    .ok_or_else(|| RigError::new(format!("{name} is not in overlay.json")))?;
                store_path_layer(&digest, size, &info.into())
            }
            None => Descriptor {
                media_type: PART_MEDIA_TYPE.into(),
                digest: digest.clone(),
                size,
                artifact_type: None,
                platform: None,
                annotations: BTreeMap::new(),
            },
        };
        descriptor.media_type = PART_MEDIA_TYPE.into();
        descriptor
            .annotations
            .insert(ANNOTATION_PART.into(), name.to_string());
        descriptor
            .annotations
            .insert(ANNOTATION_PART_SIZE.into(), plain.to_string());
        layers.push((descriptor, staged));
        Ok(())
    })?;
    // overlay.json itself is a part too, sealed like the others.
    let record_bytes = serde_json::to_vec_pretty(&record)
        .map_err(|e| RigError::new(format!("cannot encode overlay.json: {e}")))?;
    let staged = staging.join("0");
    let (digest, size, plain) = encrypt_to(recipients, &mut record_bytes.as_slice(), &staged)?;
    let mut annotations = BTreeMap::new();
    annotations.insert(ANNOTATION_PART.to_string(), PART_RECORD.to_string());
    annotations.insert(ANNOTATION_PART_SIZE.to_string(), plain.to_string());
    layers.insert(
        0,
        (
            Descriptor {
                media_type: PART_MEDIA_TYPE.into(),
                digest,
                size,
                artifact_type: None,
                platform: None,
                annotations,
            },
            staged,
        ),
    );

    let mut annotations = BTreeMap::new();
    annotations.insert(
        ANNOTATION_RECIPIENTS.to_string(),
        recipients
            .iter()
            .map(|r| r.fingerprint.clone())
            .collect::<Vec<_>>()
            .join(" "),
    );
    if let Some(digest) = &record.image_digest {
        annotations.insert(ANNOTATION_BASE.to_string(), digest.clone());
    }
    // Built field by field, not with `ImageManifest::new`: parts keep their
    // order, so `overlay.json` is the first one an unseal streams.
    let manifest = ImageManifest {
        schema_version: 2,
        media_type: MANIFEST_MEDIA_TYPE.to_string(),
        artifact_type: Some(OVERLAY_ARTIFACT_TYPE.to_string()),
        config: Descriptor::of(EMPTY_MEDIA_TYPE, b"{}"),
        layers: layers.iter().map(|(d, _)| d.clone()).collect(),
        subject: None,
        annotations,
    };
    let manifest_bytes = manifest.to_bytes();
    // No ref name: a session's name is as private as its contents.
    let manifest_descriptor = manifest.descriptor();
    let index = serde_json::json!({
        "schemaVersion": 2,
        "mediaType": INDEX_MEDIA_TYPE,
        "manifests": [manifest_descriptor],
    });
    let index_bytes = serde_json::to_vec(&index).expect("json");

    let partial = {
        let mut name = out.file_name().unwrap_or_default().to_os_string();
        name.push(".partial");
        out.with_file_name(name)
    };
    let write = || -> io::Result<u64> {
        let file = fs::File::create(&partial)?;
        let mut tar = tar::Builder::new(HashingWriter::new(BufWriter::new(file)));
        append_bytes(&mut tar, "oci-layout", OCI_LAYOUT)?;
        append_bytes(&mut tar, "index.json", &index_bytes)?;
        append_bytes(
            &mut tar,
            &blob_name(&manifest_descriptor.digest),
            &manifest_bytes,
        )?;
        append_bytes(&mut tar, &blob_name(&manifest.config.digest), b"{}")?;
        for (descriptor, staged) in &layers {
            let mut header = base_header(tar::EntryType::Regular, 0o444);
            header.set_size(descriptor.size);
            let file = fs::File::open(staged)?;
            tar.append_data(
                &mut header,
                blob_name(&descriptor.digest),
                BufReader::new(file),
            )?;
            fs::remove_file(staged)?;
        }
        let (mut writer, _, size) = tar.into_inner()?.finish();
        writer.flush()?;
        Ok(size)
    };
    let bytes = match write() {
        Ok(bytes) => bytes,
        Err(e) => {
            let _ = fs::remove_file(&partial);
            return Err(RigError::new(format!(
                "cannot write {}: {e}",
                out.display()
            )));
        }
    };
    fs::rename(&partial, out)
        .map_err(|e| RigError::new(format!("cannot write {}: {e}", out.display())))?;
    Ok(Sealed {
        record,
        manifest_digest: manifest_descriptor.digest,
        parts: layers.len(),
        bytes,
    })
}

/// Encrypt `reader` into `path`; returns the ciphertext digest and size and
/// the plaintext size.
fn encrypt_to(
    recipients: &[keys::Recipient],
    reader: &mut dyn Read,
    path: &Path,
) -> Result<(String, u64, u64), RigError> {
    let failed = |e: &dyn std::fmt::Display| RigError::new(format!("cannot encrypt a part: {e}"));
    let file = fs::File::create(path).map_err(|e| failed(&e))?;
    let encryptor = age::Encryptor::with_recipients(recipients.iter().map(|r| r.as_age()))
        .map_err(|e| failed(&e))?;
    let mut stream = encryptor
        .wrap_output(HashingWriter::new(BufWriter::new(file)))
        .map_err(|e| failed(&e))?;
    let plain = io::copy(reader, &mut stream).map_err(|e| failed(&e))?;
    let (mut writer, digest, size) = stream.finish().map_err(|e| failed(&e))?.finish();
    writer.flush().map_err(|e| failed(&e))?;
    Ok((digest, size, plain))
}

/// What a pull says about an overlay at an image ref: the runtime cannot
/// decrypt it, and `rig run` recognizes the phrase and takes the overlay path.
pub const OVERLAY_REF_MARKER: &str = "is an encrypted session overlay";

/// Download a pushed overlay into a sealed file at `out`, laid out exactly as
/// `seal` writes one, so `unseal` and `peek_manifest` read it unchanged.
pub fn fetch(reference: &crate::oci::distribution::OciRef, out: &Path) -> Result<(), RigError> {
    let registry = crate::oci::distribution::Registry::new(reference, false)?;
    let blobs = {
        let mut name = out.file_name().unwrap_or_default().to_os_string();
        name.push(".blobs");
        out.with_file_name(name)
    };
    fs::create_dir_all(&blobs)
        .map_err(|e| RigError::new(format!("cannot create {}: {e}", blobs.display())))?;
    let result = crate::core::async_rt::block_on(async {
        let Some((_, manifest_bytes)) = registry.get_manifest(&reference.reference()).await? else {
            return Err(RigError::new(format!("{reference} does not exist")));
        };
        let manifest: ImageManifest =
            parse_json(&manifest_bytes, &format!("{reference}: the manifest"))?;
        if manifest.artifact_type.as_deref() != Some(OVERLAY_ARTIFACT_TYPE) {
            return Err(RigError::new(format!(
                "{reference} is not a session overlay"
            )));
        }
        for layer in &manifest.layers {
            let path = blobs.join(layer.digest.trim_start_matches("sha256:"));
            registry.get_blob_to(&layer.digest, &path).await?;
        }
        Ok((manifest, manifest_bytes))
    });
    let written = result.and_then(|(manifest, manifest_bytes)| {
        let mut descriptor = Descriptor::of(MANIFEST_MEDIA_TYPE, &manifest_bytes);
        descriptor.artifact_type = manifest.artifact_type.clone();
        let index = serde_json::json!({
            "schemaVersion": 2,
            "mediaType": INDEX_MEDIA_TYPE,
            "manifests": [descriptor],
        });
        let index_bytes = serde_json::to_vec(&index).expect("json");
        let write = || -> io::Result<()> {
            let file = fs::File::create(out)?;
            let mut tar = tar::Builder::new(BufWriter::new(file));
            append_bytes(&mut tar, "oci-layout", OCI_LAYOUT)?;
            append_bytes(&mut tar, "index.json", &index_bytes)?;
            append_bytes(&mut tar, &blob_name(&descriptor.digest), &manifest_bytes)?;
            append_bytes(&mut tar, &blob_name(&manifest.config.digest), b"{}")?;
            for layer in &manifest.layers {
                let path = blobs.join(layer.digest.trim_start_matches("sha256:"));
                let mut header = base_header(tar::EntryType::Regular, 0o444);
                header.set_size(layer.size);
                tar.append_data(
                    &mut header,
                    blob_name(&layer.digest),
                    BufReader::new(fs::File::open(&path)?),
                )?;
            }
            tar.into_inner()?.flush()
        };
        write().map_err(|e| RigError::new(format!("cannot write {}: {e}", out.display())))
    });
    let _ = fs::remove_dir_all(&blobs);
    if written.is_err() {
        let _ = fs::remove_file(out);
    }
    written
}

/// The manifest at the top of a sealed file, read without a key.
pub fn peek_manifest(path: &Path) -> Result<Option<ImageManifest>, RigError> {
    let file = fs::File::open(path)
        .map_err(|e| RigError::new(format!("cannot open {}: {e}", path.display())))?;
    let mut archive = tar::Archive::new(BufReader::new(file));
    let mut manifest_digest: Option<String> = None;
    for entry in archive
        .entries()
        .map_err(|e| RigError::new(format!("{} is not a tar archive: {e}", path.display())))?
    {
        let mut entry = entry.map_err(|e| RigError::new(format!("unreadable archive: {e}")))?;
        let name = entry
            .path()
            .map_err(|e| RigError::new(format!("unreadable archive: {e}")))?
            .to_string_lossy()
            .into_owned();
        if name == "index.json" {
            let mut bytes = Vec::new();
            (&mut entry)
                .take(RECORD_LIMIT)
                .read_to_end(&mut bytes)
                .map_err(|e| RigError::new(format!("unreadable index.json: {e}")))?;
            let index: serde_json::Value = parse_json(&bytes, "index.json")?;
            let overlay = index["manifests"].as_array().and_then(|m| {
                m.iter()
                    .find(|d| d["artifactType"] == OVERLAY_ARTIFACT_TYPE)
                    .and_then(|d| d["digest"].as_str().map(str::to_string))
            });
            match overlay {
                Some(digest) => manifest_digest = Some(digest),
                None => return Ok(None),
            }
        } else if let Some(digest) = &manifest_digest {
            if name == blob_name(digest) {
                let mut bytes = Vec::new();
                (&mut entry)
                    .take(RECORD_LIMIT)
                    .read_to_end(&mut bytes)
                    .map_err(|e| RigError::new(format!("unreadable manifest: {e}")))?;
                if crate::oci::layer::sha256_digest(&bytes) != *digest {
                    return Err(RigError::new(
                        "the overlay manifest does not match its digest",
                    ));
                }
                return parse_json::<ImageManifest>(&bytes, "the overlay manifest").map(Some);
            }
        }
    }
    Ok(None)
}

/// Whether any of `identities` opens the overlay at `path`. Reads only the
/// first part's age header, so the answer costs one small read.
pub fn can_open(
    path: &Path,
    identities: &[Box<dyn age::Identity + Send + Sync>],
) -> Result<bool, RigError> {
    let manifest = peek_manifest(path)?
        .ok_or_else(|| RigError::new(format!("{} is not a session overlay", path.display())))?;
    let Some(first) = manifest.layers.first() else {
        return Ok(false);
    };
    let wanted = blob_name(&first.digest);
    let file = fs::File::open(path)
        .map_err(|e| RigError::new(format!("cannot open {}: {e}", path.display())))?;
    let mut archive = tar::Archive::new(BufReader::new(file));
    for entry in archive
        .entries()
        .map_err(|e| RigError::new(format!("unreadable overlay: {e}")))?
    {
        let entry = entry.map_err(|e| RigError::new(format!("unreadable overlay: {e}")))?;
        let name = entry
            .path()
            .map_err(|e| RigError::new(format!("unreadable overlay: {e}")))?
            .to_string_lossy()
            .into_owned();
        if name != wanted {
            continue;
        }
        let decryptor = age::Decryptor::new_buffered(BufReader::new(entry))
            .map_err(|e| RigError::new(format!("the overlay is not age-encrypted: {e}")))?;
        return match decryptor.decrypt(identities.iter().map(|i| i.as_ref() as &dyn age::Identity))
        {
            Ok(_) => Ok(true),
            Err(age::DecryptError::NoMatchingKeys) => Ok(false),
            Err(e) => Err(RigError::new(format!("cannot open the overlay: {e}"))),
        };
    }
    Ok(false)
}

/// Whether `path` is a sealed overlay (else an image archive or neither).
pub fn is_overlay_file(path: &Path) -> Result<bool, RigError> {
    peek_manifest(path).map(|m| m.is_some())
}

/// Decrypt a sealed file into the plain parts stream on `out`. Every part's
/// ciphertext is checked against its digest and its plaintext against its
/// recorded size.
pub fn unseal<W: Write>(
    path: &Path,
    identities: &[Box<dyn age::Identity + Send + Sync>],
    out: W,
) -> Result<(OverlayRecord, W), RigError> {
    let manifest = peek_manifest(path)?
        .ok_or_else(|| RigError::new(format!("{} is not a session overlay", path.display())))?;
    let by_blob: BTreeMap<String, &Descriptor> = manifest
        .layers
        .iter()
        .map(|d| (blob_name(&d.digest), d))
        .collect();
    let file = fs::File::open(path)
        .map_err(|e| RigError::new(format!("cannot open {}: {e}", path.display())))?;
    let mut archive = tar::Archive::new(BufReader::new(file));
    let mut tar = tar::Builder::new(out);
    let mut record: Option<OverlayRecord> = None;
    let mut seen = 0usize;
    for entry in archive
        .entries()
        .map_err(|e| RigError::new(format!("unreadable overlay: {e}")))?
    {
        let mut entry = entry.map_err(|e| RigError::new(format!("unreadable overlay: {e}")))?;
        let name = entry
            .path()
            .map_err(|e| RigError::new(format!("unreadable overlay: {e}")))?
            .to_string_lossy()
            .into_owned();
        let Some(descriptor) = by_blob.get(&name) else {
            continue;
        };
        let part = descriptor
            .annotations
            .get(ANNOTATION_PART)
            .ok_or_else(|| RigError::new(format!("blob {} names no part", descriptor.digest)))?
            .clone();
        check_part_name(&part)?;
        let plain_size: u64 = descriptor
            .annotations
            .get(ANNOTATION_PART_SIZE)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| RigError::new(format!("part {part} has no size")))?;
        let hasher = std::cell::RefCell::new(<sha2::Sha256 as sha2::Digest>::new());
        {
            let hashed = HashingReader {
                inner: &mut entry,
                hasher: &hasher,
            };
            let decryptor = age::Decryptor::new_buffered(BufReader::new(hashed))
                .map_err(|e| RigError::new(format!("part {part} is not age-encrypted: {e}")))?;
            let mut reader = decryptor
                .decrypt(identities.iter().map(|i| i.as_ref() as &dyn age::Identity))
                .map_err(|e| match e {
                    age::DecryptError::NoMatchingKeys => RigError::new(format!(
                        "{} is not encrypted to any of your keys (it lists {}); \
                     ask its sender to add one with --to, or set RIG_AGE_IDENTITY",
                        path.display(),
                        manifest
                            .annotations
                            .get(ANNOTATION_RECIPIENTS)
                            .map(String::as_str)
                            .unwrap_or("no recipients")
                    )),
                    other => RigError::new(format!("cannot decrypt part {part}: {other}")),
                })?;
            if part == PART_RECORD {
                let mut bytes = Vec::new();
                (&mut reader)
                    .take(RECORD_LIMIT)
                    .read_to_end(&mut bytes)
                    .map_err(|e| RigError::new(format!("cannot decrypt overlay.json: {e}")))?;
                let parsed: OverlayRecord = parse_json(&bytes, "overlay.json")?;
                append_bytes(&mut tar, PART_RECORD, &bytes).map_err(write_err)?;
                record = Some(parsed);
            } else {
                if record.is_none() {
                    return Err(RigError::new(
                        "the overlay does not start with overlay.json",
                    ));
                }
                let mut header = base_header(tar::EntryType::Regular, 0o444);
                header.set_size(plain_size);
                let mut counted = CountingReader {
                    inner: &mut reader,
                    count: 0,
                };
                tar.append_data(&mut header, &part, &mut counted)
                    .map_err(|e| RigError::new(format!("cannot decrypt part {part}: {e}")))?;
                if counted.count != plain_size {
                    return Err(RigError::new(format!(
                        "part {part} decrypted to {} bytes, not {plain_size}",
                        counted.count
                    )));
                }
            }
        }
        // Whatever the decryptor left unread still counts toward the digest.
        let mut rest = HashingReader {
            inner: &mut entry,
            hasher: &hasher,
        };
        io::copy(&mut rest, &mut io::sink())
            .map_err(|e| RigError::new(format!("unreadable part {part}: {e}")))?;
        let digest = crate::core::digest::sha256_finalize(hasher.into_inner());
        if digest != descriptor.digest {
            return Err(RigError::new(format!(
                "part {part} does not match its digest; the file is damaged"
            )));
        }
        seen += 1;
    }
    if seen != manifest.layers.len() {
        return Err(RigError::new(format!(
            "{} is truncated: {seen} of {} parts",
            path.display(),
            manifest.layers.len()
        )));
    }
    let record = record.ok_or_else(|| RigError::new("the overlay has no overlay.json"))?;
    let out = tar.into_inner().map_err(write_err)?;
    Ok((record, out))
}

/// Hashes what passes through into a hasher it shares, so the digest
/// survives the reader being consumed by the decryptor.
struct HashingReader<'a, R: Read> {
    inner: &'a mut R,
    hasher: &'a std::cell::RefCell<sha2::Sha256>,
}

impl<R: Read> Read for HashingReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        sha2::Digest::update(&mut *self.hasher.borrow_mut(), &buf[..n]);
        Ok(n)
    }
}

struct CountingReader<'a, R: Read + ?Sized> {
    inner: &'a mut R,
    count: u64,
}

impl<R: Read + ?Sized> Read for CountingReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.count += n as u64;
        Ok(n)
    }
}

/// Who an overlay is encrypted to, and the keys that open it.
pub mod keys {
    use std::fs;
    use std::io::BufReader;
    use std::path::{Path, PathBuf};
    use std::str::FromStr;

    use crate::core::error::RigError;

    /// One recipient: its key and a short fingerprint for the manifest.
    pub struct Recipient {
        pub line: String,
        pub fingerprint: String,
        key: Box<dyn age::Recipient + Send + Sync>,
    }

    impl Recipient {
        pub fn parse(line: &str) -> Result<Self, RigError> {
            let line = line.trim();
            let key: Box<dyn age::Recipient + Send + Sync> = if line.starts_with("age1") {
                Box::new(
                    age::x25519::Recipient::from_str(line)
                        .map_err(|e| RigError::new(format!("invalid age recipient: {e}")))?,
                )
            } else if line.starts_with("ssh-ed25519 ") || line.starts_with("ssh-rsa ") {
                Box::new(
                    age::ssh::Recipient::from_str(line)
                        .map_err(|e| RigError::new(format!("invalid SSH recipient: {e:?}")))?,
                )
            } else {
                return Err(RigError::new(format!(
                    "'{}' is not a recipient: use ssh-ed25519 …, ssh-rsa …, age1…, github:<user>, or gitlab:<user>",
                    short(line)
                )));
            };
            // The key without its comment: two copies of one key match.
            let canonical: Vec<&str> = line.split_whitespace().take(2).collect();
            let digest = crate::oci::layer::sha256_digest(canonical.join(" ").as_bytes());
            Ok(Self {
                fingerprint: format!(
                    "{}:{}",
                    if line.starts_with("age1") {
                        "age"
                    } else {
                        canonical[0]
                    },
                    &digest.trim_start_matches("sha256:")[..16]
                ),
                line: line.to_string(),
                key,
            })
        }

        pub(crate) fn as_age(&self) -> &dyn age::Recipient {
            self.key.as_ref()
        }
    }

    fn short(line: &str) -> String {
        line.chars().take(40).collect()
    }

    /// The user's own SSH public keys (`~/.ssh/*.pub` that age can use).
    pub fn own_recipients() -> Vec<Recipient> {
        let Some(dir) = ssh_dir() else {
            return Vec::new();
        };
        let mut found: Vec<Recipient> = Vec::new();
        let mut entries: Vec<PathBuf> = fs::read_dir(&dir)
            .map(|rd| rd.filter_map(|e| e.ok().map(|e| e.path())).collect())
            .unwrap_or_default();
        entries.sort();
        for path in entries {
            if path.extension().and_then(|e| e.to_str()) != Some("pub") {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            for line in text.lines() {
                if let Ok(recipient) = Recipient::parse(line) {
                    if !found.iter().any(|r| r.fingerprint == recipient.fingerprint) {
                        found.push(recipient);
                    }
                }
            }
        }
        found
    }

    /// The user's keys plus `extra` (`--to` values).
    pub fn recipients(extra: &[String], include_own: bool) -> Result<Vec<Recipient>, RigError> {
        let mut all = if include_own {
            own_recipients()
        } else {
            Vec::new()
        };
        for spec in extra {
            for line in expand(spec)? {
                let recipient = Recipient::parse(&line)?;
                if !all.iter().any(|r| r.fingerprint == recipient.fingerprint) {
                    all.push(recipient);
                }
            }
        }
        Ok(all)
    }

    /// A `--to` value as public key lines: `github:` and `gitlab:` users'
    /// published keys are fetched.
    fn expand(spec: &str) -> Result<Vec<String>, RigError> {
        let spec = spec.trim();
        let (url, who) = if let Some(user) = spec.strip_prefix("github:") {
            (format!("https://github.com/{user}.keys"), spec)
        } else if let Some(user) = spec.strip_prefix("gitlab:") {
            (format!("https://gitlab.com/{user}.keys"), spec)
        } else if spec.starts_with("did:key:") {
            return Ok(vec![crate::runner::did_ssh_public_key(spec)?]);
        } else if spec.starts_with('@') {
            // The CLI resolves `@runner` through its runner book first.
            return Err(RigError::new(format!(
                "--to {spec}: no runner by that name; add it with `rig runner add`"
            )));
        } else {
            return Ok(vec![spec.to_string()]);
        };
        let user = who.split_once(':').map(|(_, u)| u).unwrap_or_default();
        if user.is_empty()
            || !user
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        {
            return Err(RigError::new(format!("--to {spec}: invalid user name")));
        }
        let body = crate::core::async_rt::block_on(async {
            let client = crate::core::http::redirecting_client(std::time::Duration::from_secs(20))?;
            let response = client
                .get(&url)
                .send()
                .await
                .map_err(|e| RigError::new(format!("--to {spec}: {e}")))?;
            if !response.status().is_success() {
                return Err(RigError::new(format!(
                    "--to {spec}: {url} answered {}",
                    response.status()
                )));
            }
            response
                .text()
                .await
                .map_err(|e| RigError::new(format!("--to {spec}: {e}")))
        })?;
        let lines: Vec<String> = body
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("ssh-ed25519 ") || l.starts_with("ssh-rsa "))
            .map(str::to_string)
            .collect();
        if lines.is_empty() {
            return Err(RigError::new(format!(
                "--to {spec}: {url} lists no ssh-ed25519 or ssh-rsa key"
            )));
        }
        Ok(lines)
    }

    /// Keys that may open an overlay: the files in `RIG_AGE_IDENTITY`
    /// (age identity files or SSH private keys, `:`-separated), then
    /// `~/.ssh/id_ed25519` and `~/.ssh/id_rsa`. A passphrase-protected SSH
    /// key asks for its passphrase only when it is the one that matches.
    pub fn identities() -> Result<Vec<Box<dyn age::Identity + Send + Sync>>, RigError> {
        let mut paths: Vec<PathBuf> = crate::core::env::var("RIG_AGE_IDENTITY")
            .unwrap_or_default()
            .split(':')
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .collect();
        let explicit = paths.len();
        if let Some(dir) = ssh_dir() {
            paths.push(dir.join("id_ed25519"));
            paths.push(dir.join("id_rsa"));
        }
        let mut found: Vec<Box<dyn age::Identity + Send + Sync>> = Vec::new();
        for (i, path) in paths.iter().enumerate() {
            if !path.is_file() {
                if i < explicit {
                    return Err(RigError::new(format!(
                        "RIG_AGE_IDENTITY names {}, which does not exist",
                        path.display()
                    )));
                }
                continue;
            }
            found.extend(load(path)?);
        }
        if found.is_empty() {
            return Err(RigError::new(
                "no key to decrypt with: no ~/.ssh/id_ed25519 or ~/.ssh/id_rsa, and RIG_AGE_IDENTITY is unset",
            ));
        }
        Ok(found)
    }

    fn load(path: &Path) -> Result<Vec<Box<dyn age::Identity + Send + Sync>>, RigError> {
        let text = fs::read_to_string(path)
            .map_err(|e| RigError::new(format!("cannot read {}: {e}", path.display())))?;
        if text.contains("AGE-SECRET-KEY-") {
            return age::IdentityFile::from_buffer(BufReader::new(text.as_bytes()))
                .and_then(|file| {
                    file.into_identities()
                        .map_err(|e| std::io::Error::other(e.to_string()))
                })
                .map_err(|e| RigError::new(format!("{}: {e}", path.display())));
        }
        let identity = age::ssh::Identity::from_buffer(
            BufReader::new(text.as_bytes()),
            Some(path.display().to_string()),
        )
        .map_err(|e| RigError::new(format!("{}: {e}", path.display())))?;
        Ok(match identity {
            age::ssh::Identity::Unsupported(_) => Vec::new(),
            identity => vec![Box::new(identity.with_callbacks(Prompt))],
        })
    }

    fn ssh_dir() -> Option<PathBuf> {
        crate::core::env::var_os("HOME").map(|h| PathBuf::from(h).join(".ssh"))
    }

    /// Asks for an SSH key's passphrase on the terminal.
    #[derive(Clone, Copy)]
    struct Prompt;

    impl age::Callbacks for Prompt {
        fn display_message(&self, message: &str) {
            eprintln!("{message}");
        }

        fn confirm(&self, _: &str, _: &str, _: Option<&str>) -> Option<bool> {
            None
        }

        fn request_public_string(&self, _: &str) -> Option<String> {
            None
        }

        fn request_passphrase(&self, description: &str) -> Option<age::secrecy::SecretString> {
            rpassword::prompt_password(format!("{description}: "))
                .ok()
                .map(age::secrecy::SecretString::from)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALICE: &str =
        "AGE-SECRET-KEY-1GQ9778VQXMMJVE8SK7J6VT8UJ4HDQAJUVSFCWCM02D8GEWQ72PVQ2Y5J33";

    fn alice() -> (keys::Recipient, Box<dyn age::Identity + Send + Sync>) {
        let identity = age::x25519::Identity::from_str(ALICE).unwrap();
        let recipient = keys::Recipient::parse(&identity.to_public().to_string()).unwrap();
        (recipient, Box::new(identity))
    }
    use std::str::FromStr;

    fn record() -> OverlayRecord {
        OverlayRecord {
            version: 1,
            session_id: "s1".into(),
            name: Some("review-42".into()),
            agent: "repo.slopkit.dev/deepwriter:latest".into(),
            image_digest: Some(format!("sha256:{}", "b".repeat(64))),
            system: "x86_64-linux".into(),
            backend: "nix".into(),
            guest_workdir: "/home/agent/workdir".into(),
            store_paths: vec![OverlayStorePath {
                store_path: "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-hello".into(),
                nar_hash: "sha256-AAAA".into(),
                nar_size: 3,
                references: vec![],
            }],
            rig_version: "0.5.0".into(),
            exported_at: "2026-11-29T00:00:00Z".into(),
            ..Default::default()
        }
    }

    fn parts() -> Vec<u8> {
        let mut writer = PartsWriter::new(Vec::new());
        writer.record(&record()).unwrap();
        writer
            .bytes(PART_SECRETS, br#"{"env":{"TOKEN":"hunter2"}}"#)
            .unwrap();
        writer.bytes(PART_HOME, &[7u8; 200_000]).unwrap();
        writer
            .bytes(
                "store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-hello.tar.zst",
                b"nar",
            )
            .unwrap();
        writer.finish().unwrap()
    }

    #[test]
    fn a_sealed_overlay_opens_with_the_key_and_reads_nothing_without_it() {
        let dir = std::env::temp_dir().join(format!("rig-overlay-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (recipient, identity) = alice();
        let file = dir.join("s.rig");
        let sealed = seal(
            parts().as_slice(),
            &[recipient],
            &dir.join("staging"),
            &file,
        )
        .unwrap();
        assert_eq!(sealed.parts, 4);

        // Nothing in the file is readable without the key. Each needle is long
        // enough not to turn up in 200 KB of ciphertext by chance.
        let bytes = fs::read(&file).unwrap();
        let plain = parts();
        let holds = |bytes: &[u8], needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
        for secret in [
            &b"hunter2"[..],
            b"review-42",
            b"deepwriter",
            b"\"sessionId\": \"s1\"",
        ] {
            assert!(
                holds(&plain, secret),
                "{} is not in the overlay at all",
                String::from_utf8_lossy(secret)
            );
            assert!(
                !holds(&bytes, secret),
                "{} leaked",
                String::from_utf8_lossy(secret)
            );
        }
        assert!(is_overlay_file(&file).unwrap());
        let manifest = peek_manifest(&file).unwrap().unwrap();
        assert_eq!(
            manifest.annotations[ANNOTATION_BASE],
            format!("sha256:{}", "b".repeat(64))
        );
        let store = &manifest.layers[3];
        assert_eq!(
            store.annotations[crate::oci::manifest::ANNOTATION_STORE_PATH],
            "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-hello"
        );

        let (opened, plain) = unseal(&file, &[identity], Vec::new()).unwrap();
        assert_eq!(opened, record());
        let mut got = BTreeMap::new();
        read_parts(plain.as_slice(), |_, name, reader| {
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).unwrap();
            got.insert(name.to_string(), bytes);
            Ok(())
        })
        .unwrap();
        assert_eq!(got[PART_SECRETS], br#"{"env":{"TOKEN":"hunter2"}}"#);
        assert_eq!(got[PART_HOME], vec![7u8; 200_000]);

        let stranger: Box<dyn age::Identity + Send + Sync> =
            Box::new(age::x25519::Identity::generate());
        let err = unseal(&file, &[stranger], Vec::new()).unwrap_err();
        assert!(
            err.message.contains("not encrypted to any of your keys"),
            "{}",
            err.message
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_part_is_refused() {
        let dir = std::env::temp_dir().join(format!("rig-overlay-dmg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (recipient, identity) = alice();
        let file = dir.join("s.rig");
        seal(
            parts().as_slice(),
            &[recipient],
            &dir.join("staging"),
            &file,
        )
        .unwrap();
        let mut bytes = fs::read(&file).unwrap();
        let at = bytes.len() - 2048;
        bytes[at] ^= 0xff;
        fs::write(&file, bytes).unwrap();
        assert!(unseal(&file, &[identity], Vec::new()).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn part_names_are_a_closed_set() {
        for ok in [PART_HOME, "store/abc-hello-1.0.tar.zst"] {
            check_part_name(ok).unwrap();
        }
        for bad in [
            "../x",
            "store/../x.tar.zst",
            "store/.tar.zst",
            "home.tar",
            "store/a/b.tar.zst",
        ] {
            assert!(check_part_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn recipients_parse_and_fingerprint_without_the_comment() {
        let (alice, _) = alice();
        assert!(alice.fingerprint.starts_with("age"));
        let a = keys::Recipient::parse(
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIHsKLqeplhpW+uObz5dvMgjz1OxfM/XXUB+VHtZ6isGN me@a",
        )
        .unwrap();
        let b = keys::Recipient::parse(
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIHsKLqeplhpW+uObz5dvMgjz1OxfM/XXUB+VHtZ6isGN other",
        )
        .unwrap();
        assert_eq!(a.fingerprint, b.fingerprint);
        assert!(keys::Recipient::parse("ecdsa-sha2-nistp256 AAAA").is_err());
    }
}
