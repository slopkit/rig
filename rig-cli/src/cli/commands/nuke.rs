//! `rig nuke` — wipe local Rig state so install + first pull can be retested.
//!
//! Hidden behind `--confirm`. Mirrors `rig/src/lib/nuke.ts`: the ordered path
//! list is filtered through [`is_nuke_safe_path`] (never a host `/nix`, `/usr`,
//! or `/etc`) and deduped before anything is removed.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::core::error::RigError;
use crate::core::output::Output;
use crate::core::paths::Paths;

/// Read-only environment view. Production passes `std::env::var`; tests pass a
/// closure over a fixture map.
pub type EnvLookup<'a> = &'a dyn Fn(&str) -> Option<String>;

fn env_first(lookup: EnvLookup, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| lookup(key).filter(|value| !value.is_empty()))
}

fn home(lookup: EnvLookup) -> PathBuf {
    env_first(lookup, &["HOME"])
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn xdg(lookup: EnvLookup, key: &str, fallback: &str) -> PathBuf {
    env_first(lookup, &[key])
        .map(PathBuf::from)
        .unwrap_or_else(|| home(lookup).join(fallback))
}

fn data_dir(lookup: EnvLookup) -> PathBuf {
    env_first(lookup, &["RIG_DATA_DIR", "KIT_DATA_DIR"])
        .map(PathBuf::from)
        .unwrap_or_else(|| xdg(lookup, "XDG_DATA_HOME", ".local/share").join("rig"))
}

fn config_dir(lookup: EnvLookup) -> PathBuf {
    env_first(lookup, &["RIG_CONFIG_DIR", "KIT_CONFIG_DIR"])
        .map(PathBuf::from)
        .unwrap_or_else(|| xdg(lookup, "XDG_CONFIG_HOME", ".config").join("rig"))
}

fn cache_dir(lookup: EnvLookup) -> PathBuf {
    xdg(lookup, "XDG_CACHE_HOME", ".cache").join("rig")
}

fn rig_bin(lookup: EnvLookup) -> PathBuf {
    env_first(lookup, &["RIG_BIN"])
        .map(PathBuf::from)
        .unwrap_or_else(|| home(lookup).join(".local/bin/rig"))
}

fn nix_bin(lookup: EnvLookup) -> PathBuf {
    env_first(lookup, &["RIG_NIX_BIN"])
        .map(PathBuf::from)
        .unwrap_or_else(|| home(lookup).join(".local/bin/nix"))
}

fn nix_portable_home(lookup: EnvLookup) -> PathBuf {
    env_first(lookup, &["NP_LOCATION"])
        .map(PathBuf::from)
        .unwrap_or_else(|| home(lookup).join(".nix-portable"))
}

/// Collapse a leading `//` (or longer) run to a single `/`, matching POSIX
/// treatment of `//` before the denylist check.
fn normalize_leading_slashes(text: &str) -> String {
    match text.strip_prefix("//") {
        Some(rest) => format!("/{}", rest.trim_start_matches('/')),
        None => text.to_string(),
    }
}

/// Refuse host Nix and other system trees.
///
/// Rejects `.`/`..` components outright (so `/nix/..` cannot bypass the check)
/// and normalizes a leading `//` before comparing against the denylist, then
/// re-checks the lexically normalized form.
pub fn is_nuke_safe_path(path: &Path) -> bool {
    let Some(text) = path.to_str() else {
        return false;
    };
    // Check the raw string, not `Path::components`: the latter normalizes away
    // a leading `.` (e.g. `/./nix` becomes `/nix`).
    if text
        .split('/')
        .any(|segment| segment == "." || segment == "..")
    {
        return false;
    }
    let text = normalize_leading_slashes(text);
    if text.is_empty() || text == "/" {
        return false;
    }
    for prefix in ["/nix", "/usr", "/etc"] {
        if text == prefix || text.starts_with(&format!("{prefix}/")) {
            return false;
        }
    }
    true
}

/// Ordered, filtered, deduped local paths that `rig nuke` may remove.
pub fn collect_paths(lookup: EnvLookup) -> Vec<PathBuf> {
    let nix = nix_bin(lookup);
    let nix_dir = nix.parent().map(Path::to_path_buf);

    let mut raw: Vec<PathBuf> = vec![
        data_dir(lookup),
        config_dir(lookup),
        cache_dir(lookup),
        rig_bin(lookup),
        nix.clone(),
    ];
    if let Some(dir) = &nix_dir {
        raw.push(dir.join("nix-store"));
        raw.push(dir.join("nix-build"));
        raw.push(dir.join("nix-instantiate"));
    }
    if let Some(value) = env_first(lookup, &["RIG_NIX_HOME"]) {
        raw.push(PathBuf::from(value));
    }
    if let Some(value) = env_first(lookup, &["RIG_NIX_CACHE_DIR"]) {
        raw.push(PathBuf::from(value));
    }
    if let Some(value) = env_first(lookup, &["RIG_CACHE_DIR", "KIT_CACHE_DIR"]) {
        raw.push(PathBuf::from(value));
    }
    raw.push(nix_portable_home(lookup));

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for path in raw {
        if !is_nuke_safe_path(&path) || seen.contains(&path) {
            continue;
        }
        seen.insert(path.clone());
        out.push(path);
    }
    out
}

fn remove_path(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(err) => Err(err),
    }
}

