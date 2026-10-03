//! `nix copy` wrappers for the local `file://` binary cache.
//!
//! A publish writes store paths into a local file cache once, then uploads that
//! cache to S3. Pulls realize store paths from a substituter into a dest store.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::core::error::RigError;
use crate::nix::bin::resolve_nix;

/// `$RIG_NIX_CACHE_DIR` → `$XDG_CACHE_HOME/rig/nix-cache` → `~/.cache/rig/nix-cache`.
pub fn default_cache_dir() -> PathBuf {
    default_cache_dir_from(
        |key| std::env::var(key).ok().filter(|value| !value.is_empty()),
        || std::env::var("HOME").ok().filter(|value| !value.is_empty()),
    )
}

fn default_cache_dir_from(
    env: impl Fn(&str) -> Option<String>,
    home: impl Fn() -> Option<String>,
) -> PathBuf {
    if let Some(dir) = env("RIG_NIX_CACHE_DIR") {
        return PathBuf::from(dir);
    }
    match env("XDG_CACHE_HOME") {
        Some(xdg) => Path::new(&xdg).join("rig").join("nix-cache"),
        None => {
            let base = home().unwrap_or_else(|| "/".to_string());
            Path::new(&base)
                .join(".cache")
                .join("rig")
                .join("nix-cache")
        }
    }
}

/// The exact `nix copy --to file://<cacheDir>` argv.
pub fn copy_to_cache_argv(nix: &Path, cache_dir: &Path, store_paths: &[String]) -> Vec<String> {
    let mut argv = vec![
        nix.to_string_lossy().into_owned(),
        "--extra-experimental-features".to_string(),
        "nix-command flakes".to_string(),
        "copy".to_string(),
        "--to".to_string(),
        format!("file://{}", cache_dir.to_string_lossy()),
    ];
    argv.extend(store_paths.iter().cloned());
    argv
}

/// The exact `nix copy --from <substituter> --to local?root=<dest>` argv.
pub fn copy_from_cache_argv(
    nix: &Path,
    substituter: &str,
    dest_store_root: &Path,
    store_paths: &[String],
) -> Vec<String> {
    let mut argv = vec![
        nix.to_string_lossy().into_owned(),
        "--extra-experimental-features".to_string(),
        "nix-command flakes".to_string(),
        "--log-format".to_string(),
        "internal-json".to_string(),
        "-v".to_string(),
        "copy".to_string(),
        "--option".to_string(),
        "require-sigs".to_string(),
        "false".to_string(),
        "--from".to_string(),
        substituter.to_string(),
        "--to".to_string(),
        format!("local?root={}", dest_store_root.to_string_lossy()),
    ];
    argv.extend(store_paths.iter().cloned());
    argv
}

/// Content type for a file in the binary cache.
pub fn content_type_for_cache_file(path: &Path) -> &'static str {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    if name.ends_with(".narinfo") || name == "nix-cache-info" {
        "text/plain"
    } else if name.ends_with(".nar.xz") || name.ends_with(".nar") {
        "application/x-nix-nar"
    } else {
        "application/octet-stream"
    }
}

/// True when `storePath` (and its referenced closure) is present in the file cache.
pub fn file_cache_has_store_path(cache_dir: &Path, store_path: &str) -> bool {
    let hash = store_path_hash(store_path);
    file_cache_has_hash(cache_dir, &hash, &mut BTreeSet::new())
}

fn store_path_hash(store_path: &str) -> String {
    store_basename(store_path).chars().take(32).collect()
}

fn file_cache_has_hash(cache_dir: &Path, hash: &str, seen: &mut BTreeSet<String>) -> bool {
    if !seen.insert(hash.to_string()) {
        return true;
    }
    let Ok(text) = std::fs::read_to_string(cache_dir.join(format!("{hash}.narinfo"))) else {
        return false;
    };
    if let Some(url) = narinfo_value(&text, "URL:") {
        if !cache_dir.join(url).exists() {
            return false;
        }
    }
    match narinfo_value(&text, "References:") {
        None => true,
        Some(references) => references
            .split_whitespace()
            .all(|reference| file_cache_has_hash(cache_dir, reference, seen)),
    }
}

