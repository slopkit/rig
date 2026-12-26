//! One T3 server per version for the whole runner.
//!
//! T3 desktop's SSH launcher sends a runner script on the exec channel's stdin
//! that downloads `t3-<version>-<platform>.tar.gz` (about 520 MB unpacked)
//! into `$HOME/.t3/runtime/versions/<version>` unless that directory already
//! holds the `t3` binary and an `.install-complete` naming the version. Every
//! home session doing that would fill the runner's disk, so the runtime reads
//! the script's version and release base URL ([`parse_launcher`]), keeps one
//! unpacked copy per version in `$RIG_DATA_DIR/cache/t3/<version>/`
//! ([`T3Cache::ensure`]), and binds every complete copy read-only at the
//! launcher's path in each entry of a `t3-env` session ([`T3Cache::binds`]).
//! The launcher then finds its runtime ready and skips the download.
//!
//! A script without a recognizable version, a base URL off the allow-list or a
//! failed fill changes nothing: the launcher downloads into the session's own
//! home as it does on any host.

use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use rig_core::core::error::RigError;
use sha2::{Digest, Sha256};

/// How much of the exec channel's stdin the runtime reads for the script.
pub const SCAN_BYTES: usize = 64 * 1024;

/// T3's own release downloads (`CLI_RELEASE_DEFAULT_BASE_URL`).
pub const DEFAULT_RELEASE_BASE: &str = "https://github.com/pingdotgg/t3code/releases/download";

/// Where the launcher looks for an unpacked runtime, inside the session.
pub const GUEST_VERSIONS: &str = "/home/agent/.t3/runtime/versions";

/// The launcher's marker of a finished install.
const MARKER: &str = ".install-complete";

/// Largest `SHA256SUMS` and archive the runtime downloads.
const MAX_SUMS_BYTES: u64 = 1024 * 1024;
const MAX_ARCHIVE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Complete versions GC always keeps, newest first.
const KEEP_NEWEST: usize = 2;

/// What the launcher's runner script asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub version: String,
    /// The release base URL, without a trailing `/` (the script's
    /// `T3_RELEASE_BASE_URL`; files live under `<base>/v<version>/`).
    pub base_url: String,
}

/// The version and release base URL in the first [`SCAN_BYTES`] of `head`:
/// the `T3_ARCHIVE_VERSION='…'` and `T3_RELEASE_BASE_URL='…'` lines the
/// launcher fills its placeholders with (`shellSingleQuote`). A value in any
/// other quoting, or a version that is not one exact SemVer (the launcher's
/// own rule), reads as nothing.
pub fn parse_launcher(head: &[u8]) -> Option<Launch> {
    let head = &head[..head.len().min(SCAN_BYTES)];
    let text = String::from_utf8_lossy(head);
    let mut version = None;
    let mut base_url = None;
    for line in text.lines() {
        if version.is_none() {
            if let Some(value) = line.strip_prefix("T3_ARCHIVE_VERSION=") {
                version = Some(single_quoted(value)?);
            }
        }
        if base_url.is_none() {
            if let Some(value) = line.strip_prefix("T3_RELEASE_BASE_URL=") {
                base_url = Some(single_quoted(value)?);
            }
        }
    }
    let version = version.filter(|v| valid_version(v))?;
    let base_url = base_url?.trim_end_matches('/').to_string();
    if base_url.is_empty() {
        return None;
    }
    Some(Launch { version, base_url })
}

/// `'value'` with no quote inside, else `None`.
fn single_quoted(raw: &str) -> Option<String> {
    let inner = raw.trim_end().strip_prefix('\'')?.strip_suffix('\'')?;
    (!inner.contains('\'')).then(|| inner.to_string())
}

/// One exact SemVer, as T3's `EXACT_ARCHIVE_VERSION`: it becomes a directory
/// name, so no separators and no `..`.
pub fn valid_version(version: &str) -> bool {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(
            r"^(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$",
        )
        .expect("version regex")
    })
    .is_match(version)
}

