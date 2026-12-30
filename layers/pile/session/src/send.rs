//! Sends the looks of one Turn, in order.
//!
//! A look that cannot be sent is not lost: its tool calls go into the next one,
//! because that has everything that changed since the last one that arrived.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use reqwest::{StatusCode, header};
use tokio::sync::mpsc;

use crate::pile::{Failed, Pile};
use crate::secrets;
use crate::snapshot::{self, Seen};
use crate::turns::{Found, Line, Look, Turn, log};
use crate::wire::{ExactEdit, Mark, MarkRepo, Repo, SoFar, Taken, Thread};

/// The limits of the server.
const CALLS: usize = 100;
const EDITS: usize = 1000;
const ID: usize = 200;
const TEXT: usize = 8_000_000;
/// Smaller than this the limit for files does not get.
const SMALLEST: u64 = 100_000;

struct Sender<'a> {
    pile: &'a Pile,
    turn: &'a Turn,
    largest: &'a AtomicU64,
    next: u32,
    /// The server's numbers have to be asked for again.
    lost: bool,
    /// What the server has of each repository.
    known: HashMap<String, Seen>,
    /// Repository by its path.
    ids: HashMap<String, String>,
    /// Those of the Thread. Of others the server takes nothing.
    mine: HashSet<String>,
    /// Calls of looks that did not arrive.
    left: BTreeSet<String>,
}

/// The rest of the Turn is not sent.
struct Over;

pub async fn all(pile: &Pile, turn: &Turn, mut looks: mpsc::UnboundedReceiver<Look>, largest: &AtomicU64) {
    let mut s = Sender {
        pile,
        turn,
        largest,
        next: 1,
        lost: true,
        known: HashMap::new(),
        ids: HashMap::new(),
        mine: HashSet::new(),
        left: BTreeSet::new(),
    };
    while let Some(look) = looks.recv().await {
        if s.send(look).await.is_err() {
            return;
        }
    }
}

