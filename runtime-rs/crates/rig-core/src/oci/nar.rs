//! Turn a store-path layer (the tar [`crate::oci::layer`] writes) into the
//! NAR nix hashes and imports, in one pass and without unpacking.
//!
//! The layer encoder writes a depth-first walk with each directory's children
//! sorted by bytes, which is exactly NAR order, so entries map one to one onto
//! NAR nodes. A tar in any other order is refused rather than reordered: the
//! NAR hash check would catch it anyway, with a less useful message.

use std::io::{self, Read, Write};

/// Write the NAR of the store path `base` (`<hash>-<name>`) found in `tar`.
pub fn tar_to_nar<R: Read, W: Write>(tar: R, base: &str, out: W) -> io::Result<()> {
    let mut archive = tar::Archive::new(tar);
    let mut nar = Nar {
        out,
        open: Vec::new(),
        root_last: None,
        root_seen: false,
        root_is_dir: false,
    };
    nar.str(b"nix-archive-1")?;
    let prefix = format!("nix/store/{base}");
    for entry in archive.entries()? {
        let mut entry = entry?;
        let raw = entry.path_bytes().into_owned();
        let path = raw.strip_suffix(b"/").unwrap_or(&raw);
        if path == b"nix" || path == b"nix/store" {
            continue;
        }
        let Some(rel) = path.strip_prefix(prefix.as_bytes()) else {
            return Err(invalid(format!(
                "layer entry {} is outside {prefix}",
                String::from_utf8_lossy(path)
            )));
        };
        if !rel.is_empty() && rel[0] != b'/' {
            return Err(invalid(format!(
                "layer entry {} is outside {prefix}",
                String::from_utf8_lossy(path)
            )));
        }
        let parts: Vec<Vec<u8>> = rel
            .split(|&b| b == b'/')
            .filter(|part| !part.is_empty())
            .map(<[u8]>::to_vec)
            .collect();
        nar.entry(&mut entry, &parts)?;
    }
    nar.finish()
}

