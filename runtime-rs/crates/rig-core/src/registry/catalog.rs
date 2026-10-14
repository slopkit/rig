//! Repository `catalog.json` reads for callers that are not `rig publish`.
//!
//! The runtime lists what a repository publishes without holding any S3
//! credentials, so this path is anonymous HTTPS only: an `s3://` repo with no
//! public URL degrades to an empty catalog like any unreachable repo, and the
//! caller falls back to its local list. `rig-cli` keeps its authenticated
//! loader; both share [`parse_catalog`] and [`fetch_public_text`] so they agree
//! on parse rules and error text.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::core::card::{RepoCatalog, RepoCatalogEntry};
use crate::core::error::RigError;
use crate::core::image_ref::ImageKind;
use crate::registry::s3::public_object_url;

/// Default staleness window for [`CatalogCache`]: a repository homepage fetch
/// is one request per repo per window, not one per page load.
pub const DEFAULT_TTL: Duration = Duration::from_secs(300);

/// Object key of a repository catalog inside its bucket/prefix.
pub fn catalog_key(repo: &str) -> String {
    let split = crate::registry::s3::split_s3_repo(repo);
    if split.bucket_prefix.is_empty() {
        "catalog.json".to_string()
    } else {
        format!("{}/catalog.json", split.bucket_prefix)
    }
}

/// Public URL of a repository catalog (`<repo>/catalog.json`).
pub fn catalog_url(repo: &str) -> String {
    public_object_url(repo, &catalog_key(repo))
}

/// Anonymous HTTPS GET. `None` on 404; an error on any other non-2xx. Takes a
/// shared client so a candidate loop reuses one TLS pool.
pub async fn fetch_public_text(
    client: &reqwest::Client,
    url: &str,
) -> Result<Option<String>, RigError> {
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|e| RigError::new(format!("anonymous GET {url} failed: {e}")))?;
    let status = response.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !status.is_success() {
        return Err(RigError::new(format!(
            "anonymous GET {url} failed: {status}"
        )));
    }
    let text = response
        .text()
        .await
        .map_err(|e| RigError::new(format!("anonymous GET {url} read failed: {e}")))?;
    Ok(Some(text))
}

/// Parse catalog bytes. Shared with `rig publish`'s authenticated loader.
pub fn parse_catalog(repo: &str, raw: &str) -> Result<RepoCatalog, RigError> {
    serde_json::from_str(raw)
        .map_err(|e| RigError::new(format!("invalid catalog.json for {repo}: {e}")))
}

/// A repository's catalog with no entries, carrying the repo it belongs to.
pub fn empty_catalog(repo: &str) -> RepoCatalog {
    RepoCatalog {
        repo: repo.to_string(),
        ..Default::default()
    }
}

/// Fetch `<repo>/catalog.json` anonymously. A 404 or an empty body is an empty
/// catalog, not an error: the caller's local list then stands alone.
pub fn load_catalog(repo: &str) -> Result<RepoCatalog, RigError> {
    match load_public_catalog_text(repo)? {
        Some(raw) => parse_catalog(repo, &raw),
        None => Ok(empty_catalog(repo)),
    }
}

/// The anonymous-HTTPS leg of a catalog read: the raw `catalog.json` body, or
/// `None` on a 404 or an empty body. `rig publish` calls this and falls back to
/// authenticated S3, so both loaders fetch and parse through one path.
pub fn load_public_catalog_text(repo: &str) -> Result<Option<String>, RigError> {
    let url = catalog_url(repo);
    let client = crate::core::http::redirecting_client(Duration::from_secs(30))?;
    Ok(
        crate::core::async_rt::block_on(fetch_public_text(&client, &url))?
            .filter(|raw| !raw.is_empty()),
    )
}

/// Agent entries of a catalog, in catalog order. Layers are never listed: the
/// picker starts sessions, and a layer is not startable.
pub fn agent_entries(catalog: &RepoCatalog) -> Vec<RepoCatalogEntry> {
    catalog
        .agents
        .iter()
        .filter(|entry| entry.kind == ImageKind::Agent)
        .cloned()
        .collect()
}

struct CacheEntry {
    fetched_at: Instant,
    agents: Vec<RepoCatalogEntry>,
}

/// Short-TTL in-memory cache over [`load_catalog`], keyed by repository URL.
/// A failed fetch caches an empty agent list with its timestamp, so a dead
/// repository costs one attempt per window instead of one per request.
pub struct CatalogCache {
    entries: Mutex<HashMap<String, CacheEntry>>,
    ttl: Duration,
}

impl Default for CatalogCache {
    fn default() -> Self {
        Self::new(DEFAULT_TTL)
    }
}

