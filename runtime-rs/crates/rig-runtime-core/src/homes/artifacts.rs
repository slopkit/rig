//! Releases the runtime fetches once for every personal home.
//!
//! A home's layers name where a program's releases are ([`ArtifactSource`] in
//! [`super::HomeDeclaration`]); a process in the home asks for one version
//! (`POST /v1/homes/artifacts/<name>`). The runtime downloads it, checks it
//! against the release's own checksum list, and keeps one unpacked copy in
//! `$RIG_DATA_DIR/cache/artifacts/<source>/<version>/`. Every entry into a
//! home whose layers declare the same source sees that directory read-only at
//! `/run/rig/artifacts/<name>`, so a version fetched while the entry runs
//! appears in it. No session writes to the cache.
//!
//! The directory is named after the whole declaration, so an image that names
//! another source never fills, or reads, this one's copies.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use rig_core::core::error::RigError;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Where a home sees the artifacts its layers declare, by name.
pub const GUEST_DIR: &str = "/run/rig/artifacts";

/// Largest checksum list and archive the runtime downloads.
const MAX_SUMS_BYTES: u64 = 1024 * 1024;
const MAX_ARCHIVE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Versions of a source GC always keeps, newest first.
const KEEP_NEWEST: usize = 2;

/// Versions of a source the cache holds at most. A holder may ask for any
/// release, so without a limit one could fill the runner's disk.
const MAX_VERSIONS: usize = 6;

/// A source no home was entered with for this long keeps no version.
const UNUSED_SOURCE: Duration = Duration::from_secs(30 * 24 * 3600);

/// Where the releases of one program are. `{version}` and `{platform}` are
/// filled in the URLs, `{version}` in the files' text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArtifactSource {
    /// The release's `.tar.gz`, one top directory.
    pub archive: String,
    /// Its checksum list (`<sha256>  <file name>` lines).
    pub checksums: String,
    /// `{platform}` per Nix system (`x86_64-linux`).
    pub platforms: BTreeMap<String, String>,
    /// The file every release must hold, for an archive that is something else.
    pub executable: String,
    /// Text files the runtime adds to the unpacked release.
    #[serde(default)]
    pub files: BTreeMap<String, String>,
}

impl ArtifactSource {
    /// Refuse what the runtime must not fetch or write. Nix checks the same
    /// at eval; an image need not come from there.
    fn check(&self) -> Result<(), RigError> {
        let bad = |why: String| Err(RigError::new(format!("the artifact source {why}")));
        for url in [&self.archive, &self.checksums] {
            if !url.starts_with("https://") && !cfg!(test) {
                return bad(format!("{url} is not an https URL"));
            }
            if !url.contains("{version}") {
                return bad(format!("{url} names no {{version}}"));
            }
        }
        for name in self.files.keys().chain([&self.executable]) {
            let plain = Path::new(name)
                .components()
                .eq([Component::Normal(name.as_ref())]);
            if !plain {
                return bad(format!("names {name:?}, which is not a plain file name"));
            }
        }
        Ok(())
    }

    fn platform(&self) -> Result<&str, RigError> {
        let system = format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS);
        self.platforms
            .get(&system)
            .map(String::as_str)
            .ok_or_else(|| RigError::new(format!("no release for this runner ({system})")))
    }
}

/// One exact SemVer: a version becomes a directory name and part of a URL, so
/// no separators and no `..`.
pub fn valid_version(version: &str) -> bool {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    version.len() <= 64
        && RE
            .get_or_init(|| {
                regex::Regex::new(
                    r"^(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$",
                )
                .expect("version regex")
            })
            .is_match(version)
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
}

/// The runner's artifact cache under `$RIG_DATA_DIR/cache/artifacts`.
pub struct ArtifactCache {
    root: PathBuf,
    /// One fill per source at a time, by the source's directory; other callers
    /// wait for it. Fills side by side would each find room for one version
    /// more than there is.
    fills: Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>,
}

impl ArtifactCache {
    /// The cache of `data_dir`, shared by every caller in this process so
    /// fills are single-flight across requests.
    pub fn of(data_dir: &Path) -> Arc<ArtifactCache> {
        static ALL: OnceLock<Mutex<HashMap<PathBuf, Arc<ArtifactCache>>>> = OnceLock::new();
        let mut all = ALL
            .get_or_init(Default::default)
            .lock()
            .expect("artifact caches");
        all.entry(data_dir.to_path_buf())
            .or_insert_with(|| {
                Arc::new(ArtifactCache {
                    root: data_dir.join("cache").join("artifacts"),
                    fills: Mutex::new(HashMap::new()),
                })
            })
            .clone()
    }