/// Release base URLs the runtime downloads from: `RIG_T3_RELEASE_BASES`
/// (comma-separated), else T3's GitHub releases.
pub fn allowed_bases() -> Vec<String> {
    let configured: Vec<String> = rig_core::core::env::var("RIG_T3_RELEASE_BASES")
        .unwrap_or_default()
        .split(',')
        .map(|base| base.trim().trim_end_matches('/').to_string())
        .filter(|base| !base.is_empty())
        .collect();
    if configured.is_empty() {
        vec![DEFAULT_RELEASE_BASE.to_string()]
    } else {
        configured
    }
}

/// The release archive's platform key for this runner (T3's
/// `CLI_ARCHIVE_PLATFORM_KEYS`, as the launcher's `uname` check picks it).
pub fn platform_key() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("linux-x64"),
        ("linux", "aarch64") => Some("linux-arm64"),
        _ => None,
    }
}

/// The runner's T3 server cache under `$RIG_DATA_DIR/cache/t3`.
pub struct T3Cache {
    root: PathBuf,
    /// One fill per version at a time; a second caller waits on the first.
    fills: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl T3Cache {
    /// The cache of `data_dir`, shared by every caller in this process so
    /// fills are single-flight across SSH connections.
    pub fn of(data_dir: &Path) -> Arc<T3Cache> {
        static ALL: OnceLock<Mutex<HashMap<PathBuf, Arc<T3Cache>>>> = OnceLock::new();
        let mut all = ALL.get_or_init(Default::default).lock().expect("t3 caches");
        all.entry(data_dir.to_path_buf())
            .or_insert_with(|| {
                Arc::new(T3Cache {
                    root: data_dir.join("cache").join("t3"),
                    fills: Mutex::new(HashMap::new()),
                })
            })
            .clone()
    }

    /// The directory version `version` unpacks into.
    pub fn entry(&self, version: &str) -> PathBuf {
        self.root.join(version)
    }

    /// Whether `version` is unpacked and marked, as the launcher's
    /// `t3_runtime_ready` checks it.
    pub fn is_complete(&self, version: &str) -> bool {
        let entry = self.entry(version);
        entry.join("t3").is_file()
            && std::fs::read_to_string(entry.join(MARKER))
                .is_ok_and(|marker| marker.trim_end() == version)
    }

    /// Every complete version, newest first.
    pub fn complete_versions(&self) -> Vec<String> {
        let mut versions: Vec<String> = std::fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| valid_version(name) && self.is_complete(name))
            .collect();
        versions.sort_by(|a, b| compare_versions(b, a));
        versions
    }

    /// `--ro-bind <cache entry> <launcher path>` for every complete version:
    /// what a `t3-env` session's bwrap entry mounts.
    pub fn binds(&self) -> Vec<(String, String)> {
        self.complete_versions()
            .into_iter()
            .map(|version| {
                (
                    self.entry(&version).to_string_lossy().into_owned(),
                    format!("{GUEST_VERSIONS}/{version}"),
                )
            })
            .collect()
    }

    /// Make `launch.version` complete in the cache, downloading it from
    /// `launch.base_url` when it is not, and only when that base is one of
    /// `allowed`. A fill already running for the version is waited for.
    pub async fn ensure(&self, launch: &Launch, allowed: &[String]) -> Result<PathBuf, RigError> {
        if !valid_version(&launch.version) {
            return Err(RigError::new(format!(
                "{:?} is not a T3 release version",
                launch.version
            )));
        }
        if self.is_complete(&launch.version) {
            return Ok(self.entry(&launch.version));
        }
        if !allowed
            .iter()
            .any(|base| base.trim_end_matches('/') == launch.base_url)
        {
            return Err(RigError::new(format!(
                "{} is not an allowed T3 release base (RIG_T3_RELEASE_BASES)",
                launch.base_url
            )));
        }
        let gate = self
            .fills
            .lock()
            .expect("t3 fills")
            .entry(launch.version.clone())
            .or_default()
            .clone();
        let _fill = gate.lock().await;
        if self.is_complete(&launch.version) {
            return Ok(self.entry(&launch.version));
        }
        self.fill(launch).await?;
        Ok(self.entry(&launch.version))
    }

