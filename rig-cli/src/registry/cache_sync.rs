//! Binary-cache sizes and upload.
//!
//! What a published image costs to pull and what the repo has to hold: walk a
//! local `file://` cache for a store path's closure, give each pull unit the
//! NARs only it needs, and push the cache to S3 — rewriting the metadata files,
//! skipping a NAR that is already there.
//!
//! Layer sources, cards, tags and the publish flow belong to their own modules.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::core::async_rt::block_on;
use crate::core::error::RigError;
use crate::registry::publish::log;
use crate::registry::pull::cache_object_prefix;
use crate::registry::s3::S3Client;
use rig_nix::cache::{copy_to_cache, default_cache_dir};
use rig_nix::narinfo::{parse_narinfo, store_path_hash, NarinfoEntry};

fn visit_local(
    cache_dir: &Path,
    hash: &str,
    seen: &mut HashSet<String>,
    out: &mut Vec<NarinfoEntry>,
) {
    if !seen.insert(hash.to_string()) {
        return;
    }
    let path = cache_dir.join(format!("{hash}.narinfo"));
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    let mut entry = parse_narinfo(&text);
    if entry.hash.is_empty() {
        entry.hash = hash.to_string();
    }
    let references = entry.references.clone();
    out.push(entry);
    for reference in references {
        visit_local(cache_dir, &reference, seen, out);
    }
}

/// Unique narinfo closure from a local `file://` cache.
fn walk_local_closure(cache_dir: &Path, store_path: &str) -> Vec<NarinfoEntry> {
    let mut out = Vec::new();
    visit_local(
        cache_dir,
        &store_path_hash(store_path),
        &mut HashSet::new(),
        &mut out,
    );
    out
}

fn closure_file_size(entries: &[NarinfoEntry]) -> u64 {
    entries.iter().map(|entry| entry.file_size).sum()
}

pub(crate) fn local_closure_file_size(cache_dir: &Path, store_path: &str) -> u64 {
    closure_file_size(&walk_local_closure(cache_dir, store_path))
}

/// First unit that needs a NAR keeps its FileSize; later units skip it.
fn assign_incremental(units: Vec<(String, Vec<NarinfoEntry>)>) -> Vec<(String, u64)> {
    let mut seen: HashSet<String> = HashSet::new();
    units
        .into_iter()
        .map(|(name, entries)| {
            let mut size = 0u64;
            for entry in entries {
                if seen.insert(entry.hash) {
                    size += entry.file_size;
                }
            }
            (name, size)
        })
        .collect()
}

/// One pull unit (layer, root, or home).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CardPullUnit {
    pub name: String,
    pub store_path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CardPullSizes {
    pub size_bytes: u64,
    pub home_size_bytes: u64,
    pub size_by_name: std::collections::BTreeMap<String, u64>,
}

/// Layer roots first, then agent root, then home.
pub(crate) fn agent_publish_pull_units(
    layers: &[(String, String)],
    store_path: &str,
    materialize_path: &str,
) -> Vec<CardPullUnit> {
    let mut units: Vec<CardPullUnit> = layers
        .iter()
        .map(|(name, store_path)| CardPullUnit {
            name: name.clone(),
            store_path: store_path.clone(),
        })
        .collect();
    units.push(CardPullUnit {
        name: "root".to_string(),
        store_path: store_path.to_string(),
    });
    units.push(CardPullUnit {
        name: "home".to_string(),
        store_path: materialize_path.to_string(),
    });
    units
}

/// Incremental FileSize per unit from a local `file://` cache.
pub(crate) fn card_pull_sizes(cache_dir: &Path, units: &[CardPullUnit]) -> CardPullSizes {
    let incremental = assign_incremental(
        units
            .iter()
            .map(|unit| {
                (
                    unit.name.clone(),
                    walk_local_closure(cache_dir, &unit.store_path),
                )
            })
            .collect(),
    );
    let size_by_name: std::collections::BTreeMap<String, u64> = incremental.into_iter().collect();
    CardPullSizes {
        size_bytes: size_by_name.values().sum(),
        home_size_bytes: size_by_name.get("home").copied().unwrap_or(0),
        size_by_name,
    }
}

// ---------------------------------------------------------------------------
// Binary-cache sync
// ---------------------------------------------------------------------------

