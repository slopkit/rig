//! Where rig keeps its state, and the lexical path arithmetic that goes with it.
//!
//! [`Paths`] resolves a location from the environment. [`normalize_lexical`] is
//! the same kind of decision made purely on the spelling of a path: it is what
//! `rig publish` uses to prove a layer's imports stay inside the layer, and what
//! `rig workspace new` uses to turn a typed target into an absolute one.

use std::path::{Component, Path, PathBuf};

use super::env::env_first;

#[derive(Debug, Clone)]
pub struct Paths {
    config: PathBuf,
    data: PathBuf,
    cache: PathBuf,
    connect_override: Option<PathBuf>,
}

fn home() -> PathBuf {
    env_first(&["HOME"])
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn xdg(env: &str, fallback: &str) -> PathBuf {
    env_first(&[env])
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(fallback))
}

impl Paths {
    pub fn with_home(
        config: impl Into<PathBuf>,
        data: impl Into<PathBuf>,
        cache: impl Into<PathBuf>,
    ) -> Self {
        Self {
            config: config.into(),
            data: data.into(),
            cache: cache.into(),
            connect_override: None,
        }
    }

    pub fn from_env() -> Self {
        let config = env_first(&["RIG_CONFIG_DIR", "KIT_CONFIG_DIR"])
            .map(PathBuf::from)
            .unwrap_or_else(|| xdg("XDG_CONFIG_HOME", ".config").join("rig"));
        let data = env_first(&["RIG_DATA_DIR", "KIT_DATA_DIR"])
            .map(PathBuf::from)
            .unwrap_or_else(|| xdg("XDG_DATA_HOME", ".local/share").join("rig"));
        let cache = env_first(&["RIG_CACHE_DIR", "KIT_CACHE_DIR"])
            .map(PathBuf::from)
            .unwrap_or_else(|| xdg("XDG_CACHE_HOME", ".cache").join("rig"));
        let connect_override =
            env_first(&["RIG_RUNTIME_CONNECT", "KIT_RUNTIME_CONNECT"]).map(PathBuf::from);
        Self {
            config,
            data,
            cache,
            connect_override,
        }
    }

    pub fn config_dir(&self) -> &Path {
        &self.config
    }
    pub fn data_dir(&self) -> &Path {
        &self.data
    }
    pub fn cache_dir(&self) -> &Path {
        &self.cache
    }
    pub fn cert_dir(&self) -> PathBuf {
        self.config.join("certs")
    }
    pub fn runtimes_path(&self) -> PathBuf {
        self.config.join("runtimes.json")
    }
    pub fn runtime_connect_path(&self) -> PathBuf {
        self.connect_override
            .clone()
            .unwrap_or_else(|| self.config.join("runtime.json"))
    }
    pub fn runtime_pid_path(&self) -> PathBuf {
        self.config.join("runtime.pid")
    }
    pub fn runtime_log_path(&self) -> PathBuf {
        self.config.join("runtime.log")
    }
    pub fn runtime_bin_cache_dir(&self, version: &str) -> PathBuf {
        self.cache.join("runtime").join(version)
    }
    pub fn analytics_install_id_path(&self) -> PathBuf {
        self.data.join("analytics-install-id")
    }
}

/// Process-wide paths resolved from the environment. Later phases read this.
pub fn paths() -> Paths {
    Paths::from_env()
}

/// Resolve `.` and `..` lexically, the way Node's `path.resolve` does, without
/// touching the filesystem.
///
/// Absolute components reset the result and `..` never walks above the root
/// (`/a/..` is `/`, `/..` is `/`); a leading `..` on a relative path stays, and a
/// path that normalizes away entirely is `.`. Nothing is resolved through links:
/// the caller gets a spelling it can compare with, which is what containment
/// checks need.
///
/// This is the one normalizer: `rig publish` compares a layer import against the
/// layer root with it, and `rig workspace new` turns a typed target into an
/// absolute path with it. A second copy would let the two disagree about where a
/// path points.
pub fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                // Clamp at the filesystem root (`/a/..` → `/`), but keep a
                // leading `..` for a relative path, matching `path.resolve`.
                if !out.pop() && !out.has_root() {
                    out.push("..");
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_paths_from_explicit_bases() {
        let p = Paths::with_home("/cfg", "/data", "/cache");
        assert_eq!(p.cert_dir(), std::path::Path::new("/cfg/certs"));
        assert_eq!(
            p.runtimes_path(),
            std::path::Path::new("/cfg/runtimes.json")
        );
        assert_eq!(
            p.runtime_connect_path(),
            std::path::Path::new("/cfg/runtime.json")
        );
        assert_eq!(
            p.runtime_pid_path(),
            std::path::Path::new("/cfg/runtime.pid")
        );
        assert_eq!(
            p.runtime_log_path(),
            std::path::Path::new("/cfg/runtime.log")
        );
        assert_eq!(
            p.runtime_bin_cache_dir("1.2.3"),
            std::path::Path::new("/cache/runtime/1.2.3")
        );
        assert_eq!(
            p.analytics_install_id_path(),
            std::path::Path::new("/data/analytics-install-id")
        );
    }

    #[test]
    fn lexical_normalization_resolves_dot_and_dotdot() {
        assert_eq!(
            normalize_lexical(Path::new("/a/b/../c/./d")),
            PathBuf::from("/a/c/d")
        );
        assert_eq!(
            normalize_lexical(Path::new("/a/b/../c")),
            PathBuf::from("/a/c")
        );
        assert_eq!(
            normalize_lexical(Path::new("/a/./b")),
            PathBuf::from("/a/b")
        );
        assert_eq!(
            normalize_lexical(Path::new("a/../../b")),
            PathBuf::from("../b")
        );
        assert_eq!(normalize_lexical(Path::new("../x")), PathBuf::from("../x"));
        // `..` never escapes the filesystem root.
        assert_eq!(normalize_lexical(Path::new("/..")), PathBuf::from("/"));
        assert_eq!(normalize_lexical(Path::new("/a/..")), PathBuf::from("/"));
        assert_eq!(
            normalize_lexical(Path::new("/a/b/../../..")),
            PathBuf::from("/")
        );
        // A path that normalizes away entirely is the current directory.
        assert_eq!(normalize_lexical(Path::new("")), PathBuf::from("."));
        assert_eq!(normalize_lexical(Path::new("a/..")), PathBuf::from("."));
    }
}
