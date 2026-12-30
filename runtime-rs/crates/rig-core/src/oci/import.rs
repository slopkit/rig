//! Import an image archive into a chroot store (`$RIG_DATA_DIR/store`).
//!
//! A layer whose store path is already in the store is skipped unread. Every
//! other layer streams through zstd and [`crate::oci::nar::tar_to_nar`] into a
//! NAR file whose hash must equal the layer's `narHash` annotation. The NARs
//! and narinfos built from the annotations form a `file://` binary cache, and
//! `nix copy` from it registers the paths with their references — the same
//! step `rig pull` takes from an HTTPS cache.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::core::card::ArtifactCard;
use crate::core::error::RigError;
use crate::oci::archive::{read_archive_with, ReadArchive};
use crate::oci::image::ImageConfig;
use crate::oci::layer::HashingWriter;
use crate::oci::manifest::{layer_store_path_info, parse_json, ImageManifest, StorePathInfo};
use crate::oci::nar::tar_to_nar;
use crate::registry::local_images::realized_store_path;
use crate::registry::store_trust::StoreTarget;

/// What an import did.
#[derive(Debug, Clone)]
pub struct Imported {
    pub archive: ReadArchive,
    pub card: ArtifactCard,
    pub config: ImageConfig,
    /// Store paths unpacked into the store.
    pub copied: Vec<String>,
    /// Layers skipped because their path was already there.
    pub skipped: usize,
}

/// Import `input` for `system` into `dest_store`, staging NARs under
/// `staging` (removed afterwards).
pub fn import_archive<R: Read>(
    input: R,
    system: &str,
    dest_store: &Path,
    staging: &Path,
) -> Result<Imported, RigError> {
    let result = import_into(input, system, dest_store, staging, false);
    let _ = fs::remove_dir_all(staging);
    result
}

/// [`import_archive`] for a closure push: the archive may leave out the
/// layers of paths `dest_store` already holds ([`ArchiveContents::omit`]).
///
/// [`ArchiveContents::omit`]: crate::oci::archive::ArchiveContents::omit
pub fn import_partial_archive<R: Read>(
    input: R,
    system: &str,
    dest_store: &Path,
    staging: &Path,
) -> Result<Imported, RigError> {
    let result = import_into(input, system, dest_store, staging, true);
    let _ = fs::remove_dir_all(staging);
    result
}

fn import_into<R: Read>(
    input: R,
    system: &str,
    dest_store: &Path,
    staging: &Path,
    partial: bool,
) -> Result<Imported, RigError> {
    let nar_dir = nar_dir(staging);
    fs::create_dir_all(&nar_dir)
        .map_err(|e| RigError::new(format!("cannot create {}: {e}", nar_dir.display())))?;
    let mut copied = Vec::new();
    let mut skipped = 0;
    let target = StoreTarget::chroot(dest_store);
    let present = |layer: &crate::oci::manifest::Descriptor| {
        partial
            && layer_store_path_info(layer)
                .is_some_and(|info| realized_store_path(dest_store, &info.store_path).exists())
    };
    let archive = read_archive_with(
        input,
        system,
        &staging.join("spill"),
        |layer, reader| {
            let info = layer_store_path_info(layer).ok_or_else(|| {
                RigError::new(format!("layer {} names no valid store path", layer.digest))
            })?;
            // A present path is reused only with this layer's content.
            if target.reuse(&info.store_path, &info.nar_hash)? {
                skipped += 1;
                return Ok(());
            }
            unpack_layer(&info, reader, &nar_dir)?;
            copied.push(info.store_path);
            Ok(())
        },
        present,
    )?;
    let card: ArtifactCard = parse_json(&archive.card, "the archive's card")?;
    let config: ImageConfig = parse_json(&archive.config, "the archive's image config")?;
    card.check()?;
    config.check()?;
    let infos = manifest_infos(&archive.manifest);
    // The layers a partial archive left out are the receiver's: they must be
    // what this image names too.
    target.check_all(
        infos
            .iter()
            .map(|info| (info.store_path.as_str(), info.nar_hash.as_str())),
    )?;

    target.claim_untrusted(copied.iter().map(String::as_str), "import")?;
    install(
        staging,
        &infos,
        &format!("local?root={}", dest_store.display()),
        &copied,
    )?;
    Ok(Imported {
        archive,
        card,
        config,
        copied,
        skipped,
    })
}