fn narinfo_value(text: &str, prefix: &str) -> Option<String> {
    text.lines()
        .find_map(|line| line.strip_prefix(prefix))
        .map(|value| value.trim().to_string())
}

/// Copy `store_paths` into the local file cache (skips when already present).
pub fn copy_to_cache(cache_dir: &Path, store_paths: &[String]) -> Result<(), RigError> {
    std::fs::create_dir_all(cache_dir).map_err(|e| {
        RigError::new(format!(
            "failed to create cache dir {}: {e}",
            cache_dir.display()
        ))
    })?;
    if store_paths
        .iter()
        .all(|path| file_cache_has_store_path(cache_dir, path))
    {
        return Ok(());
    }
    let nix = resolve_nix()?;
    let argv = copy_to_cache_argv(&nix, cache_dir, store_paths);
    run_nix(&argv, "nix copy")
}

/// Realize `store_paths` into `<dest_store_root>/nix/store`, skipping present
/// paths. Returns the realized path of the first store path.
pub fn copy_from_cache(
    substituter: &str,
    dest_store_root: &Path,
    store_paths: &[String],
) -> Result<String, RigError> {
    if store_paths.is_empty() {
        return Err(RigError::new("nix copy from cache: no store paths"));
    }
    std::fs::create_dir_all(dest_store_root).map_err(|e| {
        RigError::new(format!(
            "failed to create {}: {e}",
            dest_store_root.display()
        ))
    })?;
    let realized_of = |path: &str| {
        dest_store_root
            .join("nix")
            .join("store")
            .join(store_basename(path))
    };
    let missing: Vec<String> = store_paths
        .iter()
        .filter(|path| !realized_of(path).exists())
        .cloned()
        .collect();
    let first = realized_of(&store_paths[0]).to_string_lossy().into_owned();
    if missing.is_empty() {
        return Ok(first);
    }
    let nix = resolve_nix()?;
    let argv = copy_from_cache_argv(&nix, substituter, dest_store_root, &missing);
    run_nix(&argv, "nix copy")?;
    Ok(first)
}

