//! `nix copy` wrappers for the local `file://` binary cache.
//!
//! A publish writes store paths into a local file cache once, then uploads that
//! cache to S3. Pulls realize store paths from a substituter into a dest store.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::bin::resolve_nix;
use crate::command;
use crate::narinfo::{narinfo_value, store_path_hash};
use crate::process::failure_detail;
use crate::store_path;
use crate::Error;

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
    let mut argv = command::prefix(nix);
    argv.push("copy".to_string());
    argv.push("--to".to_string());
    argv.push(format!("file://{}", cache_dir.to_string_lossy()));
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
    let mut argv = command::prefix(nix);
    argv.push("--log-format".to_string());
    argv.push("internal-json".to_string());
    argv.push("-v".to_string());
    argv.push("copy".to_string());
    argv.push("--option".to_string());
    argv.push("require-sigs".to_string());
    argv.push("false".to_string());
    argv.push("--from".to_string());
    argv.push(substituter.to_string());
    argv.push("--to".to_string());
    argv.push(format!("local?root={}", dest_store_root.to_string_lossy()));
    argv.extend(store_paths.iter().cloned());
    argv
}

/// `nix copy --from <substituter> --to <dest_url>` for exactly `store_paths`
/// (and the references `dest_url` lacks). The caller decides what is missing:
/// a session overlay's store is not a chroot to look into.
pub fn copy_from_cache_to(
    substituter: &str,
    dest_url: &str,
    store_paths: &[String],
) -> Result<(), Error> {
    if store_paths.is_empty() {
        return Ok(());
    }
    store_path::check_all(store_paths)?;
    let nix = resolve_nix()?;
    let mut argv = copy_from_cache_argv(&nix, substituter, Path::new("/"), store_paths);
    let to = argv
        .iter()
        .position(|arg| arg == "--to")
        .expect("copy argv names --to");
    argv[to + 1] = dest_url.to_string();
    run_nix(&argv, "nix copy")
}

