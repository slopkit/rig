//! `rig session export`: a session as an encrypted overlay file.
//!
//! The runtime cuts the overlay (it owns the session and its turn queue) and
//! streams the plain parts over its authenticated API; this side encrypts
//! them as they arrive, so the plaintext never reaches the local disk. The
//! file names its base image by digest and never contains it.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use rig_core::oci::overlay::{keys, seal, Sealed};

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

fn export_with(
    out: &Output,
    client: &crate::runtime::client::RuntimeClient,
    args: &ExportArgs<'_>,
) -> Result<Sealed, RigError> {
    let recipients = keys::recipients(args.to, true)?;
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
