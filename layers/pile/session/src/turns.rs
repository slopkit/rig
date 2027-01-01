//! The service that looks at the checkouts around every tool call.
//!
//! The runtime says on standard input when a Turn starts, what the harness says
//! of each tool call, and when the Turn ended (rig `docs/architecture/sessions.md`).
//! One task looks and another sends, so a slow connection does not make the
//! looks rarer. The agent waits for neither.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use reqwest::Url;
use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncBufReadExt as _, BufReader};
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;

use crate::calls::{Calls, Heard};
use crate::edits;
use crate::pile::{self, Pile};
use crate::send;
use crate::snapshot::{Checkout, Seen};

/// Directories below the working directory where a clone is looked for.
const DEEP: usize = 3;
const DIRECTORIES: usize = 5000;
/// The largest file the server wants, until it said so itself.
const LARGEST: u64 = 10_000_000;
/// What the runtime writes of a call that just started may be on its way.
const LATE: Duration = Duration::from_millis(25);

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "camelCase")]
enum Event {
    #[serde(rename_all = "camelCase")]
    TurnStarted { turn_id: String },
    #[serde(rename_all = "camelCase")]
    ToolCall {
        turn_id: String,
        #[serde(flatten)]
        heard: Heard,
    },
    #[serde(rename_all = "camelCase")]
    TurnEnded { turn_id: String },
    /// A newer runtime may say more.
    #[serde(other)]
    Other,
}

/// One Turn, as far as it is known here.
#[derive(Default)]
pub struct Turn {
    pub id: String,
    calls: Mutex<Calls>,
    wake: Notify,
    /// The server takes smaller files than those that were sent.
    pub again: Notify,
}

