//! Build/version metadata baked at compile time by `build.rs`.

/// Replace with the values baked by `build.rs`.
pub struct BuildInfo {
    pub version: &'static str,
    pub date: &'static str,
    pub sha: &'static str,
}

pub const BUILD_INFO: BuildInfo = BuildInfo {
    version: env!("RIG_RELEASE_VERSION"),
    date: env!("RIG_BUILD_DATE"),
    sha: env!("RIG_BUILD_SHA"),
};

/// Runtime contract version baked from `runtime/package.json` (see spec §6).
pub const RUNTIME_VERSION: &str = env!("RIG_RUNTIME_VERSION");

pub fn format_version(info: &BuildInfo) -> String {
    format!(
        "version: {}\nbuilt: {}\ncommit: {}",
        info.version, info.date, info.sha
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_release_build_and_commit_on_separate_lines() {
        let info = BuildInfo {
            version: "1.2.3",
            date: "2026-10-02T00:00:00Z",
            sha: "abc123",
        };
        assert_eq!(
            format_version(&info),
            "version: 1.2.3\nbuilt: 2026-10-02T00:00:00Z\ncommit: abc123"
        );
    }
}
