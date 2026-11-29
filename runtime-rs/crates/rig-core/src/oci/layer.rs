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
    let compressed = HashingWriter::new(out);
    let mut encoder = zstd::stream::Encoder::new(compressed, ZSTD_LEVEL)?;
    encoder.include_checksum(false)?;
    let diff_id = {
        let hashing = HashingWriter::new(&mut encoder);
        let mut builder = tar::Builder::new(hashing);
        append_store_path(&mut builder, source, store_path)?;
        builder.into_inner()?.finish().1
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
pub fn tar_store_path<W: Write>(source: &Path, store_path: &str, out: W) -> io::Result<String> {
    let hashing = HashingWriter::new(out);
    let mut builder = tar::Builder::new(hashing);
    append_store_path(&mut builder, source, store_path)?;
    Ok(builder.into_inner()?.finish().1)
}

fn append_store_path<W: Write>(
    builder: &mut tar::Builder<W>,
    source: &Path,
    store_path: &str,
) -> io::Result<()> {
    let name = store_path_base(store_path)?;
    // The parents are part of every layer, identical in each, so a layer
    // unpacks on its own.
    for dir in ["nix/", "nix/store/"] {
        let mut header = base_header(tar::EntryType::Directory, 0o555);
        builder.append_data(&mut header, dir, io::empty())?;
    }
    append_entry(builder, source, &format!("nix/store/{name}"))
}

fn append_entry<W: Write>(
    builder: &mut tar::Builder<W>,
    path: &Path,
    name: &str,
) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    let kind = meta.file_type();
    if kind.is_symlink() {
        let target = fs::read_link(path)?;
        let mut header = base_header(tar::EntryType::Symlink, 0o777);
        builder.append_link(&mut header, name, &target)?;
    } else if kind.is_dir() {
        let mut header = base_header(tar::EntryType::Directory, 0o555);
        builder.append_data(&mut header, format!("{name}/"), io::empty())?;
        let mut children: Vec<_> = fs::read_dir(path)?
            .map(|entry| entry.map(|e| e.file_name()))
            .collect::<io::Result<_>>()?;
        children.sort_by(|a, b| a.as_encoded_bytes().cmp(b.as_encoded_bytes()));
        for child in children {
            let child_name = format!("{name}/{}", child.to_string_lossy());
            append_entry(builder, &path.join(&child), &child_name)?;
        }
    } else if kind.is_file() {
        let mode = if is_executable(&meta) { 0o555 } else { 0o444 };
        let mut header = base_header(tar::EntryType::Regular, mode);
        header.set_size(meta.len());
        let file = fs::File::open(path)?;
        builder.append_data(&mut header, name, file)?;
    } else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "{} is not a file, directory or symlink; a store path holds nothing else",
                path.display()
            ),
        ));
    }
    Ok(())
}

fn base_header(kind: tar::EntryType, mode: u32) -> tar::Header {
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
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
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
struct HashingWriter<W: Write> {
    inner: W,
    hasher: Sha256,
    size: u64,
}

impl<W: Write> HashingWriter<W> {
    fn new(inner: W) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
            size: 0,
        }
    }

    fn finish(self) -> (W, String, u64) {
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
        "sha256:7d05893206e798ca05f7bbdc9cb668ae74a5eb78bb00eaf49f0215a6b1e6e34c";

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
