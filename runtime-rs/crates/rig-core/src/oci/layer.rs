//! One OCI layer per Nix store path, encoded deterministically.
//!
//! The same store path tars to the same bytes on every machine: entries are
//! sorted by name, owners are 0, every mtime is 1, and modes keep only what a
//! NAR keeps (directory, executable or not, symlink). That is what lets a
//! registry deduplicate the blob and lets an import compare a path by digest
//! before it unpacks anything.
//!
//! Paths inside the tar are `nix/store/<hash>-<name>/…`, so the layer unpacks
//! onto `/` the way a container runtime expects.

use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;

use sha2::{Digest, Sha256};

/// Media type of a store-path layer.
pub const LAYER_MEDIA_TYPE: &str = "application/vnd.oci.image.layer.v1.tar+zstd";

/// zstd level for layers. Fixed, single-threaded, so the compressed bytes
/// depend only on the input and the pinned zstd version.
pub const ZSTD_LEVEL: i32 = 9;

/// The result of encoding one store path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedLayer {
    /// `sha256:<hex>` of the compressed blob: the OCI layer digest.
    pub digest: String,
    /// Compressed size in bytes.
    pub size: u64,
    /// `sha256:<hex>` of the uncompressed tar: the OCI `diff_id`, independent
    /// of the zstd version.
    pub diff_id: String,
}

/// Tar `source` as `store_path` (`/nix/store/<hash>-<name>`), compress it, and
/// write the blob to `out`.
pub fn encode_store_path<W: Write>(
    source: &Path,
    store_path: &str,
    out: W,
) -> io::Result<EncodedLayer> {
    let name = store_path_base(store_path)?.to_string();
    encode_layer(out, |tree| {
        tree.store_parents()?;
        tree.tree(source, format!("nix/store/{name}").as_bytes(), Modes::Store)
    })
}

/// Compress the tar `write` produces and write the blob to `out`.
pub fn encode_layer<W: Write>(
    out: W,
    write: impl FnOnce(&mut TreeWriter) -> io::Result<()>,
) -> io::Result<EncodedLayer> {
    let compressed = HashingWriter::new(out);
    let mut encoder = zstd::stream::Encoder::new(compressed, ZSTD_LEVEL)?;
    encoder.include_checksum(false)?;
    let diff_id = {
        let sink: &mut dyn Write = &mut encoder;
        let mut tree = TreeWriter {
            tar: tar::Builder::new(HashingWriter::new(sink)),
        };
        write(&mut tree)?;
        tree.tar.into_inner()?.finish().1
    };
    let compressed = encoder.finish()?;
    let (_, digest, size) = compressed.finish();
    Ok(EncodedLayer {
        digest,
        size,
        diff_id,
    })
}

/// Write the uncompressed tar of a store path. Exposed for tests and for
/// tools that want the `diff_id` without compressing.
pub fn tar_store_path<W: Write>(source: &Path, store_path: &str, mut out: W) -> io::Result<String> {
    let name = store_path_base(store_path)?.to_string();
    let sink: &mut dyn Write = &mut out;
    let mut tree = TreeWriter {
        tar: tar::Builder::new(HashingWriter::new(sink)),
    };
    tree.store_parents()?;
    tree.tree(source, format!("nix/store/{name}").as_bytes(), Modes::Store)?;
    Ok(tree.tar.into_inner()?.finish().1)
}

/// Which permission bits a tree's entries get.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modes {
    /// Read-only, as a NAR keeps them: `0555` directories and executables,
    /// `0444` files.
    Store,
    /// Writable by the owner, for a home a container writes into: `0755`
    /// and `0644`.
    Writable,
}

impl Modes {
    fn dir(self) -> u32 {
        match self {
            Modes::Store => 0o555,
            Modes::Writable => 0o755,
        }
    }

    fn file(self, executable: bool) -> u32 {
        match (self, executable) {
            (Modes::Store, true) => 0o555,
            (Modes::Store, false) => 0o444,
            (Modes::Writable, true) => 0o755,
            (Modes::Writable, false) => 0o644,
        }
    }
}