fn walk_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), RigError> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| RigError::new(format!("cannot read {}: {e}", dir.display())))?;
    for entry in entries {
        let entry =
            entry.map_err(|e| RigError::new(format!("cannot read {}: {e}", dir.display())))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|e| RigError::new(format!("cannot stat {}: {e}", path.display())))?;
        if file_type.is_dir() {
            walk_files(&path, out)?;
        } else {
            out.push(path);
        }
    }
    Ok(())
}

/// Metadata files are tiny and must win over a stale remote copy: a narinfo
/// that points at a missing NAR is exactly the break this repairs, and skipping
/// it because the key already exists would preserve the break forever.
fn cache_file_overwrites(rel: &str) -> bool {
    rel.ends_with(".narinfo") || rel == "nix-cache-info"
}

/// Upload every file in a local binary cache once. Content-addressed files that
/// already exist remotely are skipped.
fn sync_binary_cache_to_s3(
    client: &S3Client,
    repo: &str,
    local_dir: &Path,
) -> Result<(u64, u64), RigError> {
    if !local_dir.exists() {
        return Err(RigError::new(format!(
            "binary cache dir missing: {}",
            local_dir.display()
        )));
    }
    let prefix = cache_object_prefix(repo);
    let mut files = Vec::new();
    walk_files(local_dir, &mut files)?;
    files.sort();
    let mut uploaded = 0u64;
    let mut skipped = 0u64;
    for file in files {
        let rel = file
            .strip_prefix(local_dir)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        let key = format!("{prefix}/{rel}");
        if !cache_file_overwrites(&rel) && block_on(client.head(&key))? {
            skipped += 1;
            continue;
        }
        let bytes = std::fs::read(&file)
            .map_err(|e| RigError::new(format!("cannot read {}: {e}", file.display())))?;
        log(&format!("cache {rel}: uploading ({} B)", bytes.len()));
        block_on(client.put(&key, &bytes, cache_content_type(&rel)))?;
        uploaded += 1;
    }
    log(&format!(
        "cache sync: uploaded {uploaded}, skipped {skipped}"
    ));
    Ok((uploaded, skipped))
}

fn cache_content_type(rel: &str) -> &'static str {
    if rel.ends_with(".narinfo") || rel == "nix-cache-info" {
        "text/plain"
    } else if rel.ends_with(".nar.xz") || rel.ends_with(".nar") {
        "application/x-nix-nar"
    } else {
        "application/octet-stream"
    }
}

