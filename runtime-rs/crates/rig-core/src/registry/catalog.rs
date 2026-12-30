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
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::Instant;

use crate::core::card::{RepoCatalog, RepoCatalogEntry};
use crate::core::error::RigError;
use crate::core::image_ref::ImageKind;
use crate::registry::s3::public_object_url;

/// How long [`CatalogCache`] leaves a repository alone after a fetch, also one
/// that failed.
const TTL: Duration = Duration::from_secs(300);

/// The whole-request deadline of a catalog read. Shorter than [`TTL`], so a
/// repository has one fetch at a time.
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// How long after the start of a fetch a page still waits for a repository
/// that has sent no list yet.
const FIRST_LIST_WAIT: Duration = Duration::from_secs(2);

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
pub async fn load_catalog(repo: &str) -> Result<RepoCatalog, RigError> {
    // A bounded redirect chain, the same policy the card fetcher uses.
    let client = crate::core::http::redirecting_client(FETCH_TIMEOUT)?;
    let body = fetch_public_text(&client, &catalog_url(repo)).await?;
    match body.filter(|raw| !raw.is_empty()) {
        Some(raw) => parse_catalog(repo, &raw),
        None => Ok(empty_catalog(repo)),
    }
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

/// What is known of one repository.
#[derive(Default)]
struct Known {
    /// The last list it sent. A failed fetch keeps it.
    agents: Option<Vec<RepoCatalogEntry>>,
    /// The start of the last fetch, successful or not.
    asked: Option<Instant>,
    fetching: bool,
}

/// The agents each repository publishes, by repository URL. A page shows the
/// last list a repository sent, and one fetch per [`TTL`], shared by all pages,
/// refreshes it behind them.
#[derive(Default)]
pub struct CatalogCache {
    repos: Mutex<HashMap<String, watch::Sender<Known>>>,
}

impl CatalogCache {
    /// Agents from every repository, in the order of `repos`. Waits only for a
    /// repository that has sent no list yet, and only until
    /// [`FIRST_LIST_WAIT`] after its fetch started; without a list by then it
    /// adds no agents. `on_error` hears of each failed fetch.
    pub async fn refresh_async(
        &self,
        repos: &[String],
        on_error: impl Fn(&str, &RigError) + Clone + Send + 'static,
    ) -> Vec<RepoCatalogEntry> {
        // All fetches start before the first wait.
        let known: Vec<_> = repos
            .iter()
            .map(|repo| self.fetch_when_due(repo, on_error.clone()))
            .collect();
        let mut agents = Vec::new();
        for (mut known, asked) in known {
            let settled = known.wait_for(|known| known.agents.is_some() || !known.fetching);
            let _ = tokio::time::timeout_at(asked + FIRST_LIST_WAIT, settled).await;
            agents.extend(known.borrow().agents.iter().flatten().cloned());
        }
        agents
    }

    /// What is known of `repo`, and when it was last asked: now, when that was
    /// [`TTL`] ago. The fetch is a task of its own, so a visitor that leaves
    /// does not stop it.
    fn fetch_when_due(
        &self,
        repo: &str,
        on_error: impl Fn(&str, &RigError) + Send + 'static,
    ) -> (watch::Receiver<Known>, Instant) {
        let mut repos = self.repos.lock().expect("catalog cache");
        let known = repos.entry(repo.to_string()).or_default();
        let last = known.borrow().asked;
        if let Some(asked) = last.filter(|asked| asked.elapsed() < TTL) {
            return (known.subscribe(), asked);
        }
        let now = Instant::now();
        known.send_modify(|known| {
            known.asked = Some(now);
            known.fetching = true;
        });
        let (known, repo) = (known.clone(), repo.to_string());
        let receiver = known.subscribe();
        tokio::spawn(async move {
            let fetched = load_catalog(&repo).await;
            if let Err(err) = &fetched {
                on_error(&repo, err);
            }
            known.send_modify(|known| {
                known.fetching = false;
                if let Ok(catalog) = fetched {
                    known.agents = Some(agent_entries(&catalog));
                }
            });
        });
        (receiver, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{mpsc, Arc};

    fn catalog_json(agents: &[(&str, &str)]) -> String {
        let entries: Vec<String> = agents
            .iter()
            .map(|(name, tag)| {
                format!(
                    r#"{{"kind":"agent","name":"{name}","latest":"{tag}","description":"d","image":"https://repo.test/agents/{name}/tags/{tag}","avatarUrl":"https://repo.test/agents/{name}/tags/{tag}/avatar.png"}}"#
                )
            })
            .collect();
        format!(
            r#"{{"repo":"https://repo.test","updatedAt":"2026-01-01T00:00:00.000Z","agents":[{}],"layers":[]}}"#,
            entries.join(",")
        )
    }

    /// A repository that counts its requests and answers each with the next
    /// `(status, body)` it is sent, however long that takes.
    fn repository() -> (
        String,
        Arc<AtomicUsize>,
        mpsc::Sender<(&'static str, String)>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub server");
        let port = listener.local_addr().expect("stub address").port();
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        let (answer, answers) = mpsc::channel::<(&'static str, String)>();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut socket) = stream else { return };
                let mut request = [0u8; 4096];
                let _ = socket.read(&mut request);
                counter.fetch_add(1, Ordering::SeqCst);
                let Ok((status, body)) = answers.recv() else {
                    return;
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes());
                let _ = socket.flush();
            }
        });
        (format!("http://127.0.0.1:{port}"), hits, answer)
    }

    fn answering(status: &'static str, body: String) -> String {
        let (url, _hits, answer) = repository();
        answer.send((status, body)).unwrap();
        url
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

    #[tokio::test]
    async fn a_404_is_an_empty_catalog_not_an_error() {
        let url = answering("404 Not Found", "nope".to_string());
        let catalog = load_catalog(&url).await.unwrap();
        assert!(catalog.agents.is_empty());
        assert!(agent_entries(&catalog).is_empty());
    }

    #[tokio::test]
    async fn entries_are_parsed_from_a_repository() {
        let url = answering("200 OK", catalog_json(&[("deepwriter", "latest")]));
        let catalog = load_catalog(&url).await.unwrap();
        let agents = agent_entries(&catalog);
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].name, "deepwriter");
        assert_eq!(
            agents[0].image,
            "https://repo.test/agents/deepwriter/tags/latest".to_string()
        );
    }

    #[tokio::test]
    async fn layer_entries_never_become_agent_rows() {
        let body = r#"{"repo":"https://repo.test","agents":[{"kind":"agent","name":"a","latest":"latest","image":"i"}],"layers":[{"kind":"layer","name":"base","latest":"latest","image":"l"}]}"#;
        let url = answering("200 OK", body.to_string());
        let catalog = load_catalog(&url).await.unwrap();
        let agents = agent_entries(&catalog);
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].name, "a");
    }

    /// The names a page would list.
    async fn names(cache: &CatalogCache, repos: &[String]) -> Vec<String> {
        let agents = cache.refresh_async(repos, |_, _| {}).await;
        agents.into_iter().map(|agent| agent.name).collect()
    }

    /// The window ends. The clock runs on afterwards: a paused one would jump
    /// over the waits for a real socket.
    async fn next_window() {
        tokio::time::pause();
        tokio::time::advance(TTL).await;
        tokio::time::resume();
    }

    async fn until(what: impl Fn() -> bool) {
        let done = async {
            while !what() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        };
        let done = tokio::time::timeout(Duration::from_secs(20), done).await;
        done.expect("it happens");
    }

    fn fetching(cache: &CatalogCache, repo: &str) -> bool {
        cache.repos.lock().unwrap()[repo].borrow().fetching
    }

    #[tokio::test]
    async fn pages_share_one_fetch_that_outlives_a_visitor() {
        let (url, hits, answer) = repository();
        let cache = CatalogCache::default();
        let repos = [url];
        let left = tokio::time::timeout(Duration::ZERO, names(&cache, &repos)).await;
        assert!(left.is_err(), "it waits for the first list");
        let (first, second, ()) =
            tokio::join!(names(&cache, &repos), names(&cache, &repos), async {
                until(|| hits.load(Ordering::SeqCst) == 1).await;
                answer
                    .send(("200 OK", catalog_json(&[("a", "1")])))
                    .unwrap();
            });
        assert_eq!([first, second], [["a"], ["a"]]);
        assert_eq!(names(&cache, &repos).await, ["a"]);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn the_known_list_is_shown_while_and_after_a_fetch_fails() {
        let (url, hits, answer) = repository();
        let cache = CatalogCache::default();
        let repos = [url];
        let errors = Arc::new(Mutex::new(Vec::new()));
        let page = || {
            let errors = errors.clone();
            cache.refresh_async(&repos, move |repo, err| {
                let line = format!("{repo}: {}", err.message);
                errors.lock().unwrap().push(line);
            })
        };
        answer
            .send(("200 OK", catalog_json(&[("a", "1")])))
            .unwrap();
        assert_eq!(page().await[0].name, "a");

        next_window().await;
        let unanswered = tokio::time::timeout(FIRST_LIST_WAIT / 2, page()).await;
        assert_eq!(unanswered.expect("no wait")[0].name, "a");
        answer.send(("500 Oh no", "boom".to_string())).unwrap();
        until(|| !fetching(&cache, &repos[0])).await;
        for _ in 0..2 {
            assert_eq!(page().await[0].name, "a");
        }
        assert_eq!(hits.load(Ordering::SeqCst), 2, "one try in this window");
        let lines = errors.lock().unwrap().clone();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with(&repos[0]) && lines[0].contains("500"));

        next_window().await;
        answer
            .send(("200 OK", catalog_json(&[("b", "1")])))
            .unwrap();
        page().await;
        until(|| !fetching(&cache, &repos[0])).await;
        assert_eq!(page().await[0].name, "b");
        assert_eq!(hits.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn a_first_fetch_that_fails_holds_nobody_up() {
        let (url, hits, answer) = repository();
        let cache = CatalogCache::default();
        let repos = [url];
        answer.send(("500 Oh no", "boom".to_string())).unwrap();
        let started = Instant::now();
        for _ in 0..2 {
            assert!(names(&cache, &repos).await.is_empty());
        }
        assert!(started.elapsed() < FIRST_LIST_WAIT);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn repositories_that_never_answer_hold_a_page_up_once_for_two_seconds() {
        let healthy = answering("200 OK", catalog_json(&[("a", "1")]));
        let (hanging, _, _open) = repository();
        let (another, _, _open) = repository();
        let cache = CatalogCache::default();
        let repos = [hanging, another, healthy];
        assert_eq!(names(&cache, &repos[2..]).await, ["a"]);

        // Paused, the clock jumps to the end of the wait.
        tokio::time::pause();
        let started = Instant::now();
        assert_eq!(names(&cache, &repos).await, ["a"]);
        let waited = started.elapsed();
        assert!(waited >= FIRST_LIST_WAIT, "{waited:?}");
        assert!(waited < FIRST_LIST_WAIT * 11 / 10, "{waited:?}");
        assert!(fetching(&cache, &repos[0]), "the fetch goes on");
        let started = Instant::now();
        assert_eq!(names(&cache, &repos).await, ["a"]);
        assert_eq!(started.elapsed(), Duration::ZERO);
    }
}