/// Picks a different source for an entry of [`TreeWriter::tree_with`], by
/// its name relative to the top.
pub type Replace<'r> = dyn FnMut(&[u8], &Path) -> io::Result<Option<std::path::PathBuf>> + 'r;

/// Deterministic tar entries. Names and link targets are written as bytes,
/// never through `Path`: the tar crate's path helpers normalize (`.././a`
/// becomes `../a`), which would change the NAR a layer decodes to.
pub struct TreeWriter<'a> {
    tar: tar::Builder<HashingWriter<&'a mut dyn Write>>,
}

impl TreeWriter<'_> {
    /// `nix/` and `nix/store/`: part of every store layer, identical in each,
    /// so a layer unpacks on its own.
    pub fn store_parents(&mut self) -> io::Result<()> {
        self.dir(b"nix", 0o555)?;
        self.dir(b"nix/store", 0o555)
    }

    pub fn dir(&mut self, name: &[u8], mode: u32) -> io::Result<()> {
        let header = base_header(tar::EntryType::Directory, mode);
        let mut dir_name = name.to_vec();
        dir_name.push(b'/');
        append_named(&mut self.tar, header, &dir_name, io::empty())
    }

    pub fn symlink(&mut self, name: &[u8], target: &[u8]) -> io::Result<()> {
        let mut header = base_header(tar::EntryType::Symlink, 0o777);
        if target.len() > 100 {
            append_long(&mut self.tar, tar::EntryType::GNULongLink, target)?;
            header.set_link_name_literal(&target[..100])?;
        } else {
            header.set_link_name_literal(target)?;
        }
        append_named(&mut self.tar, header, name, io::empty())
    }

    pub fn file(&mut self, name: &[u8], mode: u32, bytes: &[u8]) -> io::Result<()> {
        let mut header = base_header(tar::EntryType::Regular, mode);
        header.set_size(bytes.len() as u64);
        append_named(&mut self.tar, header, name, bytes)
    }

    /// `path` and everything under it, as `name`, children sorted by bytes.
    pub fn tree(&mut self, path: &Path, name: &[u8], modes: Modes) -> io::Result<()> {
        self.tree_with(path, name, modes, &mut |_, _| Ok(None))
    }

    /// Like [`TreeWriter::tree`], but `replace` may substitute a different
    /// source for any entry below the top (by its name relative to `name`).
    pub fn tree_with(
        &mut self,
        path: &Path,
        name: &[u8],
        modes: Modes,
        replace: &mut Replace,
    ) -> io::Result<()> {
        self.entry(path, name, name.len(), modes, replace)
    }

    fn entry(
        &mut self,
        path: &Path,
        name: &[u8],
        top: usize,
        modes: Modes,
        replace: &mut Replace,
    ) -> io::Result<()> {
        let substitute = if name.len() > top {
            replace(&name[top + 1..], path)?
        } else {
            None
        };
        let path = substitute.as_deref().unwrap_or(path);
        let meta = fs::symlink_metadata(path)?;
        let kind = meta.file_type();
        if kind.is_symlink() {
            let target = fs::read_link(path)?;
            self.symlink(name, target.as_os_str().as_encoded_bytes())
        } else if kind.is_dir() {
            self.dir(name, modes.dir())?;
            let mut children: Vec<_> = fs::read_dir(path)?
                .map(|entry| entry.map(|e| e.file_name()))
                .collect::<io::Result<_>>()?;
            children.sort_by(|a, b| a.as_encoded_bytes().cmp(b.as_encoded_bytes()));
            for child in children {
                let mut child_name = name.to_vec();
                child_name.push(b'/');
                child_name.extend_from_slice(child.as_encoded_bytes());
                let child_path = path.join(&child);
                if substitute.is_some() {
                    // A substitute is copied as it is; nothing under it is replaced.
                    self.entry(&child_path, &child_name, usize::MAX, modes, &mut |_, _| {
                        Ok(None)
                    })?;
                } else {
                    self.entry(&child_path, &child_name, top, modes, replace)?;
                }
            }
            Ok(())
        } else if kind.is_file() {
            let mut header = base_header(tar::EntryType::Regular, modes.file(is_executable(&meta)));
            header.set_size(meta.len());
            let file = fs::File::open(path)?;
            append_named(&mut self.tar, header, name, file)
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{} is not a file, directory or symlink; a store path holds nothing else",
                    path.display()
                ),
            ))
        }
    }
}