    async fn fill(&self, launch: &Launch) -> Result<(), RigError> {
        let platform = platform_key()
            .ok_or_else(|| RigError::new("this runner's platform has no T3 release archive"))?;
        let version = &launch.version;
        let archive_name = format!("t3-{version}-{platform}.tar.gz");
        std::fs::create_dir_all(&self.root)
            .map_err(|e| RigError::new(format!("cannot create {}: {e}", self.root.display())))?;
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        let staging = self.root.join(format!(".staging-{version}-{nonce}"));
        let download = self.root.join(format!(".download-{version}-{nonce}"));
        let result = self
            .download_and_unpack(launch, &archive_name, &staging, &download)
            .await;
        let _ = std::fs::remove_file(&download);
        if result.is_err() {
            let _ = std::fs::remove_dir_all(&staging);
        }
        result
    }

    async fn download_and_unpack(
        &self,
        launch: &Launch,
        archive_name: &str,
        staging: &Path,
        download: &Path,
    ) -> Result<(), RigError> {
        let version = &launch.version;
        let client = rig_core::core::http::streaming_client(
            Duration::from_secs(30),
            Duration::from_secs(120),
        )?;
        let release = format!("{}/v{version}", launch.base_url);
        let sums = fetch(
            &client,
            &format!("{release}/SHA256SUMS"),
            MAX_SUMS_BYTES,
            None,
        )
        .await?;
        let sums = String::from_utf8_lossy(&sums.0);
        let expected = expected_sum(&sums, archive_name).ok_or_else(|| {
            RigError::new(format!(
                "SHA256SUMS of T3 {version} lists no {archive_name}"
            ))
        })?;
        let (_, actual) = fetch(
            &client,
            &format!("{release}/{archive_name}"),
            MAX_ARCHIVE_BYTES,
            Some(download),
        )
        .await?;
        if actual != expected {
            return Err(RigError::new(format!(
                "checksum mismatch for {archive_name}: SHA256SUMS says {expected}, the download is {actual}"
            )));
        }
        let (archive, into) = (download.to_path_buf(), staging.to_path_buf());
        tokio::task::spawn_blocking(move || unpack(&archive, &into))
            .await
            .map_err(|e| RigError::new(format!("unpacking {archive_name} stopped: {e}")))??;
        if !staging.join("t3").is_file() {
            return Err(RigError::new(format!(
                "{archive_name} holds no t3 executable"
            )));
        }
        std::fs::write(staging.join(MARKER), format!("{version}\n"))
            .map_err(|e| RigError::new(format!("cannot mark T3 {version} complete: {e}")))?;
        let entry = self.entry(version);
        // Not complete (checked under the fill lock): a leftover.
        let _ = std::fs::remove_dir_all(&entry);
        std::fs::rename(staging, &entry).map_err(|e| {
            RigError::new(format!(
                "cannot move T3 {version} into {}: {e}",
                entry.display()
            ))
        })?;
        // bwrap resolves the bind source as the session user.
        if let Some(data_dir) = self.root.parent().and_then(Path::parent) {
            crate::session_ns::grant_search(data_dir, &entry)?;
        }
        crate::log::runtime_log(format!(
            "t3 cache: T3 {version} unpacked into {}",
            entry.display()
        ));
        Ok(())
    }

    /// Remove complete versions older than the newest [`KEEP_NEWEST`] that no
    /// process maps (`in_use`, from [`versions_in_use`]), and leftovers of
    /// fills that stopped more than `grace` ago. Returns the removed
    /// versions.
    pub fn gc(&self, in_use: &HashSet<String>, grace: Duration) -> Vec<String> {
        let mut removed = Vec::new();
        for version in self.complete_versions().into_iter().skip(KEEP_NEWEST) {
            if in_use.contains(&version) {
                continue;
            }
            if std::fs::remove_dir_all(self.entry(&version)).is_ok() {
                removed.push(version);
            }
        }
        let running: HashSet<String> = self
            .fills
            .lock()
            .expect("t3 fills")
            .iter()
            .filter(|(_, gate)| gate.try_lock().is_err())
            .map(|(version, _)| version.clone())
            .collect();
        for (name, path) in crate::gc::list_dir(&self.root) {
            let Some(rest) = name
                .strip_prefix(".staging-")
                .or_else(|| name.strip_prefix(".download-"))
            else {
                continue;
            };
            let version = rest.rsplit_once('-').map(|(v, _)| v).unwrap_or(rest);
            let old = crate::gc::mtime(&path)
                .and_then(|at| at.elapsed().ok())
                .is_some_and(|age| age >= grace);
            if old && !running.contains(version) {
                let _ = std::fs::remove_dir_all(&path).or_else(|_| std::fs::remove_file(&path));
            }
        }
        removed
    }
}