/// `nix copy` the NARs staged under `<staging>/cache/nar` into the store at
/// `dest_url`.
pub(crate) fn install(
    staging: &Path,
    infos: &[StorePathInfo],
    dest_url: &str,
    copied: &[String],
) -> Result<(), RigError> {
    if copied.is_empty() {
        return Ok(());
    }
    let cache = staging.join("cache");
    write_cache_metadata(&cache, infos)?;
    let url = format!("file://{}", cache.display());
    rig_nix::cache::copy_from_cache_to(&url, dest_url, copied)
        .map_err(|e| RigError::new(e.message))?;
    Ok(())
}

/// The store path info of every layer that carries one.
pub(crate) fn manifest_infos(manifest: &ImageManifest) -> Vec<StorePathInfo> {
    manifest
        .layers
        .iter()
        .filter_map(layer_store_path_info)
        .collect()
}

/// Installs store paths from encoded layers into a chroot store, the way an
/// archive import does: each layer is decoded to a NAR and checked against
/// its hash, then the lot is `nix copy`'d in one go. Paths the store already
/// has are not decoded.
pub struct StoreInstaller {
    staging: PathBuf,
    target: StoreTarget,
    dest_url: String,
    infos: Vec<StorePathInfo>,
    copied: Vec<String>,
    skipped: usize,
}

impl StoreInstaller {
    pub fn new(staging: &Path, dest_store: &Path) -> Result<Self, RigError> {
        Self::to_store(
            staging,
            StoreTarget::chroot(dest_store),
            format!("local?root={}", dest_store.display()),
        )
    }

    /// Install into a session's overlay store instead of a chroot: paths the
    /// shared `lower` store has stay there (when their content matches); new
    /// ones go to the session's `upper` and its database in `state`, never
    /// into the store other sessions read.
    pub fn into_overlay(
        staging: &Path,
        lower: &Path,
        upper: &Path,
        state: &Path,
    ) -> Result<Self, RigError> {
        Self::to_store(
            staging,
            StoreTarget::overlay(lower, upper, state),
            format!(
                "local?store=/nix/store&real={}&state={}",
                upper.display(),
                state.display()
            ),
        )
    }

    fn to_store(staging: &Path, target: StoreTarget, dest_url: String) -> Result<Self, RigError> {
        fs::create_dir_all(nar_dir(staging))
            .map_err(|e| RigError::new(format!("cannot create {}: {e}", staging.display())))?;
        Ok(Self {
            staging: staging.to_path_buf(),
            target,
            dest_url,
            infos: Vec::new(),
            copied: Vec::new(),
            skipped: 0,
        })
    }

    /// Decode one layer; `false` when the store already has the path.
    pub fn add(&mut self, info: StorePathInfo, layer: &mut dyn Read) -> Result<bool, RigError> {
        if self.target.reuse(&info.store_path, &info.nar_hash)? {
            self.skipped += 1;
            return Ok(false);
        }
        unpack_layer(&info, layer, &nar_dir(&self.staging))?;
        self.copied.push(info.store_path.clone());
        self.infos.push(info);
        Ok(true)
    }

    /// Copy everything decoded into the store; returns (copied, skipped).
    pub fn finish(self) -> Result<(Vec<String>, usize), RigError> {
        let result = self
            .target
            .claim_untrusted(self.copied.iter().map(String::as_str), "upload")
            .and_then(|()| install(&self.staging, &self.infos, &self.dest_url, &self.copied));
        let _ = fs::remove_dir_all(&self.staging);
        result.map(|_| (self.copied, self.skipped))
    }
}

