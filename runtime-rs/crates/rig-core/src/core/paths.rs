use std::path::{Path, PathBuf};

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
}
