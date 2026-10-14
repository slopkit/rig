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
///
/// Sync entry point for callers that own a thread (`rig-cli`). An async caller
/// must use [`load_catalog_async`] instead: this one drives the shared runtime
/// with `block_on`, which panics inside a tokio runtime.
pub fn load_catalog(repo: &str) -> Result<RepoCatalog, RigError> {
    let client = catalog_client()?;
    load_catalog_with(repo, &client)
}

/// [`load_catalog`] on a caller-supplied client, so a refresh over several
/// repositories reuses one TLS pool instead of building a client per repo.
pub fn load_catalog_with(repo: &str, client: &reqwest::Client) -> Result<RepoCatalog, RigError> {
    let url = catalog_url(repo);
    let body: Option<String> = crate::core::async_rt::block_on(fetch_public_text(client, &url))?;
    match body.filter(|raw| !raw.is_empty()) {
        Some(raw) => parse_catalog(repo, &raw),
        None => Ok(empty_catalog(repo)),
    }
}

/// The anonymous-HTTPS leg of a catalog read: the raw `catalog.json` body, or
/// `None` on a 404 or an empty body. `rig publish` calls this and falls back to
/// authenticated S3, so both loaders fetch and parse through one path.
pub fn load_public_catalog_text(repo: &str) -> Result<Option<String>, RigError> {
    let url = catalog_url(repo);
    let client = catalog_client()?;
    let body: Option<String> = crate::core::async_rt::block_on(fetch_public_text(&client, &url))?;
    Ok(body.filter(|raw| !raw.is_empty()))
}

/// Async [`load_catalog`] for callers already on a tokio worker (the runtime's
/// HTTP handlers). Awaits the request instead of driving a second runtime.
pub async fn load_catalog_async(repo: &str) -> Result<RepoCatalog, RigError> {
    let client = catalog_client()?;
    load_catalog_async_with(repo, &client).await
}

/// [`load_catalog_async`] on a caller-supplied client, so a refresh over several
/// repositories reuses one TLS pool instead of building a client per repo.
pub async fn load_catalog_async_with(
    repo: &str,
    client: &reqwest::Client,
) -> Result<RepoCatalog, RigError> {
    let url = catalog_url(repo);
    let body: Option<String> = fetch_public_text(client, &url).await?;
    match body.filter(|raw| !raw.is_empty()) {
        Some(raw) => parse_catalog(repo, &raw),
        None => Ok(empty_catalog(repo)),
    }
}