    /// The directory of `source`'s versions.
    pub fn source_dir(&self, name: &str, source: &ArtifactSource) -> PathBuf {
        let text = serde_json::to_string(source).unwrap_or_default();
        let digest = rig_core::core::digest::sha256_hex(text.as_bytes());
        self.root.join(format!("{name}-{}", &digest[..12]))
    }

    /// `(cache directory, guest path)` of every declared source, for a home's
    /// entry to bind read-only. The directories exist afterwards, so a version
    /// fetched later shows in an entry that is already running.
    pub fn binds(&self, sources: &BTreeMap<String, ArtifactSource>) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for (name, source) in sources.iter().filter(|(name, _)| valid_name(name)) {
            let dir = self.source_dir(name, source);
            if let Err(err) = self.make_source_dir(&dir) {
                crate::log::runtime_log(format!("artifact {name}: {}", err.message));
                continue;
            }
            touch(&dir);
            out.push((
                dir.to_string_lossy().into_owned(),
                format!("{GUEST_DIR}/{name}"),
            ));
        }
        out
    }

    fn make_source_dir(&self, dir: &Path) -> Result<(), RigError> {
        std::fs::create_dir_all(dir)
            .map_err(|e| RigError::new(format!("cannot create {}: {e}", dir.display())))?;
        // bwrap resolves the bind source as the session user.
        match self.root.parent().and_then(Path::parent) {
            Some(data_dir) => crate::session_ns::grant_search(data_dir, dir),
            None => Ok(()),
        }
    }

    /// Make version `version` of `source` present and answer where a home sees
    /// it. A fill already running for the source is waited for.
    pub async fn ensure(
        &self,
        name: &str,
        source: &ArtifactSource,
        version: &str,
    ) -> Result<String, RigError> {
        if !valid_version(version) {
            return Err(RigError::new(format!(
                "{version:?} is not a release version"
            )));
        }
        if !valid_name(name) {
            return Err(RigError::new(format!("{name:?} is not an artifact name")));
        }
        source.check()?;
        let dir = self.source_dir(name, source);
        let entry = dir.join(version);
        let guest = format!("{GUEST_DIR}/{name}/{version}");
        // Only a finished copy is ever moved there.
        if entry.is_dir() {
            touch(&entry);
            return Ok(guest);
        }
        let gate = self
            .fills
            .lock()
            .expect("artifact fills")
            .entry(dir.clone())
            .or_default()
            .clone();
        let _fill = gate.lock().await;
        // Another caller may have fetched it while this one waited.
        if !entry.is_dir() {
            self.make_source_dir(&dir)?;
            let in_use = executables_in_use();
            collect(
                &dir,
                &in_use,
                Duration::ZERO,
                KEEP_NEWEST.max(MAX_VERSIONS - 1),
            );
            if versions(&dir).len() >= MAX_VERSIONS {
                return Err(RigError::new(format!(
                    "{MAX_VERSIONS} versions of {name} are in use on this runner; stop one first"
                )));
            }
            self.fill(source, version, &entry).await?;
            crate::log::runtime_log(format!("artifact cache: fetched {name} {version}"));
        }
        touch(&entry);
        Ok(guest)
    }

    async fn fill(
        &self,
        source: &ArtifactSource,
        version: &str,
        entry: &Path,
    ) -> Result<(), RigError> {
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        let staging = self.root.join(format!(".staging-{nonce}"));
        let download = self.root.join(format!(".download-{nonce}"));
        let result = self
            .download_and_unpack(source, version, &staging, &download)
            .await
            .and_then(|()| {
                std::fs::rename(&staging, entry).map_err(|e| {
                    RigError::new(format!(
                        "cannot move the release into {}: {e}",
                        entry.display()
                    ))
                })
            });
        let _ = std::fs::remove_file(&download);
        if result.is_err() {
            let _ = std::fs::remove_dir_all(&staging);
        }
        result
    }

    async fn download_and_unpack(
        &self,
        source: &ArtifactSource,
        version: &str,
        staging: &Path,
        download: &Path,
    ) -> Result<(), RigError> {
        let platform = source.platform()?;
        let fill = |template: &str| {
            template
                .replace("{version}", version)
                .replace("{platform}", platform)
        };
        let archive_url = fill(&source.archive);
        let archive_name = archive_url
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_string();
        let client = rig_core::core::http::streaming_client(
            Duration::from_secs(30),
            Duration::from_secs(120),
        )?;
        let sums = fetch(&client, &fill(&source.checksums), MAX_SUMS_BYTES, None).await?;
        let sums = String::from_utf8_lossy(&sums.0);
        let expected = expected_sum(&sums, &archive_name).ok_or_else(|| {
            RigError::new(format!("the release's checksums list no {archive_name}"))
        })?;
        let (_, actual) = fetch(&client, &archive_url, MAX_ARCHIVE_BYTES, Some(download)).await?;
        if actual != expected {
            return Err(RigError::new(format!(
                "checksum mismatch for {archive_name}: the release says {expected}, the download is {actual}"
            )));
        }
        let (archive, into) = (download.to_path_buf(), staging.to_path_buf());
        tokio::task::spawn_blocking(move || unpack(&archive, &into))
            .await
            .map_err(|e| RigError::new(format!("unpacking {archive_name} stopped: {e}")))??;
        if !staging.join(&source.executable).is_file() {
            return Err(RigError::new(format!(
                "{archive_name} holds no {}",
                source.executable
            )));
        }
        for (name, text) in &source.files {
            write_new(&staging.join(name), &text.replace("{version}", version))
                .map_err(|e| RigError::new(format!("cannot write {name}: {e}")))?;
        }
        Ok(())
    }

    /// Remove versions past the newest [`KEEP_NEWEST`] of each source that no
    /// process runs and nobody asked for within `grace`, every version of a
    /// source unused for [`UNUSED_SOURCE`], and leftovers of fills that
    /// stopped more than `grace` ago. Answers how many versions went.
    pub fn gc(&self, grace: Duration) -> usize {
        let mut removed = 0;
        let mut in_use = None;
        for (name, path) in crate::gc::list_dir(&self.root) {
            if name.starts_with('.') {
                let running = self
                    .fills
                    .lock()
                    .expect("artifact fills")
                    .values()
                    .any(|gate| gate.try_lock().is_err());
                if !running && older_than(&path, grace) {
                    let _ = std::fs::remove_dir_all(&path).or_else(|_| std::fs::remove_file(&path));
                }
                continue;
            }
            let keep = if older_than(&path, UNUSED_SOURCE) {
                0
            } else {
                KEEP_NEWEST
            };
            let in_use = in_use.get_or_insert_with(executables_in_use);
            removed += collect(&path, in_use, grace, keep);
        }
        removed
    }
}