/// Where [`unpack_layer`] writes NARs, under a staging directory.
pub(crate) fn nar_dir(staging: &Path) -> PathBuf {
    staging.join("cache").join("nar")
}

fn nar_file(nar_dir: &Path, store_path: &str) -> PathBuf {
    nar_dir.join(format!("{}.nar", store_base(store_path)))
}

fn store_base(store_path: &str) -> &str {
    store_path.rsplit('/').next().unwrap_or(store_path)
}

/// Decode one layer into `<nar_dir>/<base>.nar` and check its NAR hash.
pub(crate) fn unpack_layer(
    info: &StorePathInfo,
    reader: &mut dyn Read,
    nar_dir: &Path,
) -> Result<(), RigError> {
    let base = store_base(&info.store_path).to_string();
    let path = nar_file(nar_dir, &info.store_path);
    let failed = |e: io::Error| RigError::new(format!("cannot unpack {}: {e}", info.store_path));
    let file = fs::File::create(&path).map_err(failed)?;
    let mut hashing = HashingWriter::new(io::BufWriter::new(file));
    let decoder = zstd::stream::read::Decoder::new(reader).map_err(failed)?;
    tar_to_nar(decoder, &base, &mut hashing).map_err(failed)?;
    let (mut writer, digest, size) = hashing.finish();
    io::Write::flush(&mut writer).map_err(failed)?;
    let got = rig_nix::hash::parse_sha256(&digest).map_err(|e| RigError::new(e.message))?;
    let want = rig_nix::hash::parse_sha256(&info.nar_hash).map_err(|e| RigError::new(e.message))?;
    if got != want || size != info.nar_size {
        return Err(RigError::new(format!(
            "{} does not match its annotation: the layer unpacks to {} ({size} bytes), the image says {} ({} bytes); the archive is corrupt or was altered",
            info.store_path,
            rig_nix::hash::to_sri(&got),
            info.nar_hash,
            info.nar_size
        )));
    }
    Ok(())
}