/// GET `url` into memory, or into `file` when given, at most `limit` bytes.
/// Answers the body (empty when written to `file`) and its SHA-256, hex.
async fn fetch(
    client: &reqwest::Client,
    url: &str,
    limit: u64,
    file: Option<&Path>,
) -> Result<(Vec<u8>, String), RigError> {
    use futures_util::StreamExt as _;
    use std::io::Write as _;
    let shown = redact(url);
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|e| RigError::new(format!("cannot download {shown}: {e}")))?;
    if !response.status().is_success() {
        return Err(RigError::new(format!(
            "cannot download {shown}: HTTP {}",
            response.status()
        )));
    }
    let mut out = match file {
        Some(path) => Some(
            std::fs::File::create(path)
                .map_err(|e| RigError::new(format!("cannot create {}: {e}", path.display())))?,
        ),
        None => None,
    };
    let mut body = Vec::new();
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| RigError::new(format!("cannot download {shown}: {e}")))?;
        total += chunk.len() as u64;
        if total > limit {
            return Err(RigError::new(format!(
                "{shown} is larger than {limit} bytes"
            )));
        }
        hasher.update(&chunk);
        match out.as_mut() {
            Some(out) => out
                .write_all(&chunk)
                .map_err(|e| RigError::new(format!("cannot write {shown}: {e}")))?,
            None => body.extend_from_slice(&chunk),
        }
    }
    Ok((body, hex::encode(hasher.finalize())))
}

/// `url` without credentials, for messages.
fn redact(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(mut parsed) => {
            let _ = parsed.set_username("");
            let _ = parsed.set_password(None);
            parsed.set_query(None);
            parsed.to_string()
        }
        Err(_) => "the release URL".to_string(),
    }
}

/// The hash `SHA256SUMS` lists for `name` (`<hex>  name` or `<hex> *name`).
fn expected_sum(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hash, file) = line.trim().split_once(char::is_whitespace)?;
        let file = file.trim_start().trim_start_matches('*');
        (file == name && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| hash.to_ascii_lowercase())
    })
}

/// Unpack the `.tar.gz` at `archive` into `into`, dropping the first path
/// component as the launcher's `tar --strip-components=1` does. An entry
/// that would land outside `into` (absolute, `..`, or through a link an
/// earlier entry made) fails the whole unpack. The runtime unpacks as itself
/// (root on the hosted pod) and every session reads the result, so only
/// directories, regular files and symlinks are taken: a hard link would
/// name any file of the runtime's filesystem, and a device or FIFO is no
/// part of a release. Set-id and sticky bits and group/other write are
/// masked off, and no owner is kept.
fn unpack(archive: &Path, into: &Path) -> Result<(), RigError> {
    let file = std::fs::File::open(archive)
        .map_err(|e| RigError::new(format!("cannot open {}: {e}", archive.display())))?;
    std::fs::create_dir_all(into)
        .map_err(|e| RigError::new(format!("cannot create {}: {e}", into.display())))?;
    let bad = |e: std::io::Error| RigError::new(format!("the T3 archive does not unpack: {e}"));
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    tar.set_preserve_permissions(true);
    tar.set_preserve_ownerships(false);
    tar.set_mask(0o7022);
    for entry in tar.entries().map_err(bad)? {
        let mut entry = entry.map_err(bad)?;
        let path = entry.path().map_err(bad)?.into_owned();
        let kind = entry.header().entry_type();
        if !(kind.is_dir() || kind.is_file() || kind.is_contiguous() || kind.is_symlink()) {
            if kind.is_pax_global_extensions()
                || kind.is_pax_local_extensions()
                || kind.is_gnu_longname()
                || kind.is_gnu_longlink()
            {
                continue;
            }
            return Err(RigError::new(format!(
                "the T3 archive holds {}, which is not a file, directory or symlink",
                path.display()
            )));
        }
        let mut parts = Vec::new();
        for component in path.components().skip(1) {
            match component {
                Component::Normal(part) => parts.push(part.to_owned()),
                Component::CurDir => {}
                _ => {
                    return Err(RigError::new(format!(
                        "the T3 archive names {}, outside its directory",
                        path.display()
                    )))
                }
            }
        }
        if parts.is_empty() {
            continue;
        }
        let mut dest = into.to_path_buf();
        for (i, part) in parts.iter().enumerate() {
            dest.push(part);
            // No earlier entry may have turned an ancestor into a link.
            if i + 1 < parts.len() {
                if let Ok(meta) = std::fs::symlink_metadata(&dest) {
                    if !meta.is_dir() {
                        return Err(RigError::new(format!(
                            "the T3 archive writes {} through a link",
                            path.display()
                        )));
                    }
                }
            }
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(bad)?;
        }
        entry.unpack(&dest).map_err(bad)?;
    }
    Ok(())
}