/// Append an entry whose name is raw bytes, with a GNU long-name record
/// first when it does not fit the header.
fn append_named<W: Write, R: Read>(
    builder: &mut tar::Builder<W>,
    mut header: tar::Header,
    name: &[u8],
    data: R,
) -> io::Result<()> {
    if name.len() > 100 {
        append_long(builder, tar::EntryType::GNULongName, name)?;
        header.as_old_mut().name.copy_from_slice(&name[..100]);
    } else {
        let field = &mut header.as_old_mut().name;
        field.fill(0);
        field[..name.len()].copy_from_slice(name);
    }
    header.set_cksum();
    builder.append(&header, data)
}

/// A `././@LongLink` record carrying `value` (NUL-terminated) for the next
/// entry's name or link target.
fn append_long<W: Write>(
    builder: &mut tar::Builder<W>,
    kind: tar::EntryType,
    value: &[u8],
) -> io::Result<()> {
    let mut header = base_header(kind, 0o644);
    let field = &mut header.as_old_mut().name;
    field.fill(0);
    field[..13].copy_from_slice(b"././@LongLink");
    header.set_size(value.len() as u64 + 1);
    header.set_cksum();
    builder.append(&header, value.chain(&[0u8][..]))
}

pub(crate) fn base_header(kind: tar::EntryType, mode: u32) -> tar::Header {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(kind);
    header.set_mode(mode);
    header.set_uid(0);
    header.set_gid(0);
    header.set_mtime(1);
    header.set_size(0);
    let _ = header.set_username("");
    let _ = header.set_groupname("");
    header
}

#[cfg(unix)]
fn is_executable(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_meta: &fs::Metadata) -> bool {
    false
}

/// `<hash>-<name>` of `/nix/store/<hash>-<name>`, refusing anything else.
pub fn store_path_base(store_path: &str) -> io::Result<&str> {
    let base = store_path
        .strip_prefix("/nix/store/")
        .filter(|rest| !rest.is_empty() && !rest.contains('/'))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("'{store_path}' is not a /nix/store/<hash>-<name> path"),
            )
        })?;
    let valid_hash = base.len() > 33
        && base.as_bytes()[32] == b'-'
        && base[..32]
            .bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase());
    if !valid_hash {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("'{store_path}' does not start with a 32-character store hash"),
        ));
    }
    Ok(base)
}

/// `sha256:<hex>` of a byte slice.
pub fn sha256_digest(bytes: &[u8]) -> String {
    format!("sha256:{}", crate::core::digest::sha256_hex(bytes))
}

/// `sha256:<hex>` of everything a reader yields.
pub fn sha256_reader<R: Read>(mut reader: R) -> io::Result<(String, u64)> {
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let n = reader.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
        size += n as u64;
    }
    Ok((format!("sha256:{}", hex::encode(hasher.finalize())), size))
}

/// A writer that hashes and counts what passes through it.
pub(crate) struct HashingWriter<W: Write> {
    inner: W,
    hasher: Sha256,
    size: u64,
}

impl<W: Write> HashingWriter<W> {
    pub(crate) fn new(inner: W) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
            size: 0,
        }
    }

    pub(crate) fn finish(self) -> (W, String, u64) {
        let digest = format!("sha256:{}", hex::encode(self.hasher.finalize()));
        (self.inner, digest, self.size)
    }
}

impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        self.size += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STORE_PATH: &str = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-fixture";

    /// A fixed tree: a nested directory, an executable, a long name, and a
    /// symlink, written with deliberately odd host modes and mtimes.
    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::create_dir_all(root.join("share/doc")).unwrap();
        fs::write(root.join("bin/hello"), "#!/bin/sh\necho hello\n").unwrap();
        fs::write(root.join("share/doc/README"), "fixture\n").unwrap();
        let long = "x".repeat(140);
        fs::write(root.join("share").join(&long), "long name\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(root.join("bin/hello"), fs::Permissions::from_mode(0o750)).unwrap();
            fs::set_permissions(
                root.join("share/doc/README"),
                fs::Permissions::from_mode(0o640),
            )
            .unwrap();
            std::os::unix::fs::symlink("../share/doc/README", root.join("bin/readme")).unwrap();
        }
        dir
    }

    #[test]
    fn the_same_tree_encodes_to_the_same_bytes() {
        let a = fixture();
        let b = fixture();
        let mut first = Vec::new();
        let mut second = Vec::new();
        let one = encode_store_path(a.path(), STORE_PATH, &mut first).unwrap();
        let two = encode_store_path(b.path(), STORE_PATH, &mut second).unwrap();
        assert_eq!(one, two);
        assert_eq!(first, second);
        assert_eq!(one.size, first.len() as u64);
        assert_eq!(one.digest, sha256_digest(&first));
    }

    #[cfg(unix)]
    #[test]
    fn the_uncompressed_tar_matches_a_fixed_digest() {
        // Pinned so a change to the encoding — entry order, a header field —
        // fails here instead of silently changing every published digest.
        let tree = fixture();
        let mut tar = Vec::new();
        let diff_id = tar_store_path(tree.path(), STORE_PATH, &mut tar).unwrap();
        assert_eq!(diff_id, sha256_digest(&tar));
        assert_eq!(
            diff_id, PINNED_DIFF_ID,
            "the store-path tar encoding changed"
        );
    }

    const PINNED_DIFF_ID: &str =
        "sha256:6fb7409e93d149216ec0e1a10f60d493e123ee275ebc533a43b22eced7115ba6";

    #[test]
    fn entries_are_sorted_normalised_and_rooted_at_nix_store() {
        let tree = fixture();
        let mut tar = Vec::new();
        tar_store_path(tree.path(), STORE_PATH, &mut tar).unwrap();
        let mut archive = tar::Archive::new(&tar[..]);
        let mut seen = Vec::new();
        for entry in archive.entries().unwrap() {
            let entry = entry.unwrap();
            let header = entry.header();
            assert_eq!(header.mtime().unwrap(), 1);
            assert_eq!(header.uid().unwrap(), 0);
            let path = entry.path().unwrap().to_string_lossy().into_owned();
            let mode = header.mode().unwrap();
            if path.ends_with("bin/hello") {
                assert_eq!(mode, 0o555);
            }
            if path.ends_with("doc/README") {
                assert_eq!(mode, 0o444);
            }
            seen.push(path);
        }
        let base = "nix/store/0123456789abcdfghijklmnpqrsvwxyz-fixture";
        assert_eq!(seen[0], "nix/");
        assert_eq!(seen[1], "nix/store/");
        assert_eq!(seen[2], format!("{base}/"));
        assert_eq!(seen[3], format!("{base}/bin/"));
        assert_eq!(seen[4], format!("{base}/bin/hello"));
        assert!(seen.iter().any(|p| p.ends_with(&"x".repeat(140))));
    }

    #[test]
    fn only_store_paths_are_encoded() {
        assert!(store_path_base("/nix/store/0123456789abcdfghijklmnpqrsvwxyz-ok").is_ok());
        assert!(store_path_base("/tmp/x").is_err());
        assert!(store_path_base("/nix/store/short-name").is_err());
        assert!(store_path_base("/nix/store/0123456789abcdfghijklmnpqrsvwxyz-ok/sub").is_err());
    }
}