/// Remove every safe, existing path recursively. Returns the paths removed.
pub fn nuke_local(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut removed = Vec::new();
    for path in paths {
        if !is_nuke_safe_path(path) || !path.exists() {
            continue;
        }
        if remove_path(path).is_ok() {
            removed.push(path.clone());
        }
    }
    removed
}

pub fn run(out: &Output, confirm: bool) -> i32 {
    if !confirm {
        out.error(&RigError::new("rig nuke requires --confirm"));
        return 1;
    }

    // Stop the background runtime first; it may already be down.
    let paths = Paths::from_env();
    let _ = crate::runtime::supervisor::stop(&paths);

    let lookup = |key: &str| std::env::var(key).ok().filter(|value| !value.is_empty());
    let removed = nuke_local(&collect_paths(&lookup));

    if removed.is_empty() {
        out.human("nothing to remove");
    } else {
        for path in &removed {
            out.human(&format!("removed {}", path.display()));
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup_from(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: std::collections::HashMap<String, String> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect();
        move |key: &str| map.get(key).cloned()
    }

    fn paths(values: &[&str]) -> Vec<PathBuf> {
        values.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn collect_paths_uses_the_reference_order_with_defaults() {
        let lookup = lookup_from(&[("HOME", "/home/u")]);
        assert_eq!(
            collect_paths(&lookup),
            paths(&[
                "/home/u/.local/share/rig",
                "/home/u/.config/rig",
                "/home/u/.cache/rig",
                "/home/u/.local/bin/rig",
                "/home/u/.local/bin/nix",
                "/home/u/.local/bin/nix-store",
                "/home/u/.local/bin/nix-build",
                "/home/u/.local/bin/nix-instantiate",
                "/home/u/.nix-portable",
            ])
        );
    }

    #[test]
    fn collect_paths_honors_overrides_and_kit_fallbacks() {
        let lookup = lookup_from(&[
            ("HOME", "/home/u"),
            ("RIG_DATA_DIR", "/rig-data"),
            ("XDG_CONFIG_HOME", "/xdg-config"),
            ("XDG_CACHE_HOME", "/xdg-cache"),
            ("RIG_BIN", "/opt/rig"),
            ("RIG_NIX_BIN", "/opt/nix"),
            ("RIG_NIX_HOME", "/nix-home"),
            ("KIT_CACHE_DIR", "/kit-cache"),
            ("NP_LOCATION", "/np"),
        ]);
        assert_eq!(
            collect_paths(&lookup),
            paths(&[
                "/rig-data",
                "/xdg-config/rig",
                "/xdg-cache/rig",
                "/opt/rig",
                "/opt/nix",
                "/opt/nix-store",
                "/opt/nix-build",
                "/opt/nix-instantiate",
                "/nix-home",
                "/kit-cache",
                "/np",
            ])
        );
    }

    #[test]
    fn collect_paths_dedupes_keeping_first_occurrence() {
        let lookup = lookup_from(&[
            ("HOME", "/home/u"),
            ("RIG_NIX_BIN", "/home/u/.local/bin/rig"),
            ("RIG_NIX_HOME", "/home/u/.local/share/rig"),
        ]);
        assert_eq!(
            collect_paths(&lookup),
            paths(&[
                "/home/u/.local/share/rig",
                "/home/u/.config/rig",
                "/home/u/.cache/rig",
                "/home/u/.local/bin/rig",
                "/home/u/.local/bin/nix-store",
                "/home/u/.local/bin/nix-build",
                "/home/u/.local/bin/nix-instantiate",
                "/home/u/.nix-portable",
            ])
        );
    }

    #[test]
    fn collect_paths_drops_unsafe_system_paths() {
        let lookup = lookup_from(&[
            ("HOME", "/home/u"),
            ("RIG_DATA_DIR", "/nix"),
            ("RIG_CONFIG_DIR", "/usr"),
            ("RIG_CACHE_DIR", "/etc"),
            ("RIG_NIX_BIN", "/nix/store/x/bin/nix"),
            ("RIG_NIX_HOME", "/nix/var/nix"),
            ("RIG_NIX_CACHE_DIR", "/etc/nix"),
            ("NP_LOCATION", "/usr/local/nix-portable"),
        ]);
        assert_eq!(
            collect_paths(&lookup),
            paths(&["/home/u/.cache/rig", "/home/u/.local/bin/rig"])
        );
    }

    #[test]
    fn is_nuke_safe_path_rejects_system_trees() {
        for unsafe_path in [
            "",
            "/",
            "/nix",
            "/nix/",
            "/nix/store",
            "/usr",
            "/usr/bin",
            "/etc",
            "/etc/passwd",
        ] {
            assert!(
                !is_nuke_safe_path(Path::new(unsafe_path)),
                "should be unsafe: {unsafe_path:?}"
            );
        }
        for safe_path in ["/home/u/rig", "/tmp/rig", "/nixfoo", "relative"] {
            assert!(
                is_nuke_safe_path(Path::new(safe_path)),
                "should be safe: {safe_path:?}"
            );
        }
    }

    #[test]
    fn is_nuke_safe_path_rejects_dot_components_and_double_slash_bypasses() {
        for unsafe_path in [
            "/nix/..",
            "/nix/../..",
            "/usr/..",
            "/etc/./passwd",
            "/./nix",
            "//nix",
            "///nix",
            "//nix/store",
            "//usr",
            "//etc",
            "//",
            "..",
            "/..",
        ] {
            assert!(
                !is_nuke_safe_path(Path::new(unsafe_path)),
                "should be unsafe: {unsafe_path:?}"
            );
        }
        // A leading `//` is normalized, not rejected by itself.
        assert!(is_nuke_safe_path(Path::new("//home/u/rig")));
        assert!(is_nuke_safe_path(Path::new("//tmp/rig")));
    }

    #[test]
    fn nuke_local_removes_existing_safe_paths_only() {
        let base = std::env::temp_dir().join(format!("rig-nuke-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let first = base.join("first");
        let second = base.join("second");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();

        let removed = nuke_local(&[
            first.clone(),
            PathBuf::from("/nix"),
            base.join("missing"),
            second.clone(),
        ]);

        assert_eq!(removed, vec![first.clone(), second.clone()]);
        assert!(!first.exists());
        assert!(!second.exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
