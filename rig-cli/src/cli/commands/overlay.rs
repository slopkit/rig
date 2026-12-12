//! `rig session export`: a session as an encrypted overlay file.
//!
//! The runtime cuts the overlay (it owns the session and its turn queue) and
//! streams the plain parts over its authenticated API; this side encrypts
//! them as they arrive, so the plaintext never reaches the local disk. The
//! file names its base image by digest and never contains it.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use rig_core::oci::overlay::{keys, seal, unseal, OverlayRecord, Sealed};

use crate::core::async_rt::block_on;
use crate::core::error::RigError;
use crate::core::output::Output;
use crate::core::paths::Paths;
use crate::registry::local_images::open_rig_db;

pub struct ExportArgs<'a> {
    pub target: &'a str,
    pub output: &'a Path,
    pub to: &'a [String],
    pub now: bool,
    pub runtime: Option<&'a str>,
}

pub fn export(out: &Output, args: ExportArgs<'_>) -> i32 {
    let client = match crate::cli::commands::session::client(out, args.runtime) {
        Ok(client) => client,
        Err(code) => return code,
    };
    match export_with(out, &client, &args) {
        Ok(sealed) => {
            if out.json {
                out.print_json(&serde_json::json!({
                    "file": args.output,
                    "session": sealed.record.name.as_deref().unwrap_or(&sealed.record.session_id),
                    "base": sealed.record.image_digest,
                    "agent": sealed.record.agent,
                    "parts": sealed.parts,
                    "storePaths": sealed.record.store_paths.len(),
                    "bytes": sealed.bytes,
                }));
            } else {
                out.human(&format!(
                    "exported {} to {} ({} parts, {} store paths, {})",
                    sealed
                        .record
                        .name
                        .as_deref()
                        .unwrap_or(&sealed.record.session_id),
                    args.output.display(),
                    sealed.parts,
                    sealed.record.store_paths.len(),
                    human_bytes(sealed.bytes)
                ));
                out.human(&format!(
                    "continue it with: rig run {}",
                    args.output.display()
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

/// Export, then push the sealed file; nothing stays on disk.
pub fn push(out: &Output, destination: &str, args: ExportArgs<'_>) -> i32 {
    let target = match rig_core::oci::distribution::OciRef::parse(destination) {
        Ok(target) => target,
        Err(err) => {
            out.error(&err);
            return 2;
        }
    };
    let client = match crate::cli::commands::session::client(out, args.runtime) {
        Ok(client) => client,
        Err(code) => return code,
    };
    let cache = rig_core::oci::image::BlobStore::in_cache(&rig_nix::command::cache_dir());
    let work = cache
        .root()
        .join("tmp")
        .join(format!("overlay-push-{}", std::process::id()));
    if let Err(e) = std::fs::create_dir_all(&work) {
        out.error(&RigError::new(format!(
            "cannot create {}: {e}",
            work.display()
        )));
        return 1;
    }
    let file = work.join("overlay.rig");
    let result = export_with(
        out,
        &client,
        &ExportArgs {
            output: &file,
            ..args
        },
    )
    .and_then(|sealed| {
        progress(out, &format!("pushing to {target}"));
        let pushed =
            rig_core::oci::registry::push_layout_file(&file, &target, &cache, &work.join("blobs"))?;
        Ok((sealed, pushed))
    });
    let _ = std::fs::remove_dir_all(&work);
    match result {
        Ok((sealed, pushed)) => {
            let image = target.display();
            if out.json {
                out.print_json(&serde_json::json!({
                    "image": image,
                    "manifest": pushed.index_digest,
                    "base": sealed.record.image_digest,
                    "uploaded": pushed.uploaded,
                    "reused": pushed.reused,
                }));
            } else {
                out.human(&format!(
                    "pushed {} to {image} ({} blobs sent, {} already there)",
                    sealed
                        .record
                        .name
                        .as_deref()
                        .unwrap_or(&sealed.record.session_id),
                    pushed.uploaded + pushed.mounted,
                    pushed.reused
                ));
                out.human(&format!("continue it with: rig run {image}"));
            }
            0
        }
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

/// Export the session, continue it on `runner`, then stop the source.
pub fn move_session(out: &Output, runner: &str, keep: bool, args: ExportArgs<'_>) -> i32 {
    let usage = |out: &Output, err: RigError| {
        out.error(&err);
        2
    };
    let runner = match rig_core::core::address::parse_runner_arg(runner) {
        Ok(runner) => runner,
        Err(err) => return usage(out, err),
    };
    let paths = Paths::from_env();
    let address = rig_core::core::address::Address {
        runner: Some(runner),
        ..Default::default()
    };
    let (endpoint, _) = match crate::cli::commands::run::endpoint_for(out, &paths, &address, None) {
        Ok(found) => found,
        Err((err, code)) => {
            out.error(&err);
            return code;
        }
    };
    let source = match crate::cli::commands::session::client(out, args.runtime) {
        Ok(client) => client,
        Err(code) => return code,
    };
    if endpoint.base_url.trim_end_matches('/') == source.base_url().trim_end_matches('/') {
        return usage(
            out,
            RigError::new("the session is already on that runner; name another one"),
        );
    }
    let target = match crate::runtime::client::RuntimeClient::new(endpoint) {
        Ok(client) => client,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };
    let work = rig_core::oci::image::BlobStore::in_cache(&rig_nix::command::cache_dir())
        .root()
        .join("tmp")
        .join(format!("overlay-move-{}", std::process::id()));
    if let Err(e) = std::fs::create_dir_all(&work) {
        out.error(&RigError::new(format!(
            "cannot create {}: {e}",
            work.display()
        )));
        return 1;
    }
    let file = work.join("overlay.rig");
    let moved = export_with(
        out,
        &source,
        &ExportArgs {
            output: &file,
            ..args
        },
    )
    .and_then(|sealed| {
        progress(out, &format!("continuing it on {}", target.base_url()));
        // Keep the name where the target has it free.
        let name = sealed.record.name.clone();
        let wanted = match &name {
            Some(name) => block_on(target.find(name))?
                .is_none()
                .then_some(name.as_str()),
            None => None,
        };
        let (_, created) = import(&target, &file, wanted)?;
        let id = created.id.clone();
        crate::cli::commands::run::settle(out, &target, created).map_err(|(err, _)| {
            // Leave nothing half-moved behind; the source is untouched.
            let _ = block_on(target.delete(&id));
            match &sealed.record.image_digest {
                Some(digest) if err.message.contains("could not pull") => RigError::with_hint(
                    err.message,
                    format!(
                        "the target cannot find the base {} ({digest}); push it to a registry \
                         it can reach (`rig agent push`) and move again. {} keeps running here",
                        sealed.record.agent, args.target
                    ),
                ),
                _ => err,
            }
        })
    });
    let _ = std::fs::remove_dir_all(&work);
    let moved = match moved {
        Ok(moved) => moved,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };
    if !keep {
        if let Err(err) = block_on(source.stop(args.target)) {
            progress(
                out,
                &format!("warning: the copy is up, but stopping the source failed: {err}"),
            );
        }
    }
    if out.json {
        out.print_json(&moved);
    } else {
        out.human(&format!(
            "moved {} to {} as {}{}",
            args.target,
            target.base_url(),
            moved.label(),
            if keep {
                " (the source keeps running)"
            } else {
                ""
            }
        ));
    }
    0
}

fn export_with(
    out: &Output,
    client: &crate::runtime::client::RuntimeClient,
    args: &ExportArgs<'_>,
) -> Result<Sealed, RigError> {
    let to = runner_recipients(args.to)?;
    let recipients = keys::recipients(&to, true)?;
    if recipients.is_empty() {
        return Err(RigError::new(
            "nothing to encrypt to: no ssh-ed25519 or ssh-rsa key in ~/.ssh; pass --to <key|github:user>",
        ));
    }
    let session = block_on(client.get(args.target))?;
    if !args.now && session.status == "running" {
        progress(
            out,
            &format!("waiting for {} to finish its turn", args.target),
        );
    }
    let staging = staging_dir(args.output);
    let output: PathBuf = args.output.to_path_buf();
    let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(32);
    let sealer = std::thread::spawn(move || {
        seal(
            ChannelReader {
                rx,
                chunk: Vec::new(),
                at: 0,
            },
            &recipients,
            &staging,
            &output,
        )
    });
    let streamed =
        block_on(client.export_overlay(args.target, args.now, |chunk| tx.send(chunk).is_ok()));
    drop(tx);
    let sealed = sealer
        .join()
        .map_err(|_| RigError::new("the encryption thread panicked"))?;
    // A broken stream shows up as a truncated tar in the sealer; the
    // transport's own message says why.
    streamed?;
    let sealed = sealed?;
    warn_about_base(out, &sealed);
    Ok(sealed)
}

/// Decrypt a sealed overlay and stream its plain parts into a new session on
/// `client`'s runtime. The plaintext travels only over the authenticated API,
/// never to disk here. The returned session is `creating`.
pub fn import(
    client: &crate::runtime::client::RuntimeClient,
    file: &Path,
    name: Option<&str>,
) -> Result<
    (
        Option<OverlayRecord>,
        crate::runtime::session::RuntimeSession,
    ),
    RigError,
> {
    // No key of our own is not an error yet: the runner may hold one.
    let identities = keys::identities().unwrap_or_default();
    if identities.is_empty() || !rig_core::oci::overlay::can_open(file, &identities)? {
        // Sealed to someone else, perhaps to the runner itself (`--to @prod`):
        // hand it over sealed; the runner opens it with its own key or says no.
        let session = block_on(client.import_sealed_overlay(name, file)).map_err(|err| {
            RigError::with_hint(
                err.message,
                "the overlay is not encrypted to any of your keys (RIG_AGE_IDENTITY, ~/.ssh/id_ed25519, ~/.ssh/id_rsa) nor to that runner",
            )
        })?;
        return Ok((None, session));
    }
    let (tx, rx) = tokio::sync::mpsc::channel::<io::Result<Vec<u8>>>(32);
    let path = file.to_path_buf();
    let unsealer = std::thread::spawn(move || {
        let writer = ChannelWriter {
            tx: tx.clone(),
            buf: Vec::with_capacity(CHUNK),
        };
        let result = unseal(&path, &identities, writer).and_then(|(record, mut writer)| {
            io::Write::flush(&mut writer)
                .map_err(|e| RigError::new(format!("the import stream closed: {e}")))?;
            Ok(record)
        });
        if let Err(err) = &result {
            // Abort the upload, so the runtime never forks a partial stream.
            let _ = tx.blocking_send(Err(io::Error::other(err.message.clone())));
        }
        result
    });
    let body = reqwest::Body::wrap_stream(futures_util::stream::unfold(rx, |mut rx| async {
        rx.recv().await.map(|chunk| (chunk, rx))
    }));
    let imported = block_on(client.import_overlay(name, body));
    let record = unsealer
        .join()
        .map_err(|_| RigError::new("the decryption thread panicked"))?;
    // A decryption failure explains a broken upload better than the upload.
    let record = record?;
    Ok((Some(record), imported?))
}

pub(crate) const CHUNK: usize = 256 * 1024;

/// A blocking writer feeding the async upload in chunks.
pub(crate) struct ChannelWriter {
    pub(crate) tx: tokio::sync::mpsc::Sender<io::Result<Vec<u8>>>,
    pub(crate) buf: Vec<u8>,
}

impl io::Write for ChannelWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(data);
        if self.buf.len() >= CHUNK {
            self.flush()?;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let chunk = std::mem::replace(&mut self.buf, Vec::with_capacity(CHUNK));
        self.tx
            .blocking_send(Ok(chunk))
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "the runtime closed the import"))
    }
}

/// `--to @prod` names a runner: encrypt to its pinned DID's key (it opens
/// the overlay itself). A runner saved without an identity, or `@local`, is
/// asked for one.
fn runner_recipients(to: &[String]) -> Result<Vec<String>, RigError> {
    let paths = Paths::from_env();
    let book = crate::runtime::book::load(&paths);
    to.iter()
        .map(|spec| {
            let Some(name) = spec.strip_prefix('@') else {
                return Ok(spec.clone());
            };
            if let Some(did) = book.get(name).and_then(|r| r.did.clone()) {
                return Ok(did);
            }
            let endpoint = crate::runtime::endpoint::resolve_flag(&paths, Some(name))?;
            let known =
                block_on(crate::runtime::client::RuntimeClient::new(endpoint)?.well_known())?;
            Ok(known.did)
        })
        .collect()
}

/// An overlay is useless where its base cannot be found: say so when the
/// base is not one this machine could hand to someone else.
fn warn_about_base(out: &Output, sealed: &Sealed) {
    let Some(digest) = &sealed.record.image_digest else {
        progress(
            out,
            &format!(
                "note: {} has no image digest (a workspace agent); the importer must be able to build {} itself",
                sealed.record.name.as_deref().unwrap_or(&sealed.record.session_id),
                sealed.record.agent
            ),
        );
        return;
    };
    let known = open_rig_db(Paths::from_env().data_dir())
        .ok()
        .and_then(|db| {
            rig_core::registry::local_images::find_local_pull(&db, &format!("x#{digest}")).ok()
        })
        .flatten();
    if known.is_none() {
        progress(
            out,
            &format!(
                "note: the base {} ({digest}) is not in this machine's inventory; whoever runs the overlay needs it from {}",
                sealed.record.agent, sealed.record.agent
            ),
        );
    }
}

fn staging_dir(output: &Path) -> PathBuf {
    let mut name = output.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".staging-{}", std::process::id()));
    output.with_file_name(name)
}

/// A blocking reader over chunks sent from the async download.
struct ChannelReader {
    rx: mpsc::Receiver<Vec<u8>>,
    chunk: Vec<u8>,
    at: usize,
}

impl Read for ChannelReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.at == self.chunk.len() {
            match self.rx.recv() {
                Ok(chunk) => {
                    self.chunk = chunk;
                    self.at = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let n = buf.len().min(self.chunk.len() - self.at);
        buf[..n].copy_from_slice(&self.chunk[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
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
    fn the_channel_reader_reassembles_chunks() {
        let (tx, rx) = mpsc::sync_channel(4);
        tx.send(b"hel".to_vec()).unwrap();
        tx.send(Vec::new()).unwrap();
        tx.send(b"lo".to_vec()).unwrap();
        drop(tx);
        let mut reader = ChannelReader {
            rx,
            chunk: Vec::new(),
            at: 0,
        };
        let mut text = String::new();
        reader.read_to_string(&mut text).unwrap();
        assert_eq!(text, "hello");
    }
}