fn invalid(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

struct OpenDir {
    name: Vec<u8>,
    last_child: Option<Vec<u8>>,
}

struct Nar<W: Write> {
    out: W,
    /// Open directories below the root, outermost first. The root, when it
    /// is a directory, is open while `root_is_dir` and has no name.
    open: Vec<OpenDir>,
    /// The last child written directly under the root.
    root_last: Option<Vec<u8>>,
    root_seen: bool,
    root_is_dir: bool,
}

impl<W: Write> Nar<W> {
    fn str(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.out.write_all(&(bytes.len() as u64).to_le_bytes())?;
        self.out.write_all(bytes)?;
        self.pad(bytes.len() as u64)
    }

    fn pad(&mut self, len: u64) -> io::Result<()> {
        let rem = (len % 8) as usize;
        if rem != 0 {
            self.out.write_all(&[0u8; 8][..8 - rem])?;
        }
        Ok(())
    }

    fn entry<R: Read>(&mut self, entry: &mut tar::Entry<R>, parts: &[Vec<u8>]) -> io::Result<()> {
        let display = || {
            parts
                .iter()
                .map(|p| String::from_utf8_lossy(p).into_owned())
                .collect::<Vec<_>>()
                .join("/")
        };
        if parts.is_empty() {
            if self.root_seen {
                return Err(invalid("the store path appears twice in its layer".into()));
            }
            self.root_seen = true;
            return self.node(entry, true);
        }
        if !self.root_seen || !self.root_is_dir {
            return Err(invalid(format!("{} has no parent directory", display())));
        }
        let depth = parts.len() - 1;
        // Close directories the walk has left.
        while self.open.len() > depth {
            self.open.pop();
            self.str(b")")?; // directory node
            self.str(b")")?; // its entry
        }
        let ancestors_match = self.open.len() == depth
            && self
                .open
                .iter()
                .zip(parts)
                .all(|(open, part)| &open.name == part);
        if !ancestors_match {
            return Err(invalid(format!(
                "{} is out of order in its layer; it was not written by rig",
                display()
            )));
        }
        let name = parts[depth].clone();
        if !self.accept_child(&name) {
            return Err(invalid(format!(
                "{} is out of order in its layer; it was not written by rig",
                display()
            )));
        }
        self.str(b"entry")?;
        self.str(b"(")?;
        self.str(b"name")?;
        self.str(&name)?;
        self.str(b"node")?;
        let is_dir = entry.header().entry_type().is_dir();
        self.node(entry, false)?;
        if is_dir {
            self.open.push(OpenDir {
                name,
                last_child: None,
            });
        } else {
            self.str(b")")?; // entry
        }
        Ok(())
    }

    /// Children of one directory must come in strictly increasing order.
    fn accept_child(&mut self, name: &[u8]) -> bool {
        let slot = match self.open.last_mut() {
            Some(parent) => &mut parent.last_child,
            None => &mut self.root_last,
        };
        if slot.as_deref().is_some_and(|last| last >= name) {
            return false;
        }
        *slot = Some(name.to_vec());
        true
    }

    fn node<R: Read>(&mut self, entry: &mut tar::Entry<R>, root: bool) -> io::Result<()> {
        let header = entry.header();
        let kind = header.entry_type();
        self.str(b"(")?;
        self.str(b"type")?;
        if kind.is_dir() {
            self.str(b"directory")?;
            if root {
                self.root_is_dir = true;
            }
            // Left open: children follow, `finish` or a later entry closes it.
            return Ok(());
        }
        if kind.is_symlink() {
            let target = entry
                .link_name_bytes()
                .ok_or_else(|| invalid("a symlink without a target".into()))?
                .into_owned();
            self.str(b"symlink")?;
            self.str(b"target")?;
            self.str(&target)?;
            return self.str(b")");
        }
        if kind.is_file() {
            let executable = header.mode()? & 0o111 != 0;
            let size = header.size()?;
            self.str(b"regular")?;
            if executable {
                self.str(b"executable")?;
                self.str(b"")?;
            }
            self.str(b"contents")?;
            self.out.write_all(&size.to_le_bytes())?;
            let copied = io::copy(&mut entry.take(size), &mut self.out)?;
            if copied != size {
                return Err(invalid("a layer file ended early".into()));
            }
            self.pad(size)?;
            return self.str(b")");
        }
        Err(invalid(format!(
            "unsupported entry type {:?} in a store-path layer",
            kind
        )))
    }

    fn finish(mut self) -> io::Result<()> {
        if !self.root_seen {
            return Err(invalid("the layer does not contain its store path".into()));
        }
        while self.open.pop().is_some() {
            self.str(b")")?;
            self.str(b")")?;
        }
        if self.root_is_dir {
            self.str(b")")?;
        }
        self.out.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oci::layer::tar_store_path;
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};

    const BASE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-demo";

    /// A reference NAR serializer over a directory, written independently of
    /// the tar path: sorted children, the same node grammar.
    fn dump(path: &std::path::Path, out: &mut Vec<u8>) {
        fn s(out: &mut Vec<u8>, b: &[u8]) {
            out.extend((b.len() as u64).to_le_bytes());
            out.extend(b);
            out.extend(std::iter::repeat_n(0u8, (8 - b.len() % 8) % 8));
        }
        let meta = fs::symlink_metadata(path).unwrap();
        s(out, b"(");
        s(out, b"type");
        if meta.file_type().is_symlink() {
            s(out, b"symlink");
            s(out, b"target");
            s(
                out,
                fs::read_link(path).unwrap().as_os_str().as_encoded_bytes(),
            );
        } else if meta.is_dir() {
            s(out, b"directory");
            let mut names: Vec<_> = fs::read_dir(path)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            names.sort_by(|a, b| a.as_encoded_bytes().cmp(b.as_encoded_bytes()));
            for name in names {
                s(out, b"entry");
                s(out, b"(");
                s(out, b"name");
                s(out, name.as_encoded_bytes());
                s(out, b"node");
                dump(&path.join(&name), out);
                s(out, b")");
            }
        } else {
            s(out, b"regular");
            if meta.permissions().mode() & 0o111 != 0 {
                s(out, b"executable");
                s(out, b"");
            }
            s(out, b"contents");
            s(out, &fs::read(path).unwrap());
        }
        s(out, b")");
    }

    fn nar_via_tar(source: &std::path::Path) -> Vec<u8> {
        let mut tar = Vec::new();
        tar_store_path(source, &format!("/nix/store/{BASE}"), &mut tar).unwrap();
        let mut nar = Vec::new();
        tar_to_nar(&tar[..], BASE, &mut nar).unwrap();
        nar
    }

    #[test]
    fn a_tree_round_trips_to_the_reference_nar() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(BASE);
        // `python3` and `python3.11` sort differently by full path and by
        // name: the case a full-path order would get wrong.
        for sub in ["lib/python3", "lib/python3.11", "lib/python3-x", "bin"] {
            fs::create_dir_all(root.join(sub)).unwrap();
        }
        fs::write(root.join("lib/python3/a.py"), b"print(1)\n").unwrap();
        fs::write(root.join("lib/python3.11/b.py"), b"").unwrap();
        fs::write(root.join("lib/python3-x/c"), vec![7u8; 13]).unwrap();
        fs::write(root.join("bin/tool"), b"#!/bin/sh\n").unwrap();
        fs::set_permissions(root.join("bin/tool"), fs::Permissions::from_mode(0o755)).unwrap();
        symlink("../lib/python3/a.py", root.join("bin/link")).unwrap();
        // Targets and names the tar crate would normalize or truncate.
        symlink(".././lib//python3/./a.py", root.join("bin/odd")).unwrap();
        let long = "x".repeat(120);
        symlink(format!("../{long}"), root.join("bin/long-target")).unwrap();
        fs::create_dir_all(root.join("share").join(&long)).unwrap();
        fs::write(root.join("share").join(&long).join("f"), b"deep").unwrap();

        let mut want = Vec::new();
        {
            let mut s = |b: &[u8]| {
                want.extend((b.len() as u64).to_le_bytes());
                want.extend(b);
                want.extend(std::iter::repeat_n(0u8, (8 - b.len() % 8) % 8));
            };
            s(b"nix-archive-1");
        }
        dump(&root, &mut want);
        assert_eq!(nar_via_tar(&root), want);
    }

    #[test]
    fn a_single_file_and_a_symlink_store_path_work() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        fs::write(&file, b"hello").unwrap();
        let mut want = Vec::new();
        want.extend(13u64.to_le_bytes());
        want.extend(b"nix-archive-1\0\0\0");
        dump(&file, &mut want);
        assert_eq!(nar_via_tar(&file), want);

        let link = dir.path().join("link");
        symlink("/nix/store/x-y", &link).unwrap();
        let mut want = Vec::new();
        want.extend(13u64.to_le_bytes());
        want.extend(b"nix-archive-1\0\0\0");
        dump(&link, &mut want);
        assert_eq!(nar_via_tar(&link), want);
    }

    #[test]
    fn a_foreign_order_is_refused() {
        let mut tar = tar::Builder::new(Vec::new());
        for (path, kind) in [
            (format!("nix/store/{BASE}/"), tar::EntryType::Directory),
            (format!("nix/store/{BASE}/b"), tar::EntryType::Regular),
            (format!("nix/store/{BASE}/a"), tar::EntryType::Regular),
        ] {
            let mut header = crate::oci::layer::base_header(kind, 0o444);
            tar.append_data(&mut header, path, io::empty()).unwrap();
        }
        let tar = tar.into_inner().unwrap();
        let err = tar_to_nar(&tar[..], BASE, Vec::new()).unwrap_err();
        assert!(err.to_string().contains("out of order"), "{err}");
    }
}