/// `nix path-info --json --recursive --store <substituter>`: every path in the
/// closure of `store_paths` with the NAR hash the cache records for it.
pub fn closure_nar_hashes(
    substituter: &str,
    store_paths: &[String],
) -> Result<Vec<(String, String)>, Error> {
    if store_paths.is_empty() {
        return Ok(Vec::new());
    }
    store_path::check_all(store_paths)?;
    let nix = resolve_nix()?;
    let mut argv = command::prefix(&nix);
    argv.extend(
        [
            "path-info",
            "--json",
            "--recursive",
            "--option",
            "require-sigs",
            "false",
            "--store",
            substituter,
        ]
        .into_iter()
        .map(String::from),
    );
    argv.extend(store_paths.iter().cloned());
    let output = command::run(&argv, &command::cache_dir(), None)?;
    if !output.status.success() {
        return Err(Error::new(format!(
            "nix path-info on {substituter} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    parse_path_info_hashes(&String::from_utf8_lossy(&output.stdout))
}

/// `nix path-info --json` prints an array of `{path, narHash}` (nix < 2.19)
/// or an object keyed by path (newer nix, Lix).
pub fn parse_path_info_hashes(json: &str) -> Result<Vec<(String, String)>, Error> {
    let value: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| Error::new(format!("nix path-info printed invalid JSON: {e}")))?;
    let mut out = Vec::new();
    match value {
        serde_json::Value::Array(items) => {
            for item in items {
                if let (Some(path), Some(hash)) = (
                    item.get("path").and_then(|v| v.as_str()),
                    item.get("narHash").and_then(|v| v.as_str()),
                ) {
                    out.push((path.to_string(), hash.to_string()));
                }
            }
        }
        serde_json::Value::Object(map) => {
            for (path, info) in map {
                if let Some(hash) = info.get("narHash").and_then(|v| v.as_str()) {
                    out.push((path, hash.to_string()));
                }
            }
        }
        _ => {
            return Err(Error::new(
                "nix path-info printed neither an array nor an object",
            ))
        }
    }
    Ok(out)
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

/// Copy `store_paths` into the local file cache (skips when already present).
pub fn copy_to_cache(cache_dir: &Path, store_paths: &[String]) -> Result<(), Error> {
    std::fs::create_dir_all(cache_dir).map_err(|e| {
        Error::new(format!(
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
    // A dangling narinfo (present, but its NAR was never written/uploaded)
    // makes `nix copy --to` treat the path as already present and skip it, so
    // the cache can never self-heal. Drop the incomplete narinfo(s) in each
    // path's closure first so `nix copy` rewrites them from the local store.
    let mut seen = BTreeSet::new();
    for path in store_paths {
        prune_dangling_hash(cache_dir, &store_path_hash(path), &mut seen);
    }
    let nix = resolve_nix()?;
    let argv = copy_to_cache_argv(&nix, cache_dir, store_paths);
    run_nix(&argv, "nix copy")
}

/// Remove narinfos whose NAR file is absent, walking `References:` so a broken
/// dependency is repaired too, not just the requested path.
fn prune_dangling_hash(cache_dir: &Path, hash: &str, seen: &mut BTreeSet<String>) {
    if !seen.insert(hash.to_string()) {
        return;
    }
    let narinfo = cache_dir.join(format!("{hash}.narinfo"));
    let Ok(text) = std::fs::read_to_string(&narinfo) else {
        return;
    };
    if let Some(references) = narinfo_value(&text, "References:") {
        for reference in references.split_whitespace() {
            prune_dangling_hash(cache_dir, reference, seen);
        }
    }
    let dangling = match narinfo_value(&text, "URL:") {
        Some(url) => !cache_dir.join(&url).exists(),
        None => true,
    };
    if dangling {
        let _ = std::fs::remove_file(&narinfo);
    }
}

/// Delete `store_paths` and every path that refers to them from the store at
/// `store_url` (a chroot `local?root=…`), live or not. Returns what was
/// deleted. The paths that refer to a path were built against its content,
/// so they go with it.
pub fn delete_with_referrers(
    store_url: &str,
    store_paths: &[String],
) -> Result<Vec<String>, Error> {
    if store_paths.is_empty() {
        return Ok(Vec::new());
    }
    let nix_store = resolve_nix()?.with_file_name("nix-store");
    let base = |args: &[&str]| {
        let mut argv = vec![nix_store.to_string_lossy().into_owned()];
        argv.extend(["--store", store_url].iter().map(|s| s.to_string()));
        argv.extend(args.iter().map(|s| s.to_string()));
        argv
    };
    let mut query = base(&["--query", "--referrers-closure"]);
    query.extend(store_paths.iter().cloned());
    let output = command::run(&query, &command::cache_dir(), None)?;
    if !output.status.success() {
        return Err(Error::new(format!(
            "nix-store --query --referrers-closure failed: {}",
            failure_detail(&output)
        )));
    }
    let closure: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("/nix/store/"))
        .map(String::from)
        .collect();
    let mut delete = base(&["--delete", "--ignore-liveness"]);
    delete.extend(closure.iter().cloned());
    let output = command::run(&delete, &command::cache_dir(), None)?;
    if !output.status.success() {
        return Err(Error::new(format!(
            "nix-store --delete failed: {}",
            failure_detail(&output)
        )));
    }
    Ok(closure)
}

/// Realize `store_paths` into `<dest_store_root>/nix/store`, skipping present
/// paths. Returns the realized path of the first store path.
pub fn copy_from_cache(
    substituter: &str,
    dest_store_root: &Path,
    store_paths: &[String],
) -> Result<String, Error> {
    if store_paths.is_empty() {
        return Err(Error::new("nix copy from cache: no store paths"));
    }
    store_path::check_all(store_paths)?;
    std::fs::create_dir_all(dest_store_root).map_err(|e| {
        Error::new(format!(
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

fn run_nix(argv: &[String], label: &str) -> Result<(), Error> {
    let output = command::run(argv, &command::cache_dir(), None)?;
    if output.status.success() {
        return Ok(());
    }
    Err(Error::new(format!(
        "{label} failed: {}",
        failure_detail(&output)
    )))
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
            {
                let mut expected = command::prefix(Path::new("/nix/bin/nix"));
                expected.extend(s(&[
                    "copy",
                    "--to",
                    "file:///cache",
                    "/nix/store/a",
                    "/nix/store/b",
                ]));
                expected
            }
        );
    }

    #[test]
    fn path_info_hashes_read_both_json_shapes() {
        let old = r#"[{"path":"/nix/store/a-x","narHash":"sha256:abc"}]"#;
        let new = r#"{"/nix/store/a-x":{"narHash":"sha256-xyz"},"/nix/store/b-y":null}"#;
        assert_eq!(
            parse_path_info_hashes(old).unwrap(),
            [("/nix/store/a-x".to_string(), "sha256:abc".to_string())]
        );
        assert_eq!(
            parse_path_info_hashes(new).unwrap(),
            [("/nix/store/a-x".to_string(), "sha256-xyz".to_string())]
        );
        assert!(parse_path_info_hashes("3").is_err());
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
            {
                let mut expected = command::prefix(Path::new("/nix/bin/nix"));
                expected.extend(s(&[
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
                ]));
                expected
            }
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

    #[test]
    fn prune_drops_dangling_narinfo_and_keeps_complete() {
        let tmp = TempDir::new("prune");
        let dangling = "0123456789abcdef0123456789abcdef";
        let complete = "fedcba9876543210fedcba9876543210";
        fs::write(
            tmp.path().join(format!("{dangling}.narinfo")),
            "URL: nar/missing.nar.xz\n",
        )
        .unwrap();
        fs::create_dir_all(tmp.path().join("nar")).unwrap();
        fs::write(
            tmp.path().join(format!("{complete}.narinfo")),
            "URL: nar/present.nar.xz\n",
        )
        .unwrap();
        fs::write(tmp.path().join("nar/present.nar.xz"), b"x").unwrap();

        let mut seen = BTreeSet::new();
        prune_dangling_hash(tmp.path(), dangling, &mut seen);
        prune_dangling_hash(tmp.path(), complete, &mut seen);

        assert!(!tmp.path().join(format!("{dangling}.narinfo")).exists());
        assert!(tmp.path().join(format!("{complete}.narinfo")).exists());
    }

    #[test]
    fn prune_walks_references_to_a_dangling_dependency() {
        let tmp = TempDir::new("prune-refs");
        let root = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let dep = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        // Root itself is complete, but its dependency's NAR is missing.
        fs::write(
            tmp.path().join(format!("{root}.narinfo")),
            format!("URL: nar/root.nar.xz\nReferences: {dep}\n"),
        )
        .unwrap();
        fs::create_dir_all(tmp.path().join("nar")).unwrap();
        fs::write(tmp.path().join("nar/root.nar.xz"), b"x").unwrap();
        fs::write(
            tmp.path().join(format!("{dep}.narinfo")),
            "URL: nar/dep.nar.xz\n",
        )
        .unwrap();

        let mut seen = BTreeSet::new();
        prune_dangling_hash(tmp.path(), root, &mut seen);

        assert!(tmp.path().join(format!("{root}.narinfo")).exists());
        assert!(!tmp.path().join(format!("{dep}.narinfo")).exists());
    }
}