/// The versions in a source's directory, newest first.
fn versions(dir: &Path) -> Vec<String> {
    let mut versions: Vec<String> = crate::gc::list_dir(dir)
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| valid_version(name))
        .collect();
    versions.sort_by(|a, b| compare_versions(b, a));
    versions
}

/// Remove the versions in `dir` past the newest `keep` that are not in use and
/// were not asked for within `grace`.
fn collect(dir: &Path, in_use: &HashSet<(u64, u64)>, grace: Duration, keep: usize) -> usize {
    let mut removed = 0;
    for version in versions(dir).into_iter().skip(keep) {
        let entry = dir.join(&version);
        let used = crate::gc::list_dir(&entry)
            .iter()
            .filter_map(|(_, file)| std::fs::symlink_metadata(file).ok())
            .any(|meta| in_use.contains(&(meta.dev(), meta.ino())));
        if !used && older_than(&entry, grace) && std::fs::remove_dir_all(&entry).is_ok() {
            removed += 1;
        }
    }
    removed
}

fn older_than(path: &Path, age: Duration) -> bool {
    crate::gc::mtime(path)
        .and_then(|at| at.elapsed().ok())
        .is_some_and(|since| since >= age)
}

/// Set a directory's modification time to now: it was just used.
fn touch(dir: &Path) {
    let _ = std::fs::File::open(dir).and_then(|dir| dir.set_modified(SystemTime::now()));
}

/// Write a new file, replacing (never following) what the archive put there.
fn write_new(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?
        .write_all(text.as_bytes())
}