/// One HTTPS client for a catalog read: a bounded redirect chain and a whole
/// request deadline, the same policy the card fetcher uses.
pub fn catalog_client() -> Result<reqwest::Client, RigError> {
    crate::core::http::redirecting_client(Duration::from_secs(30))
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

    /// The cached agent list for `repo` when the entry is still inside the TTL.
    /// Never holds the lock past this call.
    fn fresh_agents(&self, repo: &str, now: Instant) -> Option<Vec<RepoCatalogEntry>> {
        let entries = self.entries.lock().expect("catalog cache");
        entries.get(repo).and_then(|entry| {
            (now.saturating_duration_since(entry.fetched_at) < self.ttl)
                .then(|| entry.agents.clone())
        })
    }

    /// Record a repo's agents (an empty list for a failure) at `now`.
    fn store_agents(&self, repo: &str, now: Instant, agents: &[RepoCatalogEntry]) {
        self.entries.lock().expect("catalog cache").insert(
            repo.to_string(),
            CacheEntry {
                fetched_at: now,
                agents: agents.to_vec(),
            },
        );
    }

    /// Agents from every repository, reusing entries younger than the TTL.
    /// `now` is the caller's clock, so a test advances the window without
    /// sleeping. A repo that fails to fetch contributes an empty list (and one
    /// `on_error` line per window); the returned list is never partial-failing.
    ///
    /// Sync entry point: it drives the fetch with `block_on`, so an async caller
    /// (the runtime's HTTP handlers) must use [`Self::refresh_at_async`], which
    /// would otherwise panic with "Cannot start a runtime from within a runtime".
    pub fn refresh_at(
        &self,
        repos: &[String],
        now: Instant,
        mut on_error: impl FnMut(&str, &RigError),
    ) -> Vec<RepoCatalogEntry> {
        let mut out = Vec::new();
        let mut stale: Vec<&String> = Vec::new();
        for repo in repos {
            match self.fresh_agents(repo, now) {
                Some(agents) => out.extend(agents),
                None => stale.push(repo),
            }
        }
        if stale.is_empty() {
            return out;
        }
        // One client for every repo that needs a fetch, mirroring the async path.
        let client = match catalog_client() {
            Ok(client) => client,
            Err(err) => {
                for repo in stale {
                    on_error(repo, &err);
                    self.store_agents(repo, now, &[]);
                }
                return out;
            }
        };
        for repo in stale {
            let agents = match load_catalog_with(repo, &client) {
                Ok(catalog) => agent_entries(&catalog),
                Err(err) => {
                    on_error(repo, &err);
                    Vec::new()
                }
            };
            self.store_agents(repo, now, &agents);
            out.extend(agents);
        }
        out
    }

    /// Async [`Self::refresh_at`]: awaits each fetch instead of driving a second
    /// runtime. Used by axum handlers, which already run on a tokio worker.
    pub async fn refresh_at_async(
        &self,
        repos: &[String],
        now: Instant,
        mut on_error: impl FnMut(&str, &RigError),
    ) -> Vec<RepoCatalogEntry> {
        // Resolve the fresh entries first, then build one client only if some
        // repo actually needs a fetch. A warm page costs no client at all.
        let mut out = Vec::new();
        let mut stale: Vec<&String> = Vec::new();
        for repo in repos {
            match self.fresh_agents(repo, now) {
                Some(agents) => out.extend(agents),
                None => stale.push(repo),
            }
        }
        if stale.is_empty() {
            return out;
        }
        let client = match catalog_client() {
            Ok(client) => client,
            Err(err) => {
                for repo in stale {
                    on_error(repo, &err);
                    self.store_agents(repo, now, &[]);
                }
                return out;
            }
        };
        for repo in stale {
            let agents = match load_catalog_async_with(repo, &client).await {
                Ok(catalog) => agent_entries(&catalog),
                Err(err) => {
                    on_error(repo, &err);
                    Vec::new()
                }
            };
            self.store_agents(repo, now, &agents);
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

    /// [`Self::refresh_at_async`] on the wall clock.
    pub async fn refresh_async(
        &self,
        repos: &[String],
        on_error: impl FnMut(&str, &RigError),
    ) -> Vec<RepoCatalogEntry> {
        self.refresh_at_async(repos, Instant::now(), on_error).await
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

    // --- the async path the runtime handlers use ---
    //
    // `#[tokio::test]` runs these on a tokio worker, which is the whole point:
    // if the async refresh ever reached for `block_on`, tokio would panic with
    // "Cannot start a runtime from within a runtime" and these fail rather than
    // the production homepage.

    #[tokio::test]
    async fn the_async_load_parses_a_repository() {
        let (url, _hits) = stub_server("200 OK", catalog_json(&[("operator", "latest")]));
        let catalog = load_catalog_async(&url).await.unwrap();
        let agents = agent_entries(&catalog);
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].name, "operator");
    }

    #[tokio::test]
    async fn the_async_load_treats_a_404_as_empty() {
        let (url, _hits) = stub_server("404 Not Found", "nope".to_string());
        let catalog = load_catalog_async(&url).await.unwrap();
        assert!(catalog.agents.is_empty());
    }

    #[tokio::test]
    async fn the_async_refresh_honours_the_ttl_like_the_sync_one() {
        let (url, hits) = stub_server("200 OK", catalog_json(&[("a", "latest")]));
        let cache = CatalogCache::new(Duration::from_secs(300));
        let repos = vec![url];
        let start = Instant::now();
        for offset in [0u64, 10, 120] {
            let agents = cache
                .refresh_at_async(
                    &repos,
                    start + Duration::from_secs(offset),
                    |_: &str, _: &RigError| {},
                )
                .await;
            assert_eq!(agents.len(), 1);
        }
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "one request inside the window"
        );
        let agents = cache
            .refresh_at_async(
                &repos,
                start + Duration::from_secs(301),
                |_: &str, _: &RigError| {},
            )
            .await;
        assert_eq!(agents.len(), 1);
        assert_eq!(hits.load(Ordering::SeqCst), 2, "refetch past the TTL");
    }

    #[tokio::test]
    async fn the_async_refresh_reports_a_failure_without_failing_the_page() {
        let (url, hits) = stub_server("500 Internal Server Error", "boom".to_string());
        let cache = CatalogCache::new(Duration::from_secs(300));
        let repos = vec![url];
        let mut lines: Vec<String> = Vec::new();
        let agents = cache
            .refresh_at_async(&repos, Instant::now(), |repo, err| {
                lines.push(format!("{repo}: {}", err.message));
            })
            .await;
        assert!(agents.is_empty(), "a dead repo contributes no rows");
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("500"));
        // The failure is cached, so a second load inside the window does not retry.
        let _ = cache
            .refresh_at_async(&repos, Instant::now(), |_: &str, _: &RigError| {})
            .await;
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn the_async_refresh_fetches_every_repo_exactly_once_per_window() {
        let (first, first_hits) = stub_server("200 OK", catalog_json(&[("alpha", "latest")]));
        let (second, second_hits) = stub_server("200 OK", catalog_json(&[("beta", "latest")]));
        let cache = CatalogCache::new(Duration::from_secs(300));
        let repos = vec![first, second];
        let start = Instant::now();

        let agents = cache
            .refresh_at_async(&repos, start, |_: &str, _: &RigError| {})
            .await;
        let mut names: Vec<&str> = agents.iter().map(|entry| entry.name.as_str()).collect();
        names.sort();
        assert_eq!(names, vec!["alpha", "beta"]);

        // A second load inside the window is served entirely from the cache.
        let warm = cache
            .refresh_at_async(
                &repos,
                start + Duration::from_secs(60),
                |_: &str, _: &RigError| {},
            )
            .await;
        assert_eq!(warm.len(), 2);
        assert_eq!(first_hits.load(Ordering::SeqCst), 1);
        assert_eq!(second_hits.load(Ordering::SeqCst), 1);

        // Past the TTL both are refetched.
        let _ = cache
            .refresh_at_async(
                &repos,
                start + Duration::from_secs(301),
                |_: &str, _: &RigError| {},
            )
            .await;
        assert_eq!(first_hits.load(Ordering::SeqCst), 2);
        assert_eq!(second_hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_warm_async_refresh_returns_rows_without_touching_the_network() {
        let (url, hits) = stub_server("200 OK", catalog_json(&[("alpha", "latest")]));
        let cache = CatalogCache::new(Duration::from_secs(300));
        let repos = vec![url];
        let start = Instant::now();
        let _ = cache
            .refresh_at_async(&repos, start, |_: &str, _: &RigError| {})
            .await;
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        // No client is built for a fully warm cache, so nothing can be requested.
        let warm = cache
            .refresh_at_async(
                &repos,
                start + Duration::from_secs(10),
                |_: &str, _: &RigError| {},
            )
            .await;
        assert_eq!(warm.len(), 1);
        assert_eq!(warm[0].name, "alpha");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_sync_refresh_fetches_every_repo_exactly_once_per_window() {
        let (first, first_hits) = stub_server("200 OK", catalog_json(&[("alpha", "latest")]));
        let (second, second_hits) = stub_server("200 OK", catalog_json(&[("beta", "latest")]));
        let cache = CatalogCache::new(Duration::from_secs(300));
        let repos = vec![first, second];
        let start = Instant::now();
        let agents = cache.refresh_at(&repos, start, |_: &str, _: &RigError| {});
        assert_eq!(agents.len(), 2);
        let _ = cache.refresh_at(
            &repos,
            start + Duration::from_secs(60),
            |_: &str, _: &RigError| {},
        );
        assert_eq!(first_hits.load(Ordering::SeqCst), 1);
        assert_eq!(second_hits.load(Ordering::SeqCst), 1);
    }
}