fn store_basename(store_path: &str) -> String {
    Path::new(store_path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(store_path)
        .to_string()
}

fn run_nix(argv: &[String], label: &str) -> Result<(), RigError> {
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]);
    crate::core::tls::apply_nix_tls(&mut command);
    let output = command
        .output()
        .map_err(|e| RigError::new(format!("failed to run nix: {e}")))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let detail = [stderr.trim(), stdout.trim()]
        .iter()
        .filter(|part| !part.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    let detail = if detail.is_empty() {
        format!("exit {}", output.status.code().unwrap_or(-1))
    } else {
        detail
    };
    Err(RigError::new(format!("{label} failed: {detail}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("rig-nix-cache-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn copy_to_cache_argv_matches_ts() {
        assert_eq!(
            copy_to_cache_argv(
                Path::new("/nix/bin/nix"),
                Path::new("/cache"),
                &s(&["/nix/store/a", "/nix/store/b"])
            ),
            vec![
                "/nix/bin/nix",
                "--extra-experimental-features",
                "nix-command flakes",
                "copy",
                "--to",
                "file:///cache",
                "/nix/store/a",
                "/nix/store/b",
            ]
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>()
        );
    }

    #[test]
    fn copy_from_cache_argv_matches_ts() {
        assert_eq!(
            copy_from_cache_argv(
                Path::new("/nix/bin/nix"),
                "https://repo.slopkit.dev/cache",
                Path::new("/data/store"),
                &s(&["/nix/store/a"])
            ),
            vec![
                "/nix/bin/nix",
                "--extra-experimental-features",
                "nix-command flakes",
                "--log-format",
                "internal-json",
                "-v",
                "copy",
                "--option",
                "require-sigs",
                "false",
                "--from",
                "https://repo.slopkit.dev/cache",
                "--to",
                "local?root=/data/store",
                "/nix/store/a",
            ]
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>()
        );
    }

    #[test]
    fn content_types_match_ts() {
        assert_eq!(
            content_type_for_cache_file(Path::new("abc.narinfo")),
            "text/plain"
        );
        assert_eq!(
            content_type_for_cache_file(Path::new("nix-cache-info")),
            "text/plain"
        );
        assert_eq!(
            content_type_for_cache_file(Path::new("abc.nar.xz")),
            "application/x-nix-nar"
        );
        assert_eq!(
            content_type_for_cache_file(Path::new("abc.nar")),
            "application/x-nix-nar"
        );
        assert_eq!(
            content_type_for_cache_file(Path::new("abc.log")),
            "application/octet-stream"
        );
    }

    #[test]
    fn default_cache_dir_prefers_rig_env() {
        let env = |key: &str| match key {
            "RIG_NIX_CACHE_DIR" => Some("/custom/cache".to_string()),
            "XDG_CACHE_HOME" => Some("/xdg".to_string()),
            _ => None,
        };
        let home = || Some("/home/agent".to_string());
        assert_eq!(
            default_cache_dir_from(env, home),
            PathBuf::from("/custom/cache")
        );
    }

    #[test]
    fn default_cache_dir_uses_xdg_then_home() {
        let env = |key: &str| match key {
            "XDG_CACHE_HOME" => Some("/xdg".to_string()),
            _ => None,
        };
        let home = || Some("/home/agent".to_string());
        assert_eq!(
            default_cache_dir_from(env, home),
            PathBuf::from("/xdg/rig/nix-cache")
        );

        let env = |_: &str| None;
        let home = || Some("/home/agent".to_string());
        assert_eq!(
            default_cache_dir_from(env, home),
            PathBuf::from("/home/agent/.cache/rig/nix-cache")
        );
    }

    #[test]
    fn file_cache_miss_without_narinfo() {
        let tmp = TempDir::new("miss");
        assert!(!file_cache_has_store_path(
            tmp.path(),
            "/nix/store/0123456789abcdef0123456789abcdef-target"
        ));
    }

    #[test]
    fn file_cache_hit_when_narinfo_and_url_exist() {
        let tmp = TempDir::new("hit");
        let hash = "0123456789abcdef0123456789abcdef";
        fs::write(
            tmp.path().join(format!("{hash}.narinfo")),
            "URL: nar/abc.nar.xz\n",
        )
        .unwrap();
        fs::create_dir_all(tmp.path().join("nar")).unwrap();
        fs::write(tmp.path().join("nar/abc.nar.xz"), b"x").unwrap();
        assert!(file_cache_has_store_path(
            tmp.path(),
            &format!("/nix/store/{hash}-target")
        ));
    }

    #[test]
    fn file_cache_miss_when_url_file_missing() {
        let tmp = TempDir::new("url-miss");
        let hash = "0123456789abcdef0123456789abcdef";
        fs::write(
            tmp.path().join(format!("{hash}.narinfo")),
            "URL: nar/abc.nar.xz\n",
        )
        .unwrap();
        assert!(!file_cache_has_store_path(
            tmp.path(),
            &format!("/nix/store/{hash}-target")
        ));
    }

    #[test]
    fn file_cache_follows_references() {
        let tmp = TempDir::new("refs");
        let root_hash = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let dep_hash = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        fs::write(
            tmp.path().join(format!("{root_hash}.narinfo")),
            format!("References: {dep_hash}\n"),
        )
        .unwrap();
        assert!(!file_cache_has_store_path(
            tmp.path(),
            &format!("/nix/store/{root_hash}-root")
        ));
        fs::write(tmp.path().join(format!("{dep_hash}.narinfo")), "\n").unwrap();
        assert!(file_cache_has_store_path(
            tmp.path(),
            &format!("/nix/store/{root_hash}-root")
        ));
    }
}