impl CatalogCache {
    pub fn new(ttl: Duration) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            ttl,
        }
    }

    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    /// Agents from every repository, reusing entries younger than the TTL.
    /// `now` is the caller's clock, so a test advances the window without
    /// sleeping. A repo that fails to fetch contributes an empty list (and one
    /// `on_error` line per window); the returned list is never partial-failing.
    pub fn refresh_at(
        &self,
        repos: &[String],
        now: Instant,
        mut on_error: impl FnMut(&str, &RigError),
    ) -> Vec<RepoCatalogEntry> {
        let mut out = Vec::new();
        // The lock is never held across a fetch: two concurrent page loads can
        // duplicate one request, which is cheaper than serializing them.
        for repo in repos {
            let cached = {
                let entries = self.entries.lock().expect("catalog cache");
                entries.get(repo).and_then(|entry| {
                    (now.saturating_duration_since(entry.fetched_at) < self.ttl)
                        .then(|| entry.agents.clone())
                })
            };
            if let Some(agents) = cached {
                out.extend(agents);
                continue;
            }
            let agents = match load_catalog(repo) {
                Ok(catalog) => agent_entries(&catalog),
                Err(err) => {
                    on_error(repo, &err);
                    Vec::new()
                }
            };
            self.entries.lock().expect("catalog cache").insert(
                repo.clone(),
                CacheEntry {
                    fetched_at: now,
                    agents: agents.clone(),
                },
            );
            out.extend(agents);
        }
        out
    }

    /// [`Self::refresh_at`] on the wall clock.
    pub fn refresh(
        &self,
        repos: &[String],
        on_error: impl FnMut(&str, &RigError),
    ) -> Vec<RepoCatalogEntry> {
        self.refresh_at(repos, Instant::now(), on_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn catalog_json(agents: &[(&str, &str)]) -> String {
        let entries: Vec<String> = agents
            .iter()
            .map(|(name, tag)| {
                format!(
                    r#"{{"kind":"agent","name":"{name}","latest":"{tag}","description":"d","image":"https://repo.test/agents/{name}@{tag}","avatarUrl":"https://repo.test/agents/{name}@{tag}/avatar.png"}}"#
                )
            })
            .collect();
        format!(
            r#"{{"repo":"https://repo.test","updatedAt":"2026-01-01T00:00:00.000Z","agents":[{}],"layers":[]}}"#,
            entries.join(",")
        )
    }

    /// One HTTP server on a std thread answering every request with `body` and
    /// `status`, counting what it served. Returns its base URL and the counter.
    fn stub_server(status: &'static str, body: String) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub server");
        let port = listener.local_addr().expect("stub address").port();
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut socket) = stream else { return };
                let mut request = [0u8; 4096];
                let _ = socket.read(&mut request);
                counter.fetch_add(1, Ordering::SeqCst);
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes());
                let _ = socket.flush();
            }
        });
        (format!("http://127.0.0.1:{port}"), hits)
    }

    #[test]
    fn catalog_url_appends_the_key() {
        assert_eq!(
            catalog_url("https://repo.slopkit.dev"),
            "https://repo.slopkit.dev/catalog.json"
        );
        assert_eq!(
            catalog_url("s3://bucket/prefix"),
            "https://bucket.s3.amazonaws.com/prefix/catalog.json"
        );
    }

    #[test]
    fn parse_and_empty_catalog_carry_the_repo() {
        let catalog =
            parse_catalog("https://repo.test", &catalog_json(&[("a", "latest")])).unwrap();
        assert_eq!(catalog.agents.len(), 1);
        let empty = empty_catalog("https://repo.test");
        assert_eq!(empty.repo, "https://repo.test");
        assert!(empty.agents.is_empty());
    }

    #[test]
    fn a_404_is_an_empty_catalog_not_an_error() {
        let (url, _hits) = stub_server("404 Not Found", "nope".to_string());
        let catalog = load_catalog(&url).unwrap();
        assert!(catalog.agents.is_empty());
        assert!(agent_entries(&catalog).is_empty());
    }

    #[test]
    fn entries_are_parsed_from_a_repository() {
        let (url, _hits) = stub_server("200 OK", catalog_json(&[("deepwriter", "latest")]));
        let catalog = load_catalog(&url).unwrap();
        let agents = agent_entries(&catalog);
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].name, "deepwriter");
        assert_eq!(
            agents[0].image,
            "https://repo.test/agents/deepwriter@latest".to_string()
        );
    }

    #[test]
    fn layer_entries_never_become_agent_rows() {
        let body = r#"{"repo":"https://repo.test","agents":[{"kind":"agent","name":"a","latest":"latest","image":"i"}],"layers":[{"kind":"layer","name":"base","latest":"latest","image":"l"}]}"#;
        let (url, _hits) = stub_server("200 OK", body.to_string());
        let catalog = load_catalog(&url).unwrap();
        let agents = agent_entries(&catalog);
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].name, "a");
    }

    #[test]
    fn one_fetch_per_ttl_window_and_a_refetch_after_it() {
        let (url, hits) = stub_server("200 OK", catalog_json(&[("a", "latest")]));
        let cache = CatalogCache::new(Duration::from_secs(300));
        let repos = vec![url];
        let start = Instant::now();
        for offset in [0u64, 10, 120] {
            let agents = cache.refresh_at(
                &repos,
                start + Duration::from_secs(offset),
                |_: &str, _: &RigError| {},
            );
            assert_eq!(agents.len(), 1);
        }
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "one fetch inside the window"
        );
        let agents = cache.refresh_at(
            &repos,
            start + Duration::from_secs(301),
            |_: &str, _: &RigError| {},
        );
        assert_eq!(agents.len(), 1);
        assert_eq!(hits.load(Ordering::SeqCst), 2, "refetch past the TTL");
    }

    #[test]
    fn a_failing_repo_logs_once_per_window_and_yields_no_rows() {
        let (url, hits) = stub_server("500 Internal Server Error", "boom".to_string());
        let cache = CatalogCache::new(Duration::from_secs(300));
        let repos = vec![url];
        let start = Instant::now();
        let mut lines: Vec<String> = Vec::new();
        for offset in [0u64, 30, 90] {
            let agents =
                cache.refresh_at(&repos, start + Duration::from_secs(offset), |repo, err| {
                    lines.push(format!("{repo}: {}", err.message));
                });
            assert!(agents.is_empty(), "a dead repo contributes no rows");
        }
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "one attempt inside the window"
        );
        assert_eq!(lines.len(), 1, "one log line inside the window");
        assert!(lines[0].contains("500"));
        let _ = cache.refresh_at(
            &repos,
            start + Duration::from_secs(301),
            |_: &str, _: &RigError| {},
        );
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }
}