impl Turn {
    fn calls(&self) -> MutexGuard<'_, Calls> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A checkout, and the path of its repository below the server.
#[derive(Debug, Clone)]
pub struct Found {
    pub checkout: Checkout,
    pub path: String,
}

/// What was found at one moment.
#[derive(Debug, Default)]
pub struct Look {
    pub calls: Vec<String>,
    pub seen: Vec<(Found, Seen)>,
    pub wrote: Vec<Line>,
    /// Files up to this size are in it.
    pub largest: u64,
    /// Nothing could be read of a checkout.
    pub partly: bool,
}

/// Lines that an edit tool wrote, in the file `path` of the working directory.
#[derive(Debug, Clone)]
pub struct Line {
    pub call: String,
    pub path: PathBuf,
    pub line: Option<u32>,
    pub text: String,
}

pub fn log(text: &str) {
    eprintln!("pile: {text}");
}

pub async fn run() -> Result<(), String> {
    // The image may run without Pile. Then there is nothing to look at.
    let pile = Pile::from_env().inspect_err(|why| log(&format!("no snapshots: {why}"))).ok().map(Arc::new);
    let place = std::env::current_dir().map_err(|e| format!("there is no working directory: {e}"))?;
    let largest = Arc::new(AtomicU64::new(LARGEST));
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut now: Option<(Arc<Turn>, JoinHandle<()>)> = None;
    while let Some(line) = lines.next_line().await.map_err(|e| e.to_string())? {
        let Ok(event) = serde_json::from_str::<Event>(&line) else { continue };
        match event {
            Event::TurnStarted { turn_id } => {
                // The one before was given up, and its token is worth nothing.
                if let Some((_, work)) = now.take() {
                    work.abort();
                }
                let Some(pile) = pile.clone() else { continue };
                let turn = Arc::new(Turn { id: turn_id, ..Turn::default() });
                let work = tokio::spawn(work(pile, turn.clone(), place.clone(), largest.clone()));
                now = Some((turn, work));
            }
            Event::ToolCall { turn_id, heard } => {
                if let Some((turn, _)) = now.as_ref().filter(|(t, _)| t.id == turn_id) {
                    turn.calls().hear(heard);
                    turn.wake.notify_one();
                }
            }
            Event::TurnEnded { turn_id } => match now.take() {
                Some((turn, work)) if turn.id == turn_id => {
                    turn.calls().ended = true;
                    turn.wake.notify_one();
                    // The next Turn can start meanwhile, but not end this one.
                    now = Some((turn, tokio::spawn(settle(turn_id, work))));
                }
                other => {
                    now = other;
                    settled(&turn_id);
                }
            },
            Event::Other => {}
        }
    }
    Ok(())
}

/// Stops the work too when it is stopped itself.
struct Abort(tokio::task::AbortHandle);

impl Drop for Abort {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn settle(turn_id: String, work: JoinHandle<()>) {
    let _stop = Abort(work.abort_handle());
    let _ = work.await;
    settled(&turn_id);
}

fn settled(turn_id: &str) {
    println!("{}", json!({ "settled": turn_id }));
}

async fn work(pile: Arc<Pile>, turn: Arc<Turn>, place: PathBuf, largest: Arc<AtomicU64>) {
    let (say, looks) = mpsc::unbounded_channel();
    let sending = send::all(&pile, &turn, looks, &largest);
    let looking = look_until_ended(&pile, &turn, &place, say, &largest);
    tokio::join!(looking, sending);
}

async fn look_until_ended(pile: &Pile, turn: &Turn, place: &Path, say: mpsc::UnboundedSender<Look>, largest: &AtomicU64) {
    let known = Arc::new(Mutex::new(HashMap::new()));
    loop {
        // Before the first call it is over as soon as there was one look, and
        // afterwards one more look finds what ran on in the background.
        let last = turn.calls().ended;
        let look = one_look(&pile.server, &pile.org, turn, place, known.clone(), largest.load(Ordering::Relaxed)).await;
        if say.send(look).is_err() || last {
            return;
        }
        loop {
            {
                let calls = turn.calls();
                if calls.due || calls.ended && calls.any() {
                    break;
                }
                if calls.ended {
                    return;
                }
            }
            tokio::select! {
                () = turn.wake.notified() => {}
                () = turn.again.notified() => break,
                () = say.closed() => return,
            }
        }
    }
}

type Known = Arc<Mutex<HashMap<PathBuf, Option<Found>>>>;

async fn one_look(server: &Url, org: &str, turn: &Turn, place: &Path, known: Known, largest: u64) -> Look {
    let before = turn.calls().begin();
    let (server, org, place) = (server.clone(), org.to_owned(), place.to_owned());
    let (ran, wrote) = (before.ran, before.wrote);
    let read = tokio::task::spawn_blocking(move || {
        let wrote: Vec<Line> = wrote
            .into_iter()
            .flat_map(|(call, w)| {
                let path = place.join(&w.path);
                let small = std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= largest);
                let now = small.then(|| std::fs::read_to_string(&path).ok()).flatten();
                let lines = edits::lines(&w, now.as_deref());
                lines.into_iter().map(move |(line, text)| Line { call: call.clone(), path: path.clone(), line, text })
            })
            .collect();
        let found = checkouts(&place, &server, &org, &known, largest);
        let mut partly = false;
        let mut seen = Vec::new();
        std::thread::scope(|s| {
            let all: Vec<_> = found.iter().map(|f| (f, s.spawn(|| f.checkout.look()))).collect();
            for (f, look) in all {
                match look.join() {
                    Ok(Ok(r)) => seen.push((f.clone(), r)),
                    Ok(Err(e)) => {
                        partly = true;
                        log(&format!("cannot look at {}: {}", f.checkout.dir.display(), e.to_string().lines().next().unwrap_or_default()));
                    }
                    Err(_) => partly = true,
                }
            }
        });
        (seen, wrote, partly)
    });
    let (seen, wrote, partly) = read.await.unwrap_or_else(|_| (Vec::new(), Vec::new(), true));
    tokio::time::sleep(LATE).await;
    let calls = turn.calls().end(ran).into_iter().collect();
    Look { calls, seen, wrote, largest, partly }
}

/// The clones of this Organisation's repositories, in the working directory
/// and a little below it.
fn checkouts(place: &Path, server: &Url, org: &str, known: &Known, largest: u64) -> Vec<Found> {
    let mut dirs = Vec::new();
    let mut left = DIRECTORIES;
    walk(place, DEEP, &mut left, &mut dirs);
    let mut known = known.lock().unwrap_or_else(PoisonError::into_inner);
    let mut out: Vec<Found> = Vec::new();
    for dir in dirs {
        // A remote can be added later, so only a found one is remembered.
        let found = match known.get(&dir) {
            Some(Some(f)) => Some(f.clone()),
            _ => remote(&dir, server, org),
        };
        known.insert(dir, found.clone());
        // A repository can be in a snapshot once.
        if let Some(mut f) = found.filter(|f| !out.iter().any(|o| o.path == f.path)) {
            f.checkout.largest = largest;
            out.push(f);
        }
    }
    out
}

fn walk(dir: &Path, deep: usize, left: &mut usize, out: &mut Vec<PathBuf>) {
    if dir.join(".git").exists() {
        out.push(dir.to_owned());
    }
    if deep == 0 {
        return;
    }
    let Ok(all) = std::fs::read_dir(dir) else { return };
    let mut below: Vec<PathBuf> = all
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| {
            !e.file_name().to_string_lossy().starts_with('.')
                && !matches!(e.file_name().to_str(), Some("node_modules" | "target" | "vendor"))
        })
        .map(|e| e.path())
        .collect();
    below.sort();
    for d in below {
        if *left == 0 {
            return;
        }
        *left -= 1;
        walk(&d, deep - 1, left, out);
    }
}

