//! `nix flake prefetch`: the one argv, and the fields its JSON carries.
//!
//! Three call sites asked Nix to resolve a flake ref into a store path — a layer
//! archive from a card, a locked input while publishing, and a local layer
//! directory — and each spelled the flags itself and read the answer its own way.
//! The flags and the shape live here, so a flag `flake prefetch` starts requiring,
//! or a field it renames, is one edit on both sides of the tree. The other Nix
//! invocations (`nix hash path`, publish's fallback) still spell their own flags.

use std::path::Path;

use serde::Deserialize;

/// The exact `nix flake prefetch --json <target>` argv.
pub fn argv(nix: &Path, target: &str) -> Vec<String> {
    vec![
        nix.to_string_lossy().into_owned(),
        "--extra-experimental-features".to_string(),
        "nix-command".to_string(),
        "--extra-experimental-features".to_string(),
        "flakes".to_string(),
        "flake".to_string(),
        "prefetch".to_string(),
        "--json".to_string(),
        target.to_string(),
    ]
}

/// What `nix flake prefetch --json` prints, as far as rig reads it.
///
/// The fields are flat: `storePath`, and the SRI lock under `hash` (newer Nix
/// spells the same value `narHash`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Prefetch {
    /// Where the ref was realized.
    pub store_path: Option<String>,
    /// The SRI lock, `sha256-…`.
    pub hash: Option<String>,
    /// The same lock under its other spelling.
    pub nar_hash: Option<String>,
}

impl Prefetch {
    /// The lock as Nix printed it: `hash` when present, else `narHash`, whatever
    /// the value looks like.
    ///
    /// `registry::pull` compares this against the card's own `narHash` and
    /// reports both sides on a mismatch, so it must not reinterpret the value.
    /// [`Prefetch::hash`] is the filtered read a publish needs.
    pub fn lock_hash(&self) -> Option<&str> {
        self.hash.as_deref().or(self.nar_hash.as_deref())
    }

    /// The SRI lock this flake resolves to, from either spelling.
    ///
    /// A card's `narHash` must be a `sha256-…` value, so anything else reads as
    /// absent: the caller then builds the flake itself rather than pinning junk.
    pub fn hash(&self) -> Option<String> {
        [self.hash.as_deref(), self.nar_hash.as_deref()]
            .into_iter()
            .flatten()
            .find(|value| value.starts_with("sha256-"))
            .map(str::to_string)
    }
}

/// Read a prefetch's JSON. A body that is not this shape is the caller's error to
/// word, so it stays a `serde` error here.
pub fn parse(stdout: &[u8]) -> Result<Prefetch, serde_json::Error> {
    serde_json::from_slice(stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argv_puts_the_target_last() {
        assert_eq!(
            argv(Path::new("/nix/bin/nix"), "path:/tmp/layer"),
            vec![
                "/nix/bin/nix",
                "--extra-experimental-features",
                "nix-command",
                "--extra-experimental-features",
                "flakes",
                "flake",
                "prefetch",
                "--json",
                "path:/tmp/layer",
            ]
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>()
        );
    }

    #[test]
    fn parse_reads_the_flat_fields() {
        let parsed = parse(br#"{"storePath":"/nix/store/x","hash":"sha256-abc"}"#).expect("parses");
        assert_eq!(parsed.store_path.as_deref(), Some("/nix/store/x"));
        assert_eq!(parsed.hash().as_deref(), Some("sha256-abc"));
    }

    #[test]
    fn lock_hash_takes_hash_first_and_leaves_the_value_alone() {
        let both = parse(br#"{"hash":"abc","narHash":"sha256-def"}"#).expect("parses");
        assert_eq!(both.lock_hash(), Some("abc"));
        assert_eq!(both.hash().as_deref(), Some("sha256-def"));
    }

    #[test]
    fn hash_falls_back_to_nar_hash_and_needs_an_sri_value() {
        let nar_only = parse(br#"{"narHash":"sha256-def"}"#).expect("parses");
        assert_eq!(nar_only.hash().as_deref(), Some("sha256-def"));
        let not_sri = parse(br#"{"hash":"abc"}"#).expect("parses");
        assert_eq!(not_sri.hash(), None);
    }
}