/// `nix-cache-info` and one narinfo per layer, from the annotations.
fn write_cache_metadata(cache: &Path, infos: &[StorePathInfo]) -> Result<(), RigError> {
    let write = |path: PathBuf, text: String| {
        fs::write(&path, text)
            .map_err(|e| RigError::new(format!("cannot write {}: {e}", path.display())))
    };
    write(
        cache.join("nix-cache-info"),
        "StoreDir: /nix/store\nWantMassQuery: 0\nPriority: 50\n".into(),
    )?;
    for info in infos {
        let hash =
            rig_nix::hash::parse_sha256(&info.nar_hash).map_err(|e| RigError::new(e.message))?;
        let references: Vec<&str> = info.references.iter().map(|r| store_base(r)).collect();
        let base = store_base(&info.store_path);
        let hash_part = base.split('-').next().unwrap_or(base);
        write(
            cache.join(format!("{hash_part}.narinfo")),
            format!(
                "StorePath: {}\nURL: nar/{base}.nar\nCompression: none\nNarHash: {}\nNarSize: {}\nReferences: {}\n",
                info.store_path,
                rig_nix::hash::to_nix32_prefixed(&hash),
                info.nar_size,
                references.join(" ")
            ),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oci::archive::{read_archive, write_archive, ArchiveContents};
    use crate::oci::image::{build_image, BlobStore};
    use crate::oci::layer::tar_store_path;
    use crate::oci::manifest::{ANNOTATION_REFERENCES, ANNOTATION_STORE_PATH};
    use std::collections::BTreeSet;

    /// A fake store with real NAR hashes, and the image of it.
    struct Fixture {
        _dir: tempfile::TempDir,
        store: PathBuf,
        blobs: BlobStore,
        infos: Vec<StorePathInfo>,
        config: ImageConfig,
    }

    fn nar_hash(source: &Path, store_path: &str) -> (String, u64) {
        let mut tar = Vec::new();
        tar_store_path(source, store_path, &mut tar).unwrap();
        let mut hashing = HashingWriter::new(Vec::new());
        tar_to_nar(&tar[..], store_base(store_path), &mut hashing).unwrap();
        let (_, digest, size) = hashing.finish();
        let raw = rig_nix::hash::parse_sha256(&digest).unwrap();
        (rig_nix::hash::to_sri(&raw), size)
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("src-store");
        let mut infos = Vec::new();
        for (i, name) in ["root", "glibc"].iter().enumerate() {
            let hash: String = std::iter::repeat_n(char::from(b'a' + i as u8), 32).collect();
            let store_path = format!("/nix/store/{hash}-{name}");
            let real = store.join(store_path.trim_start_matches('/'));
            fs::create_dir_all(real.join("bin")).unwrap();
            fs::write(real.join("bin").join(name), format!("{name}\n")).unwrap();
            let (nar_hash, nar_size) = nar_hash(&real, &store_path);
            infos.push(StorePathInfo {
                store_path,
                nar_hash,
                nar_size,
                references: vec![],
            });
        }
        infos[0].references = vec![infos[1].store_path.clone()];
        // Registered as nix registers them, so the store can vouch for them.
        let registered: Vec<(&str, &str)> = infos
            .iter()
            .map(|info| (info.store_path.as_str(), info.nar_hash.as_str()))
            .collect();
        crate::registry::store_trust::tests::fake_store(&store, &registered);
        let config = ImageConfig {
            kind: "agent".into(),
            name: "demo".into(),
            system: "x86_64-linux".into(),
            store_path: Some(infos[0].store_path.clone()),
            materialize_store_path: None,
        };
        let blobs = BlobStore::new(dir.path().join("blobs"));
        Fixture {
            _dir: dir,
            store,
            blobs,
            infos,
            config,
        }
    }

    fn archive(f: &Fixture, infos: &[StorePathInfo]) -> (Vec<u8>, String) {
        let manifest = build_image(&f.blobs, &f.config, infos, Some(&f.store)).unwrap();
        write(f, manifest)
    }

    fn write(f: &Fixture, manifest: ImageManifest) -> (Vec<u8>, String) {
        let card = serde_json::to_vec(&ArtifactCard {
            name: "demo".into(),
            ..Default::default()
        })
        .unwrap();
        let mut out = Vec::new();
        write_archive(
            &f.blobs,
            &ArchiveContents {
                images: &[("x86_64-linux".into(), manifest.clone())],
                runnable: &[],
                card_json: &card,
                tag: "v1",
                omit: None,
                runnable_name: "demo:v1",
            },
            &mut out,
        )
        .unwrap();
        (out, manifest.descriptor().digest)
    }

    #[test]
    fn an_archive_reads_back_its_manifest_card_and_every_layer_nar() {
        let f = fixture();
        let (bytes, digest) = archive(&f, &f.infos);
        let staging = f._dir.path().join("staging");
        fs::create_dir_all(&staging).unwrap();
        let mut seen = Vec::new();
        let read = read_archive(&bytes[..], "x86_64-linux", &staging, |layer, reader| {
            let info = layer_store_path_info(layer).unwrap();
            unpack_layer(&info, reader, &staging)?;
            seen.push(info.store_path);
            Ok(())
        });
        let read = read.unwrap();
        assert_eq!(
            read.manifest_digest(),
            digest,
            "the archive keeps the image digest"
        );
        assert_eq!(read.ref_name.as_deref(), Some("v1"));
        seen.sort();
        assert_eq!(seen.len(), 2);
        let card: ArtifactCard = serde_json::from_slice(&read.card).unwrap();
        assert_eq!(card.name, "demo");
    }

    #[test]
    fn importing_paths_already_in_the_store_copies_nothing() {
        let f = fixture();
        let (bytes, _) = archive(&f, &f.infos);
        // The source store doubles as the destination: everything is there.
        let imported = import_archive(
            &bytes[..],
            "x86_64-linux",
            &f.store,
            &f._dir.path().join("s"),
        )
        .unwrap();
        assert!(imported.copied.is_empty());
        assert_eq!(imported.skipped, 2);
        assert_eq!(imported.config.store_path, f.config.store_path);
    }

    #[test]
    fn a_present_path_with_other_content_fails_the_import() {
        let f = fixture();
        // The receiver holds the same path names, registered with other
        // content: another upload or a fork put them there first.
        let dest = f._dir.path().join("planted");
        let planted: Vec<(&str, &str)> = f
            .infos
            .iter()
            .map(|info| {
                (
                    info.store_path.as_str(),
                    "sha256:0000000000000000000000000000000000000000000000000000",
                )
            })
            .collect();
        crate::registry::store_trust::tests::fake_store(&dest, &planted);
        let (bytes, _) = archive(&f, &f.infos);
        let err = import_archive(&bytes[..], "x86_64-linux", &dest, &f._dir.path().join("s"))
            .unwrap_err();
        assert!(err.message.contains("other content"), "{}", err.message);
    }

    #[test]
    fn an_archive_that_names_no_plain_store_path_is_refused() {
        let import = |f: &Fixture, bytes: &[u8]| {
            let dest = f._dir.path().join("empty-store");
            let err =
                import_archive(bytes, "x86_64-linux", &dest, &f._dir.path().join("s")).unwrap_err();
            assert!(!dest.join("nix").exists());
            err.message
        };
        // A layer's own path, or one it refers to: both end up in the cache
        // `nix copy` reads, the first also in its arguments.
        for (path, reference) in [("--expr", None), ("", Some("/nix/store/.."))] {
            let f = fixture();
            let mut manifest = build_image(&f.blobs, &f.config, &f.infos, Some(&f.store)).unwrap();
            let annotations = &mut manifest.layers[0].annotations;
            match reference {
                None => annotations.insert(ANNOTATION_STORE_PATH.into(), path.into()),
                Some(other) => annotations.insert(ANNOTATION_REFERENCES.into(), other.into()),
            };
            let message = import(&f, &write(&f, manifest).0);
            assert!(message.contains("no valid store path"), "{message}");
        }
        let mut f = fixture();
        f.config.materialize_store_path = Some("/".into());
        let (bytes, _) = archive(&f, &f.infos);
        let message = import(&f, &bytes);
        assert!(message.contains("is not a /nix/store/"), "{message}");
    }

    #[test]
    fn a_nar_hash_mismatch_aborts_the_import() {
        let f = fixture();
        let mut infos = f.infos.clone();
        infos[1].nar_hash = rig_nix::hash::to_sri(&[9u8; 32]);
        let (bytes, _) = archive(&f, &infos);
        let dest = f._dir.path().join("empty-store");
        let err = import_archive(&bytes[..], "x86_64-linux", &dest, &f._dir.path().join("s"))
            .unwrap_err();
        assert!(
            err.message.contains("does not match its annotation"),
            "{}",
            err.message
        );
        assert!(
            !realized_store_path(&dest, &infos[1].store_path).exists(),
            "nothing lands in the store"
        );
    }

    #[test]
    fn a_closure_push_leaves_out_what_the_receiver_has_and_nothing_more() {
        let f = fixture();
        let manifest = build_image(&f.blobs, &f.config, &f.infos, Some(&f.store)).unwrap();
        let card = serde_json::to_vec(&ArtifactCard {
            name: "demo".into(),
            ..Default::default()
        })
        .unwrap();
        let omit: BTreeSet<String> = manifest
            .layers
            .iter()
            .map(|layer| layer.digest.clone())
            .collect();
        let mut bytes = Vec::new();
        let summary = write_archive(
            &f.blobs,
            &ArchiveContents {
                images: &[("x86_64-linux".into(), manifest.clone())],
                runnable: &[],
                card_json: &card,
                tag: "local",
                omit: Some(&omit),
                runnable_name: "demo:local",
            },
            &mut bytes,
        )
        .unwrap();
        assert_eq!(summary.layers, 0, "no layer travels");
        // A receiver holding every path takes it…
        let imported = import_partial_archive(
            &bytes[..],
            "x86_64-linux",
            &f.store,
            &f._dir.path().join("s"),
        )
        .unwrap();
        assert!(imported.copied.is_empty());
        // …one missing a path is told which, and a plain import never trusts it.
        let empty = f._dir.path().join("empty-store");
        let err =
            import_partial_archive(&bytes[..], "x86_64-linux", &empty, &f._dir.path().join("s"))
                .unwrap_err();
        assert!(err.message.contains("missing the layer"), "{}", err.message);
        assert!(import_archive(
            &bytes[..],
            "x86_64-linux",
            &f.store,
            &f._dir.path().join("s")
        )
        .is_err());
    }

    #[test]
    fn another_system_is_named_when_the_archive_lacks_this_one() {
        let f = fixture();
        let (bytes, _) = archive(&f, &f.infos);
        let err = import_archive(
            &bytes[..],
            "aarch64-darwin",
            &f.store,
            &f._dir.path().join("s"),
        )
        .unwrap_err();
        assert!(err.message.contains("x86_64-linux"), "{}", err.message);
    }

    /// `RIG_TEST_STORE_PATH=/nix/store/… cargo test -p rig-core real_import -- --ignored`
    #[test]
    #[ignore = "needs nix and a real store path"]
    fn a_real_import_into_an_empty_store_then_again_copies_nothing() {
        let path = crate::core::env::var("RIG_TEST_STORE_PATH").expect("RIG_TEST_STORE_PATH");
        let dir = tempfile::tempdir().unwrap();
        let blobs = BlobStore::new(dir.path().join("blobs"));
        let config = ImageConfig {
            kind: "layer".into(),
            name: "real".into(),
            system: "x86_64-linux".into(),
            store_path: Some(path.clone()),
            materialize_store_path: None,
        };
        let manifest = crate::oci::image::image_from_store(&blobs, &config, None, None).unwrap();
        let mut bytes = Vec::new();
        write_archive(
            &blobs,
            &ArchiveContents {
                images: &[("x86_64-linux".into(), manifest.clone())],
                runnable: &[],
                card_json: b"{}",
                tag: "latest",
                omit: None,
                runnable_name: "real:latest",
            },
            &mut bytes,
        )
        .unwrap();
        let dest = dir.path().join("store");
        let started = std::time::Instant::now();
        let first =
            import_archive(&bytes[..], "x86_64-linux", &dest, &dir.path().join("s1")).unwrap();
        let took = started.elapsed();
        assert_eq!(first.copied.len(), manifest.layers.len());
        assert!(realized_store_path(&dest, &path).join("bin").exists());
        let second =
            import_archive(&bytes[..], "x86_64-linux", &dest, &dir.path().join("s2")).unwrap();
        assert!(second.copied.is_empty(), "the second import copies nothing");
        // The imported store reports the same closure, so it digests the same.
        let store = crate::oci::image::chroot_store_uri(&dest);
        let again = crate::oci::image::image_from_store(
            &BlobStore::new(dir.path().join("blobs2")),
            &config,
            Some(&store),
            Some(&dest),
        )
        .unwrap();
        assert_eq!(again.descriptor().digest, manifest.descriptor().digest);
        eprintln!(
            "{} layers, {} archive bytes, import {took:?}",
            manifest.layers.len(),
            bytes.len()
        );
    }
}