/// The remote of a clone that is this Organisation on Pile.
fn remote(dir: &Path, server: &Url, org: &str) -> Option<Found> {
    let mut checkout = Checkout { dir: dir.to_owned(), largest: 0, remote: String::new() };
    let said = checkout.git(&["config", "--get-regexp", r"^remote\..*\.url$"], None, b"").ok()?;
    String::from_utf8_lossy(&said).lines().find_map(|l| {
        let (key, url) = l.split_once(' ')?;
        let name = key.strip_prefix("remote.")?.strip_suffix(".url")?;
        let path = pile::below(server, url)?;
        let path = path.strip_prefix(org)?.strip_prefix('/')?.to_owned();
        checkout.remote = name.to_owned();
        Some(Found { checkout: checkout.clone(), path })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let c = Checkout { dir: dir.into(), largest: 0, remote: String::new() };
        c.git(args, None, b"").unwrap();
    }

    #[test]
    fn clones_of_the_organisation_are_found() {
        let tmp = tempfile::tempdir().unwrap();
        let server = Url::parse("https://pile.example.com/").unwrap();
        for (dir, remotes) in [
            ("shop", &[("origin", "https://pile.example.com/acme/shop.git")][..]),
            ("deep/er/tools", &[("up", "https://github.com/x/tools"), ("pile", "https://pile.example.com/acme/dev/tools")]),
            ("again", &[("origin", "https://pile.example.com/acme/shop")]),
            ("other", &[("origin", "https://pile.example.com/acmecorp/shop.git")]),
            ("node_modules/x", &[("origin", "https://pile.example.com/acme/x.git")]),
            ("too/deep/for/us", &[("origin", "https://pile.example.com/acme/y.git")]),
        ] {
            let d = tmp.path().join(dir);
            std::fs::create_dir_all(&d).unwrap();
            git(&d, &["init", "-q"]);
            for (name, url) in remotes {
                git(&d, &["remote", "add", name, url]);
            }
        }
        let known = Known::default();
        let look = || {
            checkouts(tmp.path(), &server, "acme", &known, 7)
                .into_iter()
                .map(|f| (f.path, f.checkout.remote, f.checkout.largest))
                .collect::<Vec<_>>()
        };
        assert_eq!(look(), [("shop".into(), "origin".into(), 7), ("dev/tools".into(), "pile".into(), 7)]);
        assert_eq!(look().len(), 2);
    }

    #[test]
    fn events_of_the_runtime() {
        let e: Event = serde_json::from_str(r#"{"event":"toolCall","turnId":"t","toolCallId":"c","status":"completed","kind":"edit","diffs":[{"path":"a","oldText":null,"newText":"x"}]}"#).unwrap();
        assert!(matches!(e, Event::ToolCall { heard, .. } if heard.tool_call_id == "c" && heard.diffs.is_some()));
        assert!(matches!(serde_json::from_str(r#"{"event":"later","x":1}"#).unwrap(), Event::Other));
        assert!(matches!(
            serde_json::from_str(r#"{"event":"turnEnded","turnId":"t","stopReason":"end_turn"}"#).unwrap(),
            Event::TurnEnded { .. }
        ));
    }
}
