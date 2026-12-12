//! `rig agent export` / `rig agent import`: an agent image as one file.
//!
//! Export encodes the image's closure as an OCI image-layout tar
//! ([`rig_core::oci::archive`]); the manifest digest is the one `rig publish`
//! stamps on the card, so a file and a registry name the same image. Import
//! unpacks only the store paths `$RIG_DATA_DIR/store` lacks and records the
//! image in the inventory, so the local runtime runs it offline by digest.

use std::fs;
use std::io::{BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

use rig_core::core::card::{ArtifactCard, CardSystemClosure};
use rig_core::core::image_ref::ImageKind;
use rig_core::oci::archive::{write_archive, ArchiveContents};
use rig_core::oci::image::{build_image, chroot_store_uri, closure_of, BlobStore, ImageConfig};
use rig_core::oci::import::import_archive;
use rig_core::oci::manifest::ImageManifest;
use rig_core::oci::runnable::build_runnable;
use rig_nix::system::{host_nix_system, parse_nix_system, NixSystem};

use crate::core::error::RigError;
use crate::core::output::Output;
use crate::core::paths::Paths;
use crate::core::root::workspace_root;
use crate::registry::local_images::{
    find_local_pull, open_rig_db, record_pulled_image, PulledImage,
};
use crate::registry::pull::{local_pull_result, realize_pulled_image};

pub fn export(
    out: &Output,
    reference: &str,
    output: &Path,
    systems: Option<&str>,
    runnable: bool,
) -> i32 {
    match export_image(out, reference, output, systems, runnable) {
        Ok(summary) => {
            if out.json {
                out.print_json(&serde_json::json!({
                    "file": output,
                    "image": summary.address,
                    "systems": summary.systems,
                    "bytes": summary.bytes,
                    "layers": summary.layers,
                    "runnable": summary.runnable,
                }));
            } else {
                out.human(&format!(
                    "exported {} to {} ({} layers, {})",
                    summary.address,
                    output.display(),
                    summary.layers,
                    human_bytes(summary.bytes)
                ));
                out.human(&format!(
                    "run it anywhere with: rig run {}",
                    output.display()
                ));
                if let Some(name) = &summary.runnable {
                    out.human(&format!(
                        "or in a container engine: docker load -i {} && docker run -it {name}",
                        output.display()
                    ));
                }
            }
            0
        }
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

pub fn import(out: &Output, file: &Path) -> i32 {
    match import_file(out, file) {
        Ok(imported) => {
            if out.json {
                out.print_json(&serde_json::json!({
                    "image": imported.address,
                    "name": imported.name,
                    "tag": imported.tag,
                    "digest": imported.digest,
                    "copied": imported.copied,
                    "skipped": imported.skipped,
                }));
            } else {
                out.human(&format!(
                    "imported {} ({} store paths unpacked, {} already present)",
                    imported.address, imported.copied, imported.skipped
                ));
                out.human(&format!(
                    "run it with: rig run {}:{}",
                    imported.name, imported.tag
                ));
            }
            0
        }
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

pub fn push(
    out: &Output,
    reference: &str,
    target: &str,
    systems: Option<&str>,
    runnable: bool,
) -> i32 {
    let pushed = rig_core::oci::distribution::OciRef::parse(target).and_then(|target| {
        let prepared = prepare(out, reference, systems, runnable)?;
        progress(out, &format!("pushing to {target}"));
        let pushed = rig_core::oci::registry::push_image(
            &prepared.blobs,
            &target,
            &prepared.manifests,
            &prepared.runnables,
            &prepared.card_json,
        )?;
        Ok((target, prepared, pushed))
    });
    match pushed {
        Ok((target, prepared, pushed)) => {
            let image = target.display();
            if out.json {
                out.print_json(&serde_json::json!({
                    "image": image,
                    "index": pushed.index_digest,
                    "systems": prepared.systems,
                    "uploaded": pushed.uploaded,
                    "mounted": pushed.mounted,
                    "reused": pushed.reused,
                }));
            } else {
                out.human(&format!(
                    "pushed {} to {image} ({} blobs sent, {} mounted, {} already there)",
                    prepared.address, pushed.uploaded, pushed.mounted, pushed.reused
                ));
                out.human(&format!("run it anywhere with: rig run {image}"));
                if runnable {
                    out.human(&format!(
                        "or in a container engine: docker run -it {}",
                        image.trim_start_matches("oci://")
                    ));
                }
            }
            0
        }
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

struct ExportSummary {
    address: String,
    runnable: Option<String>,
    systems: Vec<String>,
    layers: usize,
    bytes: u64,
}

/// One system's image, ready to archive.
struct SystemImage {
    system: NixSystem,
    config: ImageConfig,
    /// Its closure, and where the closure's files are (a chroot store).
    closure: Vec<rig_core::oci::manifest::StorePathInfo>,
    real_root: Option<PathBuf>,
    manifest: ImageManifest,
}

impl SystemImage {
    fn encode(
        blobs: &BlobStore,
        system: NixSystem,
        config: ImageConfig,
        real_root: Option<PathBuf>,
    ) -> Result<Self, RigError> {
        let store = real_root.as_deref().map(chroot_store_uri);
        let closure = closure_of(&config, store.as_deref())?;
        let manifest = build_image(blobs, &config, &closure, real_root.as_deref())?;
        Ok(Self {
            system,
            config,
            closure,
            real_root,
            manifest,
        })
    }
}

/// An image encoded for every requested system, with its card: what an
/// export writes to a file and a push sends to a registry.
pub struct Prepared {
    pub blobs: BlobStore,
    pub card: ArtifactCard,
    pub card_json: Vec<u8>,
    pub manifests: Vec<(String, ImageManifest)>,
    pub runnables: Vec<(String, ImageManifest)>,
    pub runnable_name: String,
    /// `name#digest` for this host's image (else the first system's).
    pub address: String,
    pub systems: Vec<String>,
}

pub fn prepare(
    out: &Output,
    reference: &str,
    systems: Option<&str>,
    runnable: bool,
) -> Result<Prepared, RigError> {
    let paths = Paths::from_env();
    let systems = parse_systems(systems)?;
    let blobs = BlobStore::in_cache(&rig_nix::command::cache_dir());
    let db = open_rig_db(paths.data_dir())?;
    let (mut card, images) = match find_local_pull(&db, reference)? {
        Some(found) => {
            let store = paths.data_dir().join("store");
            let mut images = Vec::new();
            for system in &systems {
                let pulled = local_pull_result(&found.image, found.card.clone(), *system)?;
                if pulled.store_path.is_none() {
                    return Err(RigError::new(format!(
                        "{} has no {} closure to export",
                        found.image,
                        system.as_str()
                    )));
                }
                // Fetches what this store lacks, so another system's image
                // exports from a machine that never ran it.
                realize_pulled_image(&pulled, &store)?;
                let config = config_for(
                    &pulled.card,
                    *system,
                    &pulled.store_path,
                    &pulled.materialize_store_path,
                );
                progress(
                    out,
                    &format!("encoding {} for {}", found.image, system.as_str()),
                );
                images.push(SystemImage::encode(
                    &blobs,
                    *system,
                    config,
                    Some(store.clone()),
                )?);
            }
            (found.card, images)
        }
        None => catalog_image(out, reference, &systems, &blobs)?,
    };

    // The archive's card names the digests it carries, so an import records
    // them and a pin resolves offline.
    for image in &images {
        let digest = image.manifest.descriptor().digest;
        let key = image.system.as_str().to_string();
        if card.system.as_deref() == Some(image.system.as_str()) {
            if let Some(published) = card.digest.as_deref().filter(|d| *d != digest) {
                progress(
                    out,
                    &format!(
                        "note: {} encodes to {digest}, not the published {published}; republish to match",
                        image.system.as_str()
                    ),
                );
            }
            card.digest = Some(digest.clone());
        }
        let systems = card.systems.get_or_insert_with(Default::default);
        let entry = systems
            .entry(key)
            .or_insert_with(CardSystemClosure::default);
        entry.digest = Some(digest);
        entry.store_path = image
            .manifest
            .annotations
            .get(rig_core::oci::manifest::ANNOTATION_ROOT)
            .cloned();
        entry.materialize_store_path = image
            .manifest
            .annotations
            .get(rig_core::oci::manifest::ANNOTATION_HOME)
            .cloned();
    }
    let card_json = serde_json::to_vec_pretty(&card)
        .map_err(|e| RigError::new(format!("cannot encode the card: {e}")))?;
    let manifests: Vec<(String, ImageManifest)> = images
        .iter()
        .map(|image| (image.system.as_str().to_string(), image.manifest.clone()))
        .collect();

    let runnable_name = format!("{}:{}", card.name, card.tag);
    let mut runnables = Vec::new();
    if runnable {
        for image in &images {
            progress(
                out,
                &format!("building the runnable image for {}", image.system.as_str()),
            );
            let manifest = build_runnable(
                &blobs,
                &image.config,
                &image.closure,
                image.real_root.as_deref(),
                &image.manifest.descriptor().digest,
            )?;
            runnables.push((image.system.as_str().to_string(), manifest));
        }
    }

    let host = images
        .iter()
        .find(|image| Some(image.system) == host_nix_system().ok())
        .unwrap_or(&images[0]);
    Ok(Prepared {
        blobs,
        address: format!("{}#{}", card.name, host.manifest.descriptor().digest),
        systems: images
            .iter()
            .map(|i| i.system.as_str().to_string())
            .collect(),
        card,
        card_json,
        manifests,
        runnables,
        runnable_name,
    })
}

fn export_image(
    out: &Output,
    reference: &str,
    output: &Path,
    systems: Option<&str>,
    runnable: bool,
) -> Result<ExportSummary, RigError> {
    let Prepared {
        blobs,
        card,
        card_json,
        manifests,
        runnables,
        runnable_name,
        address,
        systems,
    } = prepare(out, reference, systems, runnable)?;
    let partial = partial_path(output);
    let file = fs::File::create(&partial)
        .map_err(|e| RigError::new(format!("cannot create {}: {e}", partial.display())))?;
    let mut writer = BufWriter::new(file);
    let written = write_archive(
        &blobs,
        &ArchiveContents {
            images: &manifests,
            runnable: &runnables,
            card_json: &card_json,
            tag: &card.tag,
            runnable_name: &runnable_name,
            omit: None,
        },
        &mut writer,
    )
    .and_then(|summary| {
        writer
            .flush()
            .map_err(|e| RigError::new(format!("cannot write {}: {e}", partial.display())))?;
        Ok(summary)
    });
    let summary = match written {
        Ok(summary) => summary,
        Err(err) => {
            let _ = fs::remove_file(&partial);
            return Err(err);
        }
    };
    fs::rename(&partial, output)
        .map_err(|e| RigError::new(format!("cannot write {}: {e}", output.display())))?;
    Ok(ExportSummary {
        address,
        runnable: runnable.then_some(runnable_name),
        systems,
        layers: summary.layers,
        bytes: summary.bytes,
    })
}

fn parse_systems(raw: Option<&str>) -> Result<Vec<NixSystem>, RigError> {
    let Some(raw) = raw else {
        return Ok(vec![host_nix_system()?]);
    };
    let mut systems = Vec::new();
    for part in raw.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let system = parse_nix_system(part)?;
        if !systems.contains(&system) {
            systems.push(system);
        }
    }
    if systems.is_empty() {
        return Err(RigError::new("--system names no system"));
    }
    Ok(systems)
}

fn config_for(
    card: &ArtifactCard,
    system: NixSystem,
    store_path: &Option<String>,
    materialize: &Option<String>,
) -> ImageConfig {
    ImageConfig {
        kind: match card.kind {
            ImageKind::Agent => "agent".into(),
            ImageKind::Layer => "layer".into(),
        },
        name: card.name.clone(),
        system: system.as_str().to_string(),
        store_path: store_path.clone(),
        materialize_store_path: materialize.clone(),
    }
}

/// An agent of the current workspace: build it, and describe it with a
/// minimal card tagged `local`.
fn catalog_image(
    out: &Output,
    reference: &str,
    systems: &[NixSystem],
    blobs: &BlobStore,
) -> Result<(ArtifactCard, Vec<SystemImage>), RigError> {
    let host = host_nix_system()?;
    let root = workspace_root();
    if !root.join("flake.nix").is_file() {
        return Err(RigError::new(format!(
            "{reference} is not a pulled image and there is no workspace here to build it from; `rig pull {reference}` first"
        )));
    }
    if systems != [host] {
        return Err(RigError::new(format!(
            "a workspace agent exports for this host ({}) only; publish it to export other systems",
            host.as_str()
        )));
    }
    let name = reference.split(':').next().unwrap_or(reference).to_string();
    progress(out, &format!("building {name}"));
    let installable = |suffix: &str| format!("{}#agents-{name}{suffix}", root.display());
    let home = rig_nix::build::build_out_path(&root, &installable(""))
        .map_err(|e| RigError::new(e.message))?;
    let store_root = rig_nix::build::build_out_path(&root, &installable("-root"))
        .map_err(|e| RigError::new(e.message))?;
    let card = ArtifactCard {
        kind: ImageKind::Agent,
        name: name.clone(),
        tag: "local".into(),
        image: format!("{name}:local"),
        system: Some(host.as_str().to_string()),
        store_path: Some(store_root.clone()),
        materialize_store_path: Some(home.clone()),
        ..Default::default()
    };
    let config = config_for(&card, host, &card.store_path, &card.materialize_store_path);
    progress(out, &format!("encoding {name} for {}", host.as_str()));
    let image = SystemImage::encode(blobs, host, config, None)?;
    Ok((card, vec![image]))
}

/// Build a workspace agent here and push the part of its closure `client`'s
/// runner lacks; returns the `name#sha256:…` address the runner now resolves.
pub fn push_to_runner(
    out: &Output,
    client: &crate::runtime::client::RuntimeClient,
    reference: &str,
) -> Result<String, RigError> {
    use std::collections::{BTreeSet, HashSet};
    let Prepared {
        blobs,
        card,
        card_json,
        manifests,
        ..
    } = prepare(out, reference, None, false)?;
    let layers: Vec<(String, &rig_core::oci::manifest::Descriptor)> = manifests[0]
        .1
        .layers
        .iter()
        .filter_map(|layer| {
            rig_core::oci::manifest::layer_store_path_info(layer)
                .map(|info| (info.store_path, layer))
        })
        .collect();
    let asked: Vec<String> = layers.iter().map(|(path, _)| path.clone()).collect();
    let missing: HashSet<String> = crate::core::async_rt::block_on(client.store_missing(&asked))?
        .into_iter()
        .collect();
    let omit: BTreeSet<String> = layers
        .iter()
        .filter(|(path, _)| !missing.contains(path))
        .map(|(_, layer)| layer.digest.clone())
        .collect();
    let total: u64 = layers
        .iter()
        .filter(|(path, _)| missing.contains(path))
        .map(|(_, layer)| layer.size)
        .sum();
    progress(
        out,
        &format!(
            "pushing {} of {} store paths ({}) to the runner",
            missing.len(),
            layers.len(),
            human_bytes(total)
        ),
    );
    let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<Vec<u8>>>(32);
    let show = !out.quiet && std::io::IsTerminal::is_terminal(&std::io::stderr()) && total > 0;
    let writer_thread = std::thread::spawn(move || {
        let writer = Progress {
            inner: crate::cli::commands::overlay::ChannelWriter {
                tx: tx.clone(),
                buf: Vec::with_capacity(crate::cli::commands::overlay::CHUNK),
            },
            sent: 0,
            total,
            shown: 0,
            show,
        };
        let mut writer = BufWriter::new(writer);
        let result = write_archive(
            &blobs,
            &ArchiveContents {
                images: &manifests,
                runnable: &[],
                card_json: &card_json,
                tag: &card.tag,
                runnable_name: "",
                omit: Some(&omit),
            },
            &mut writer,
        )
        .and_then(|summary| {
            writer
                .flush()
                .map_err(|e| RigError::new(format!("the push stream closed: {e}")))?;
            Ok(summary)
        });
        if let Err(err) = &result {
            let _ = tx.blocking_send(Err(std::io::Error::other(err.message.clone())));
        }
        if show {
            eprintln!();
        }
        result
    });
    let body = reqwest::Body::wrap_stream(futures_util::stream::unfold(rx, |mut rx| async {
        rx.recv().await.map(|chunk| (chunk, rx))
    }));
    let pushed = crate::core::async_rt::block_on(client.push_image(body));
    let written = writer_thread
        .join()
        .map_err(|_| RigError::new("the push thread panicked"))?;
    written?;
    let pushed = pushed?;
    pushed
        .get("address")
        .and_then(|a| a.as_str())
        .map(str::to_string)
        .ok_or_else(|| RigError::new("the runner took the image but named no address"))
}

/// Send a whole image file to `client`'s runner; returns the address it
/// recorded. The runner skips the layers its store already holds.
pub fn push_file_to_runner(
    client: &crate::runtime::client::RuntimeClient,
    file: &Path,
) -> Result<String, RigError> {
    use std::io::Read;
    let mut input = fs::File::open(file)
        .map_err(|e| RigError::new(format!("cannot open {}: {e}", file.display())))?;
    let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<Vec<u8>>>(32);
    std::thread::spawn(move || loop {
        let mut chunk = vec![0u8; crate::cli::commands::overlay::CHUNK];
        match input.read(&mut chunk) {
            Ok(0) => return,
            Ok(n) => {
                chunk.truncate(n);
                if tx.blocking_send(Ok(chunk)).is_err() {
                    return;
                }
            }
            Err(e) => {
                let _ = tx.blocking_send(Err(e));
                return;
            }
        }
    });
    let body = reqwest::Body::wrap_stream(futures_util::stream::unfold(rx, |mut rx| async {
        rx.recv().await.map(|chunk| (chunk, rx))
    }));
    let pushed = crate::core::async_rt::block_on(client.push_image(body))?;
    pushed
        .get("address")
        .and_then(|a| a.as_str())
        .map(str::to_string)
        .ok_or_else(|| RigError::new("the runner took the image but named no address"))
}

/// Counts what a push wrote, redrawing one progress line on a terminal.
struct Progress<W> {
    inner: W,
    sent: u64,
    total: u64,
    shown: u64,
    show: bool,
}

impl<W: Write> Write for Progress<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.sent += n as u64;
        if self.show && self.sent - self.shown >= 1 << 20 {
            self.shown = self.sent;
            eprint!(
                "\r  {} / {}",
                human_bytes(self.sent.min(self.total)),
                human_bytes(self.total)
            );
        }
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// What an import recorded.
pub struct ImportedFile {
    pub address: String,
    pub name: String,
    pub tag: String,
    pub digest: String,
    pub copied: usize,
    pub skipped: usize,
}

/// Import an image file into `$RIG_DATA_DIR/store` and the inventory.
pub fn import_file(out: &Output, file: &Path) -> Result<ImportedFile, RigError> {
    let paths = Paths::from_env();
    let system = host_nix_system()?;
    let input = fs::File::open(file)
        .map_err(|e| RigError::new(format!("cannot open {}: {e}", file.display())))?;
    let store = paths.data_dir().join("store");
    let staging = paths
        .data_dir()
        .join("tmp")
        .join(format!("import-{}", std::process::id()));
    progress(out, &format!("importing {}", file.display()));
    let imported = import_archive(BufReader::new(input), system.as_str(), &store, &staging)?;
    let digest = imported.archive.manifest_digest();
    let card = imported.card.clone();
    let image = if card.image.is_empty() {
        format!("{}:{}", card.name, card.tag)
    } else {
        card.image.clone()
    };
    let mut db = open_rig_db(paths.data_dir())?;
    record_pulled_image(
        &mut db,
        &PulledImage {
            image,
            card: card.clone(),
            store_path: imported.config.store_path.clone(),
            materialize_store_path: imported.config.materialize_store_path.clone(),
        },
    )?;
    Ok(ImportedFile {
        address: format!("{}#{digest}", card.name),
        name: card.name,
        tag: card.tag,
        digest,
        copied: imported.copied.len(),
        skipped: imported.skipped,
    })
}

fn partial_path(output: &Path) -> PathBuf {
    let mut name = output
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".partial");
    output.with_file_name(name)
}

fn progress(out: &Output, line: &str) {
    if !out.quiet {
        eprintln!("{line}");
    }
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit + 1 < UNITS.len() {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_default_to_the_host_and_dedupe() {
        assert_eq!(
            parse_systems(None).unwrap(),
            vec![host_nix_system().unwrap()]
        );
        let both = parse_systems(Some("x86_64-linux, aarch64-darwin,x86_64-linux")).unwrap();
        assert_eq!(both.len(), 2);
        assert!(parse_systems(Some("riscv-plan9")).is_err());
        assert!(parse_systems(Some(" , ")).is_err());
    }

    #[test]
    fn bytes_read_like_a_person_wrote_them() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(119_667_712), "119.7 MB");
    }
}