pub(crate) fn push_paths_to_cache(
    client: &S3Client,
    repo: &str,
    store_paths: &[String],
) -> Result<u64, RigError> {
    let cache_dir = default_cache_dir();
    copy_to_cache(&cache_dir, store_paths)?;
    let (uploaded, _skipped) = sync_binary_cache_to_s3(client, repo, &cache_dir)?;
    Ok(uploaded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::s3::S3Credentials;

    #[test]
    fn cache_metadata_is_always_overwritten() {
        assert!(cache_file_overwrites("abc.narinfo"));
        assert!(cache_file_overwrites("nix-cache-info"));
        assert!(!cache_file_overwrites("nar/abc.nar.xz"));
        assert!(!cache_file_overwrites("nar/abc.nar.zst"));
    }

    #[test]
    fn narinfo_sizes_are_incremental() {
        let dir = std::env::temp_dir().join(format!("rig-narinfo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let write = |hash: &str, file_size: u64, refs: &str| {
            std::fs::write(
                dir.join(format!("{hash}.narinfo")),
                format!(
                    "StorePath: /nix/store/{hash}-x\nFileSize: {file_size}\nReferences: {refs}\n"
                ),
            )
            .unwrap();
        };
        let home = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let root = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let shared = "cccccccccccccccccccccccccccccccc";
        write(home, 10, shared);
        write(root, 20, shared);
        write(shared, 5, "");
        let sizes = card_pull_sizes(
            &dir,
            &[
                CardPullUnit {
                    name: "root".into(),
                    store_path: format!("/nix/store/{root}-x"),
                },
                CardPullUnit {
                    name: "home".into(),
                    store_path: format!("/nix/store/{home}-x"),
                },
            ],
        );
        assert_eq!(sizes.size_by_name.get("root"), Some(&25));
        assert_eq!(sizes.home_size_bytes, 10);
        assert_eq!(sizes.size_bytes, 35);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A fake S3 endpoint: `HEAD` answers 200 for a key the test seeded and 404
    /// otherwise, `PUT` records the key and answers 200. Real `S3Client` code
    /// drives it, so the sync's upload/skip decision is observed, not restated.
    struct FakeS3 {
        endpoint: String,
        puts: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl FakeS3 {
        fn start(existing: &[&str]) -> Self {
            use std::io::Write;

            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let present: std::collections::HashSet<String> =
                existing.iter().map(|key| key.to_string()).collect();
            let puts = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let recorded = std::sync::Arc::clone(&puts);
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    let Some((method, path)) = read_request(&mut stream) else {
                        continue;
                    };
                    let response = match method.as_str() {
                        "HEAD" if present.contains(&path) => "200 OK",
                        "HEAD" => "404 Not Found",
                        "PUT" => {
                            recorded.lock().unwrap().push(path);
                            "200 OK"
                        }
                        _ => "405 Method Not Allowed",
                    };
                    let _ = stream.write_all(
                        format!(
                            "HTTP/1.1 {response}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                        )
                        .as_bytes(),
                    );
                }
            });
            Self { endpoint, puts }
        }

        fn client(&self) -> S3Client {
            S3Client::for_repo(
                "s3://bucket",
                S3Credentials {
                    endpoint: Some(self.endpoint.clone()),
                    ..S3Credentials::default()
                },
            )
            .unwrap()
        }

        fn puts(&self) -> Vec<String> {
            self.puts.lock().unwrap().clone()
        }
    }

    /// Read one request off `stream` and drain its body; the sync answers on
    /// `connection: close`, so each request gets its own socket.
    fn read_request(stream: &mut std::net::TcpStream) -> Option<(String, String)> {
        use std::io::Read;

        let mut buf = Vec::new();
        let header_end = loop {
            if let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
                break pos + 4;
            }
            let mut chunk = [0u8; 4096];
            let read = stream.read(&mut chunk).ok()?;
            if read == 0 {
                return None;
            }
            buf.extend_from_slice(&chunk[..read]);
        };
        let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let mut lines = head.split("\r\n");
        let mut request = lines.next()?.split(' ');
        let method = request.next()?.to_string();
        let path = request.next()?.to_string();
        let body_len = lines
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
            .and_then(|(_, value)| value.trim().parse::<usize>().ok())
            .unwrap_or(0);
        let mut have = buf.len() - header_end;
        while have < body_len {
            let mut chunk = [0u8; 4096];
            let read = stream.read(&mut chunk).ok()?;
            if read == 0 {
                break;
            }
            have += read;
        }
        Some((method, path))
    }

    #[test]
    fn cache_sync_rewrites_metadata_and_skips_a_nar_already_uploaded() {
        let dir = std::env::temp_dir().join(format!("rig-cache-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("nar")).unwrap();
        std::fs::write(dir.join("nix-cache-info"), "StoreDir: /nix/store\n").unwrap();
        std::fs::write(dir.join("abc.narinfo"), "StorePath: /nix/store/abc-x\n").unwrap();
        std::fs::write(dir.join("nar/abc.nar.xz"), b"nar bytes").unwrap();

        // The remote already holds every object. A narinfo that points at a
        // missing NAR is the break a skip would preserve, so the two metadata
        // files are rewritten and only the content-addressed NAR is skipped.
        let remote = FakeS3::start(&[
            "/bucket/cache/nix-cache-info",
            "/bucket/cache/abc.narinfo",
            "/bucket/cache/nar/abc.nar.xz",
        ]);
        let counts = sync_binary_cache_to_s3(&remote.client(), "s3://bucket", &dir).unwrap();
        assert_eq!(counts, (2, 1));
        assert_eq!(
            remote.puts(),
            vec![
                "/bucket/cache/abc.narinfo".to_string(),
                "/bucket/cache/nix-cache-info".to_string(),
            ]
        );

        // An empty remote takes the whole cache, once.
        let empty = FakeS3::start(&[]);
        let counts = sync_binary_cache_to_s3(&empty.client(), "s3://bucket", &dir).unwrap();
        assert_eq!(counts, (3, 0));
        assert_eq!(
            empty.puts(),
            vec![
                "/bucket/cache/abc.narinfo".to_string(),
                "/bucket/cache/nar/abc.nar.xz".to_string(),
                "/bucket/cache/nix-cache-info".to_string(),
            ]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