/// Device and inode of every running program's file. A path would not do: a
/// session's process has it mounted elsewhere.
fn executables_in_use() -> HashSet<(u64, u64)> {
    crate::gc::list_dir(Path::new("/proc"))
        .into_iter()
        .filter(|(name, _)| name.bytes().all(|b| b.is_ascii_digit()))
        .filter_map(|(_, pid)| std::fs::metadata(pid.join("exe")).ok())
        .map(|meta| (meta.dev(), meta.ino()))
        .collect()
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
/// component as `tar --strip-components=1` does. An entry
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
    let bad = |e: std::io::Error| RigError::new(format!("the archive does not unpack: {e}"));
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
                "the archive holds {}, which is not a file, directory or symlink",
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
                        "the archive names {}, outside its directory",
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
                            "the archive writes {} through a link",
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

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn versions_are_exact_semver_and_sort_as_one() {
        for bad in [
            "", "1", "1.0", "../1.0.0", "1.0.0/x", "v1.0.0", "01.0.0", "1.0.0-",
        ] {
            assert!(!valid_version(bad), "{bad}");
        }
        let mut versions = vec!["0.1.9", "0.1.18", "0.2.0-beta.1", "0.2.0", "0.1.10"];
        assert!(versions.iter().all(|v| valid_version(v)));
        versions.sort_by(|a, b| compare_versions(b, a));
        assert_eq!(
            versions,
            ["0.2.0", "0.2.0-beta.1", "0.1.18", "0.1.10", "0.1.9"]
        );
    }

    /// A release archive: one top directory holding `tool`.
    fn archive(version: &str) -> Vec<u8> {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        {
            let mut tar = tar::Builder::new(&mut gz);
            let body = format!("#!/bin/sh\necho tool v{version}\n");
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, format!("tool-{version}/tool"), body.as_bytes())
                .unwrap();
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            header.set_cksum();
            tar.append_link(&mut header, format!("tool-{version}/.ready"), "tool")
                .unwrap();
            tar.finish().unwrap();
        }
        gz.finish().unwrap()
    }

    /// A release server for every version: the checksums list `listed` as the
    /// archive's hash; the archive answers after `delay`. Counts archive
    /// requests.
    async fn release_server(
        listed: Option<String>,
        delay: Duration,
    ) -> (ArtifactSource, Arc<std::sync::atomic::AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = hits.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let (listed, counter) = (listed.clone(), counter.clone());
                tokio::spawn(async move {
                    let mut request = vec![0u8; 4096];
                    let read = socket.read(&mut request).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&request[..read]).into_owned();
                    let path = request.split(' ').nth(1).unwrap_or("").to_string();
                    let version = path.split('/').nth(1).unwrap_or("").to_string();
                    let body = archive(&version);
                    let payload = if path.ends_with("/SUMS") {
                        let sum =
                            listed.unwrap_or_else(|| rig_core::core::digest::sha256_hex(&body));
                        format!(
                            "{}  other.zip\n{sum}  tool-{version}-here.tar.gz\n",
                            "0".repeat(64)
                        )
                        .into_bytes()
                    } else {
                        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        tokio::time::sleep(delay).await;
                        body
                    };
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(&payload).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        let system = format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS);
        let source = ArtifactSource {
            archive: format!("{base}/{{version}}/tool-{{version}}-{{platform}}.tar.gz"),
            checksums: format!("{base}/{{version}}/SUMS"),
            platforms: BTreeMap::from([(system, "here".to_string())]),
            executable: "tool".into(),
            files: BTreeMap::from([(".ready".to_string(), "{version}\n".to_string())]),
        };
        (source, hits)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_fill_unpacks_and_is_shared_by_concurrent_callers() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ArtifactCache::of(dir.path());
        let (source, hits) = release_server(None, Duration::from_millis(300)).await;
        let sources = BTreeMap::from([("tool".to_string(), source.clone())]);
        let binds = cache.binds(&sources);
        assert_eq!(binds[0].1, "/run/rig/artifacts/tool");
        assert!(Path::new(&binds[0].0).is_dir(), "bound before any fill");
        let (a, b) = tokio::join!(
            cache.ensure("tool", &source, "0.1.18"),
            cache.ensure("tool", &source, "0.1.18")
        );
        assert_eq!(a.unwrap(), "/run/rig/artifacts/tool/0.1.18");
        b.unwrap();
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        let entry = Path::new(&binds[0].0).join("0.1.18");
        // The archive's own `.ready` is a link to `tool`: replaced, not
        // written through.
        assert_eq!(
            std::fs::read_to_string(entry.join(".ready")).unwrap(),
            "0.1.18\n"
        );
        assert!(std::fs::read_to_string(entry.join("tool"))
            .unwrap()
            .contains("tool v0.1.18"));
        let left: Vec<_> = crate::gc::list_dir(&cache.root)
            .into_iter()
            .filter(|(name, _)| name.starts_with('.'))
            .collect();
        assert!(left.is_empty(), "{left:?}");
        // Another source under the same name shares nothing.
        let mut other = source.clone();
        other.checksums.push('x');
        assert_ne!(
            cache.source_dir("tool", &source),
            cache.source_dir("tool", &other)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fills_side_by_side_keep_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ArtifactCache::of(dir.path());
        let (source, _) = release_server(None, Duration::from_millis(20)).await;
        let source_dir = cache.source_dir("tool", &source);
        let fills = (0..4 * MAX_VERSIONS).map(|patch| {
            let (cache, source) = (cache.clone(), source.clone());
            tokio::spawn(
                async move { cache.ensure("tool", &source, &format!("1.0.{patch}")).await },
            )
        });
        for fill in fills.collect::<Vec<_>>() {
            fill.await.unwrap().unwrap();
            assert!(versions(&source_dir).len() <= MAX_VERSIONS);
        }
        assert_eq!(versions(&source_dir).len(), MAX_VERSIONS);
    }

    #[tokio::test]
    async fn a_hash_mismatch_is_refused_and_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ArtifactCache::of(dir.path());
        let (source, _) = release_server(Some("ab".repeat(32)), Duration::ZERO).await;
        let err = cache.ensure("tool", &source, "0.1.18").await.unwrap_err();
        assert!(err.message.contains("checksum mismatch"), "{}", err.message);
        assert!(versions(&cache.source_dir("tool", &source)).is_empty());
        assert_eq!(crate::gc::list_dir(&cache.root).len(), 1);
    }

    #[tokio::test]
    async fn what_a_source_may_not_name_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ArtifactCache::of(dir.path());
        let (source, hits) = release_server(None, Duration::ZERO).await;
        for (name, version) in [("tool", "../x"), ("../tool", "1.0.0"), ("", "1.0.0")] {
            assert!(cache.ensure(name, &source, version).await.is_err());
        }
        for file in ["../x", "/etc/x", "a/b", "", "."] {
            let mut bad = source.clone();
            bad.files.insert(file.to_string(), String::new());
            assert!(cache.ensure("tool", &bad, "1.0.0").await.is_err(), "{file}");
        }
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
            tar.append_link(&mut header, "tool-1/escape", "/tmp")
                .unwrap();
            let mut header = tar::Header::new_gnu();
            header.set_size(1);
            header.set_cksum();
            tar.append_data(&mut header, "tool-1/escape/owned", &b"x"[..])
                .unwrap();
            tar.finish().unwrap();
        }
        let archive = dir.path().join("a.tar.gz");
        std::fs::write(&archive, gz.finish().unwrap()).unwrap();
        let err = unpack(&archive, &dir.path().join("out")).unwrap_err();
        assert!(err.message.contains("through a link"), "{}", err.message);
    }

    #[test]
    fn gc_keeps_the_newest_two_and_what_runs() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ArtifactCache::of(dir.path());
        let source = cache.root.join("tool-abc");
        for version in ["0.1.9", "0.1.10", "0.1.11", "0.1.12"] {
            std::fs::create_dir_all(source.join(version)).unwrap();
        }
        // The oldest runs: the copy in the cache is the file it executes.
        let sleep = [
            "/bin/sleep",
            "/usr/bin/sleep",
            "/run/current-system/sw/bin/sleep",
        ]
        .into_iter()
        .find(|path| Path::new(path).exists())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::split_paths(&std::env::var_os("PATH")?)
                .map(|dir| dir.join("sleep"))
                .find(|path| path.exists())
        })
        .expect("sleep");
        let tool = source.join("0.1.9/sleep");
        std::fs::copy(std::fs::canonicalize(sleep).unwrap(), &tool).unwrap();
        let mut child = std::process::Command::new(&tool).arg("30").spawn().unwrap();
        std::fs::create_dir_all(cache.root.join(".staging-abc")).unwrap();
        assert_eq!(cache.gc(Duration::from_secs(3600)), 0, "asked for just now");
        let removed = cache.gc(Duration::ZERO);
        let left = versions(&source);
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(removed, 1);
        assert_eq!(left, ["0.1.12", "0.1.11", "0.1.9"]);
        assert!(!cache.root.join(".staging-abc").exists());
    }
}