/// SemVer order: numeric major, minor, patch; a pre-release sorts before
/// its release.
fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    fn key(version: &str) -> (Vec<u64>, Option<&str>) {
        let (core, pre) = match version.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (version, None),
        };
        (
            core.split('.').map(|n| n.parse().unwrap_or(0)).collect(),
            pre,
        )
    }
    let (a_core, a_pre) = key(a);
    let (b_core, b_pre) = key(b);
    a_core.cmp(&b_core).then_with(|| match (a_pre, b_pre) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        (Some(a), Some(b)) => a.cmp(b),
    })
}

/// Versions some process on this host has mounted at the launcher's path:
/// a `t3-env` entry (or the T3 server it left running) binds them there, so
/// a mount point under [`GUEST_VERSIONS`] in `/proc/<pid>/mountinfo` names a
/// version in use. Each mount namespace is read once.
pub fn versions_in_use() -> HashSet<String> {
    let mut seen = HashSet::new();
    let mut versions = HashSet::new();
    let prefix = format!("{GUEST_VERSIONS}/");
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let pid = entry.path();
        if !entry
            .file_name()
            .to_string_lossy()
            .bytes()
            .all(|b| b.is_ascii_digit())
        {
            continue;
        }
        if let Ok(ns) = std::fs::read_link(pid.join("ns/mnt")) {
            if !seen.insert(ns) {
                continue;
            }
        }
        let mut text = String::new();
        let Ok(mut file) = std::fs::File::open(pid.join("mountinfo")) else {
            continue;
        };
        if file.read_to_string(&mut text).is_err() {
            continue;
        }
        for line in text.lines() {
            // Field 5 is the mount point.
            let Some(point) = line.split(' ').nth(4) else {
                continue;
            };
            if let Some(version) = point.strip_prefix(&prefix) {
                versions.insert(version.to_string());
            }
        }
    }
    versions
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// The launch script T3 desktop 0.1.18 sends on stdin, as
    /// `buildRemoteLaunchScript({ archiveVersion: "0.1.18" })` in
    /// `packages/ssh/src/tunnel.ts` renders it.
    const LAUNCH_0_1_18: &str = include_str!("fixtures/launch-0.1.18.sh");

    #[test]
    fn reads_the_version_and_base_from_t3s_launch_script() {
        assert_eq!(
            parse_launcher(LAUNCH_0_1_18.as_bytes()),
            Some(Launch {
                version: "0.1.18".into(),
                base_url: DEFAULT_RELEASE_BASE.into(),
            })
        );
    }

    #[test]
    fn anything_else_reads_as_no_launch() {
        for script in [
            "",
            "echo hi\n",
            "T3_ARCHIVE_VERSION=''\nT3_RELEASE_BASE_URL='https://x'\n",
            "T3_ARCHIVE_VERSION='../1.0.0'\nT3_RELEASE_BASE_URL='https://x'\n",
            "T3_ARCHIVE_VERSION=\"1.0.0\"\nT3_RELEASE_BASE_URL='https://x'\n",
            "T3_ARCHIVE_VERSION='1.0.0'\n",
            "  T3_ARCHIVE_VERSION='1.0.0'\nT3_RELEASE_BASE_URL='https://x'\n",
        ] {
            assert_eq!(parse_launcher(script.as_bytes()), None, "{script:?}");
        }
        // Past the first 64 KiB is not read.
        let mut late = "#".repeat(SCAN_BYTES);
        late.push_str("\nT3_ARCHIVE_VERSION='1.0.0'\nT3_RELEASE_BASE_URL='https://x'\n");
        assert_eq!(parse_launcher(late.as_bytes()), None);
    }

    #[test]
    fn versions_sort_as_semver() {
        let mut versions = vec!["0.1.9", "0.1.18", "0.2.0-beta.1", "0.2.0", "0.1.10"];
        versions.sort_by(|a, b| compare_versions(b, a));
        assert_eq!(
            versions,
            ["0.2.0", "0.2.0-beta.1", "0.1.18", "0.1.10", "0.1.9"]
        );
    }

    /// A `.tar.gz` laid out as T3's: one top directory holding `t3`.
    fn archive(version: &str) -> Vec<u8> {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        {
            let mut tar = tar::Builder::new(&mut gz);
            let body = format!("#!/bin/sh\necho t3 v{version}\n");
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, format!("t3-{version}/t3"), body.as_bytes())
                .unwrap();
            let mut header = tar::Header::new_gnu();
            header.set_size(2);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, format!("t3-{version}/lib/x.node"), &b"x\n"[..])
                .unwrap();
            tar.finish().unwrap();
        }
        gz.finish().unwrap()
    }

    /// A release server for `version`: `SHA256SUMS` lists `listed` as the
    /// archive's hash; the archive answers after `delay`. Counts archive
    /// requests.
    async fn release_server(
        version: &str,
        listed: Option<String>,
        delay: Duration,
    ) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/t3", listener.local_addr().unwrap());
        let platform = platform_key().unwrap();
        let name = format!("t3-{version}-{platform}.tar.gz");
        let body = archive(version);
        let sum = listed.unwrap_or_else(|| rig_core::core::digest::sha256_hex(&body));
        let sums = format!("{sum}  {name}\n{}  other.zip\n", "0".repeat(64));
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = hits.clone();
        let version = version.to_string();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let (sums, body, name, counter, version) = (
                    sums.clone(),
                    body.clone(),
                    name.clone(),
                    counter.clone(),
                    version.clone(),
                );
                tokio::spawn(async move {
                    let mut request = vec![0u8; 4096];
                    let read = socket.read(&mut request).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&request[..read]).into_owned();
                    let path = request.split(' ').nth(1).unwrap_or("").to_string();
                    let payload = if path == format!("/t3/v{version}/SHA256SUMS") {
                        Some(sums.into_bytes())
                    } else if path == format!("/t3/v{version}/{name}") {
                        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        tokio::time::sleep(delay).await;
                        Some(body)
                    } else {
                        None
                    };
                    let head = match &payload {
                        Some(payload) => format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload.len()
                        ),
                        None => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_string(),
                    };
                    let _ = socket.write_all(head.as_bytes()).await;
                    if let Some(payload) = payload {
                        let _ = socket.write_all(&payload).await;
                    }
                    let _ = socket.shutdown().await;
                });
            }
        });
        (base, hits)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_fill_unpacks_marks_and_is_shared_by_concurrent_callers() {
        if platform_key().is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let cache = T3Cache::of(dir.path());
        let (base, hits) = release_server("0.1.18", None, Duration::from_millis(300)).await;
        let launch = Launch {
            version: "0.1.18".into(),
            base_url: base.clone(),
        };
        let allowed = vec![base.clone()];
        let (a, b) = tokio::join!(
            cache.ensure(&launch, &allowed),
            cache.ensure(&launch, &allowed)
        );
        let entry = a.unwrap();
        assert_eq!(b.unwrap(), entry);
        assert_eq!(
            hits.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "one download"
        );
        assert!(cache.is_complete("0.1.18"));
        assert_eq!(
            std::fs::read_to_string(entry.join(".install-complete")).unwrap(),
            "0.1.18\n"
        );
        assert!(entry.join("lib/x.node").is_file());
        assert_eq!(
            cache.binds(),
            vec![(
                entry.to_string_lossy().into_owned(),
                "/home/agent/.t3/runtime/versions/0.1.18".to_string()
            )]
        );
        // A complete version needs no server at all.
        let offline = Launch {
            version: "0.1.18".into(),
            base_url: "https://nowhere.invalid".into(),
        };
        assert_eq!(cache.ensure(&offline, &[]).await.unwrap(), entry);
        let leftovers: Vec<_> = crate::gc::list_dir(&dir.path().join("cache/t3"))
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(leftovers, vec!["0.1.18".to_string()]);
    }

    #[tokio::test]
    async fn a_hash_mismatch_is_refused_and_leaves_nothing() {
        if platform_key().is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let cache = T3Cache::of(dir.path());
        let (base, _) = release_server("0.1.18", Some("ab".repeat(32)), Duration::ZERO).await;
        let launch = Launch {
            version: "0.1.18".into(),
            base_url: base.clone(),
        };
        let err = cache.ensure(&launch, &[base]).await.unwrap_err();
        assert!(err.message.contains("checksum mismatch"), "{}", err.message);
        assert!(!cache.is_complete("0.1.18"));
        assert!(crate::gc::list_dir(&dir.path().join("cache/t3")).is_empty());
    }

    #[tokio::test]
    async fn a_base_off_the_allow_list_is_not_downloaded() {
        let dir = tempfile::tempdir().unwrap();
        let cache = T3Cache::of(dir.path());
        let (base, hits) = release_server("0.1.18", None, Duration::ZERO).await;
        let launch = Launch {
            version: "0.1.18".into(),
            base_url: base,
        };
        let err = cache
            .ensure(&launch, &[DEFAULT_RELEASE_BASE.to_string()])
            .await
            .unwrap_err();
        assert!(err.message.contains("not an allowed"), "{}", err.message);
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[test]
    fn an_archive_entry_outside_its_directory_fails_the_unpack() {
        let dir = tempfile::tempdir().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        {
            let mut tar = tar::Builder::new(&mut gz);
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            header.set_cksum();
            tar.append_link(&mut header, "t3-1/escape", "/tmp").unwrap();
            let mut header = tar::Header::new_gnu();
            header.set_size(1);
            header.set_cksum();
            tar.append_data(&mut header, "t3-1/escape/owned", &b"x"[..])
                .unwrap();
            tar.finish().unwrap();
        }
        let archive = dir.path().join("a.tar.gz");
        std::fs::write(&archive, gz.finish().unwrap()).unwrap();
        let err = unpack(&archive, &dir.path().join("out")).unwrap_err();
        assert!(err.message.contains("through a link"), "{}", err.message);
    }

    #[test]
    fn gc_keeps_the_newest_two_and_what_is_mapped() {
        let dir = tempfile::tempdir().unwrap();
        let cache = T3Cache::of(dir.path());
        for version in ["0.1.9", "0.1.10", "0.1.11", "0.1.12"] {
            let entry = cache.entry(version);
            std::fs::create_dir_all(&entry).unwrap();
            std::fs::write(entry.join("t3"), "").unwrap();
            std::fs::write(entry.join(MARKER), format!("{version}\n")).unwrap();
        }
        std::fs::create_dir_all(cache.entry(".staging-0.2.0-abc")).unwrap();
        let in_use = HashSet::from(["0.1.9".to_string()]);
        let removed = cache.gc(&in_use, Duration::ZERO);
        assert_eq!(removed, vec!["0.1.10".to_string()]);
        assert_eq!(cache.complete_versions(), ["0.1.12", "0.1.11", "0.1.9"]);
        assert!(!cache.entry(".staging-0.2.0-abc").exists());
    }
}