impl Sender<'_> {
    fn at(&self, path: &str) -> String {
        self.pile.of_thread(&format!("/turns/{}/snapshots{path}", self.turn.id))
    }

    fn over(&self, why: &Failed) -> Over {
        log(&format!("no more snapshots of turn {}: {why}", self.turn.id));
        Over
    }

    /// Where the server is. `false` when it cannot be reached.
    async fn ask(&mut self) -> Result<bool, Over> {
        for wait in WAITS {
            match self.pile.get::<SoFar>(self.at("")).await {
                Ok(s) => {
                    self.next = s.next;
                    self.known = s.repos.into_iter().map(|r| (r.repo, Seen { tree: r.tree, head: r.head, left_out: r.left_out })).collect();
                    // One that was made smaller here stays so.
                    self.largest.fetch_min(s.file_bytes, Ordering::Relaxed);
                    self.lost = false;
                    return Ok(true);
                }
                Err(e @ Failed::Refused(..)) => return Err(self.over(&e)),
                Err(Failed::Lost(_)) => tokio::time::sleep(wait).await,
            }
        }
        Ok(false)
    }

    /// Which of the checkouts belong to the Thread. A repository can join it at
    /// any time, when its branch is pushed.
    async fn belongs(&mut self, seen: &[(Found, Seen)], anew: bool) {
        let unknown = |s: &Self| seen.iter().any(|(f, _)| !s.ids.contains_key(&f.path));
        if unknown(self)
            && let Ok(all) = self.pile.get::<Vec<Repo>>(self.pile.api("repos")).await
        {
            self.ids = all.into_iter().map(|r| (r.path, r.id)).collect();
        }
        let outside = seen.iter().any(|(f, _)| self.ids.get(&f.path).is_some_and(|id| !self.mine.contains(id)));
        if (outside || anew)
            && let Ok(t) = self.pile.get::<Thread>(self.pile.of_thread("")).await
        {
            self.mine = t.repos.into_iter().map(|r| r.repo).collect();
        }
    }

    async fn send(&mut self, look: Look) -> Result<(), Over> {
        self.left.extend(look.calls.iter().cloned());
        if self.lost && !self.ask().await? {
            return Ok(());
        }
        if look.largest > self.largest.load(Ordering::Relaxed) {
            self.turn.again.notify_one();
            return Ok(());
        }
        self.belongs(&look.seen, false).await;
        let mut whole = false;
        for _ in 0..4 {
            let now: Vec<(String, &Found, &Seen)> = look
                .seen
                .iter()
                .filter_map(|(f, s)| Some((self.ids.get(&f.path).filter(|id| self.mine.contains(*id))?.clone(), f, s)))
                .filter(|(id, _, s)| self.next == 1 || self.known.get(id).is_none_or(|k| k.tree != s.tree || k.head != s.head))
                .collect();
            if now.is_empty() {
                // Nothing changed, so these calls did nothing.
                self.arrived(&look);
                return Ok(());
            }
            let known = if whole { HashMap::new() } else { self.known.clone() };
            let Ok((kind, body)) = self.body(&look, &now, known, whole) else {
                log("cannot pack a snapshot");
                return Ok(());
            };
            match self.put(&kind, body).await {
                Ok(t) => {
                    self.next = t.next;
                    let sent: Vec<_> = now.iter().map(|(id, _, s)| (id.clone(), (*s).clone())).collect();
                    self.known.extend(sent);
                    self.arrived(&look);
                    return Ok(());
                }
                // Nobody knows whether it arrived.
                Err(Failed::Lost(_)) => {
                    self.lost = true;
                    return Ok(());
                }
                Err(Failed::Refused(StatusCode::PAYLOAD_TOO_LARGE, _)) => {
                    let smaller = (look.largest / 10).max(SMALLEST);
                    if smaller < look.largest {
                        self.largest.fetch_min(smaller, Ordering::Relaxed);
                        self.turn.again.notify_one();
                    }
                    return Ok(());
                }
                // Something it should have is not there.
                Err(Failed::Refused(StatusCode::BAD_REQUEST | StatusCode::CONFLICT, _)) if !whole => whole = true,
                Err(Failed::Refused(StatusCode::CONFLICT, _)) => {
                    // Its number, a repository, or the Turn: that is over when
                    // this is refused as well.
                    if !self.ask().await? {
                        return Ok(());
                    }
                    self.belongs(&look.seen, true).await;
                }
                Err(Failed::Refused(StatusCode::BAD_REQUEST, why)) => {
                    log(&format!("a snapshot was refused: {why}"));
                    return Ok(());
                }
                Err(e) => return Err(self.over(&e)),
            }
        }
        Ok(())
    }

    /// The server knows how everything was at this look.
    fn arrived(&mut self, look: &Look) {
        self.left.clear();
        if look.partly {
            self.left.extend(look.calls.iter().cloned());
        }
    }

    fn body(
        &self,
        look: &Look,
        now: &[(String, &Found, &Seen)],
        known: HashMap<String, Seen>,
        whole: bool,
    ) -> Result<(String, Vec<u8>), ()> {
        let calls: Vec<String> = self.left.iter().take(CALLS).map(|c| short(c)).collect();
        tokio::task::block_in_place(|| {
            let mut packs = Vec::new();
            for (id, f, s) in now {
                let pack = if whole { f.checkout.whole_pack(s).map(Some) } else { f.checkout.pack(s, known.get(id)) };
                packs.extend(pack.map_err(|e| log(&e.to_string()))?.map(|p| (id.clone(), p)));
            }
            let mark = Mark {
                edits: exact(&look.wrote, now, &calls),
                calls,
                checkout: String::new(),
                repos: now
                    .iter()
                    .map(|(id, _, s)| MarkRepo {
                        repo: id.clone(),
                        tree: s.tree.clone(),
                        head: s.head.clone(),
                        left_out: s.left_out.clone(),
                    })
                    .collect(),
            };
            snapshot::body(&mark, &packs).map_err(|_| ())
        })
    }

    async fn put(&self, kind: &str, body: Vec<u8>) -> Result<Taken, Failed> {
        let address = self.at(&format!("/{}", self.next));
        let mut last = Failed::Lost(String::new());
        for wait in WAITS {
            let r = self
                .pile
                .ask(|h| h.put(&address).header(header::CONTENT_TYPE, kind).timeout(Duration::from_secs(60)).body(body.clone()))
                .await;
            match r {
                Err(e @ Failed::Lost(_)) => last = e,
                done => return done,
            }
            tokio::time::sleep(wait).await;
        }
        log(&format!("a snapshot waits for the next one: {last}"));
        Err(last)
    }
}

const WAITS: [Duration; 4] = [Duration::from_millis(250), Duration::from_millis(500), Duration::from_secs(1), Duration::ZERO];

fn short(id: &str) -> String {
    id[..id.floor_char_boundary(ID)].to_owned()
}

/// The lines of edit tools, of files that are in the snapshot. What was left
/// out of it, or is ignored by git, may hold a secret.
fn exact(wrote: &[Line], now: &[(String, &Found, &Seen)], calls: &[String]) -> Vec<ExactEdit> {
    let mut bytes = 0;
    let mut out = Vec::new();
    for w in wrote {
        let call = short(&w.call);
        // The innermost, when one clone is inside of another.
        let of = now.iter().filter_map(|(id, f, s)| Some((id, f, s, below(&w.path, &f.checkout.dir)?))).min_by_key(|(.., p)| p.len());
        let Some((id, f, s, path)) = of else { continue };
        bytes += w.text.len();
        if !calls.contains(&call)
            || out.len() == EDITS
            || bytes > TEXT
            || s.left_out.iter().any(|l| l.path == path)
            || secrets::contents(w.text.as_bytes())
            || f.checkout.git(&["cat-file", "-e", &format!("{}:{path}", s.tree)], None, b"").is_err()
        {
            continue;
        }
        out.push(ExactEdit { call, repo: id.clone(), path, line: w.line, text: w.text.clone() });
    }
    out
}

fn below(path: &Path, dir: &Path) -> Option<String> {
    let real = path.parent()?.canonicalize().ok()?.join(path.file_name()?);
    let rest = real.strip_prefix(dir.canonicalize().ok()?).ok()?.to_str()?;
    (!rest.is_empty()).then(|| rest.to_owned())
}
