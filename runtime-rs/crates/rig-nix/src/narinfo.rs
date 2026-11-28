//! The `narinfo` file format, as the binary cache writes it and reads it back.
//!
//! A binary cache stores one `narinfo` per store path, named by the hash part of
//! that path: the first 32 characters of its basename. Everything above the
//! `nix copy` layer has to agree on that name and on the field spelling
//! (`StorePath:`, `FileSize:`, `References:`, `URL:`), because two different
//! programs depend on it. `rig publish` writes those files and reads them back to
//! fill in card sizes; `cache` decides whether a path is already present by
//! looking for `<hash>.narinfo` and walking its references.
//!
//! The format lived in two places before: the writer in `rig-cli`'s publish
//! module and the reader in the `nix::cache` module. A field rename, or a change
//! to how the key is derived, could land in one and not the other, and the only
//! symptom is a pull that silently re-copies or a card whose size is wrong. Both
//! now call this module.

/// The hash part of a store path: its basename, cut to 32 characters.
///
/// This is the narinfo file name (`<hash>.narinfo`) and the spelling a
/// `References:` line uses. A value that is already a bare hash comes back as
/// itself, which is why the fallback is the whole input.
pub fn store_path_hash(store_path: &str) -> String {
    let base = store_path
        .rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or(store_path);
    base.chars().take(32).collect()
}

/// Value of the first `prefix`-named field in a narinfo file: `"FileSize:"` →
/// `"123"`. The prefix carries its colon, so a `URL:` read cannot match a
/// `StorePath:` line.
pub fn narinfo_value(text: &str, prefix: &str) -> Option<String> {
    text.lines()
        .find_map(|line| line.strip_prefix(prefix))
        .map(|value| value.trim().to_string())
}

/// One narinfo file's fields, as publish needs them: sizes from
/// `FileSize:`, and the NAR a cache has to carry from `URL:`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NarinfoEntry {
    /// Hash of the store path this file describes (`""` when the file names none).
    pub hash: String,
    /// `FileSize:`, or `0` when the field is missing or unparseable.
    pub file_size: u64,
    /// `References:`, each already cut to its 32-character hash.
    pub references: Vec<String>,
    /// `StorePath:`, absent in a hand-written or truncated file.
    pub store_path: Option<String>,
    /// `URL:`, the NAR file beside the narinfo (`nar/<hash>.nar.xz`).
    pub url: Option<String>,
}

/// Read a narinfo file's text into the fields publish counts.
pub fn parse_narinfo(text: &str) -> NarinfoEntry {
    let store_path = narinfo_value(text, "StorePath:");
    let file_size: u64 = narinfo_value(text, "FileSize:")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let references: Vec<String> = narinfo_value(text, "References:")
        .unwrap_or_default()
        .split_whitespace()
        .filter(|reference| !reference.is_empty())
        .map(|reference| reference.chars().take(32).collect())
        .collect();
    NarinfoEntry {
        hash: store_path
            .as_deref()
            .map(store_path_hash)
            .unwrap_or_default(),
        file_size,
        references,
        store_path,
        url: narinfo_value(text, "URL:"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_is_the_basename_cut_to_thirty_two() {
        assert_eq!(
            store_path_hash("/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-x"),
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
        );
        assert_eq!(store_path_hash("/nix/store/x/"), "x");
        assert_eq!(store_path_hash("already-a-hash"), "already-a-hash");
    }

    #[test]
    fn fields_are_read_by_prefix() {
        let text = "StorePath: /nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-x\n\
                    FileSize: 20\n\
                    References: cccccccccccccccccccccccccccccccc\n\
                    URL: nar/0123456789abcdef.nar.xz\n";
        let entry = parse_narinfo(text);
        assert_eq!(entry.hash, "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
        assert_eq!(entry.file_size, 20);
        assert_eq!(entry.references, vec!["cccccccccccccccccccccccccccccccc"]);
        assert_eq!(entry.url.as_deref(), Some("nar/0123456789abcdef.nar.xz"));
        assert_eq!(
            entry.store_path.as_deref(),
            Some("/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-x")
        );
    }

    #[test]
    fn a_truncated_file_reads_as_empty() {
        let entry = parse_narinfo("");
        assert_eq!(entry, NarinfoEntry::default());
        assert_eq!(parse_narinfo("FileSize: not-a-number\n").file_size, 0);
    }
}
