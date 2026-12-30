//! What counts as a store path in data rig did not write.
//!
//! A card, an image config and a layer annotation name store paths, and those
//! become arguments of `nix copy` and names below a store directory. Nix reads
//! an argument that is not a store path as an option, a flake to evaluate or an
//! expression, and `..` leaves the store. So such a value is checked here before
//! anything uses it.

use crate::hash::NIX32;
use crate::Error;

/// Nix's own limit for the part after the hash.
const MAX_NAME: usize = 211;

/// `<hash>-<name>` of `/nix/store/<hash>-<name>`, refusing anything else: a
/// path below it, another store, an output (`^out`) or a flake attribute (`#x`).
pub fn base(store_path: &str) -> Result<&str, Error> {
    store_path
        .strip_prefix("/nix/store/")
        .filter(|base| {
            base.split_at_checked(32).is_some_and(|(hash, rest)| {
                hash.bytes().all(|b| NIX32.contains(&b))
                    && rest.strip_prefix('-').is_some_and(|name| {
                        (1..=MAX_NAME).contains(&name.len())
                            && name
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"+-._?=".contains(&b))
                    })
            })
        })
        .ok_or_else(|| {
            Error::new(format!(
                "{store_path:?} is not a /nix/store/<hash>-<name> path"
            ))
        })
}

/// [`base`] for every path of a list that becomes nix arguments.
pub fn check_all<'a>(store_paths: impl IntoIterator<Item = &'a String>) -> Result<(), Error> {
    store_paths
        .into_iter()
        .try_for_each(|path| base(path).map(drop))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_whole_store_path_passes() {
        let hash = "0123456789abcdfghijklmnpqrsvwxyz";
        for name in ["glibc-2.40", "a", "x+y_z?q=1.drv", ".hidden"] {
            let path = format!("/nix/store/{hash}-{name}");
            assert_eq!(base(&path).unwrap(), format!("{hash}-{name}"));
        }
        for refused in [
            "".to_string(),
            "/".into(),
            "--expr".into(),
            "nixpkgs#hello".into(),
            "/nix/store".into(),
            "/nix/store/".into(),
            "/nix/store/..".into(),
            "/nix/store/short-x".into(),
            format!("/nix/store/{hash}"),
            format!("/nix/store/{hash}-"),
            format!("/nix/store/{hash}-a/b"),
            format!("/nix/store/{hash}-a/"),
            format!("/nix/store/{hash}-a#b"),
            format!("/nix/store/{hash}-a^out"),
            format!("/nix/store/{hash}-a\nb"),
            format!("/nix/store/{hash}-a b"),
            format!("/nix/store/{hash}-{}", "n".repeat(212)),
            format!("/nix/store/{}-a", "e".repeat(32)),
            format!("/nix/store/é{hash}-a"),
            format!("/etc/{hash}-a"),
            format!(" /nix/store/{hash}-a"),
        ] {
            assert!(base(&refused).is_err(), "{refused:?}");
        }
    }
}
