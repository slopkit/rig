//! One look at a checkout, and what the server needs to know it.
//!
//! The same as Pile's own `pile-snapshot`, which is not published: keep the two
//! alike, above all in what they leave out.
//!
//! It changes nothing in the checkout: files are added to a copy of git's
//! index, and new objects go where git's own would.

use std::collections::{BTreeSet, HashMap};
use std::io::{Error, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

use crate::secrets;
use crate::wire::{LeftOut, Mark};

/// More of them the server refuses, and with them the whole snapshot.
const LEFT_OUT: usize = 1000;
/// Commits that were not pushed. With more, only the checkout is looked at.
const UNSENT: usize = 1000;
/// The mode of a commit of another repository, which has no contents here.
const SUBMODULE: &str = "160000";
/// Bytes read from git at once.
const AT_ONCE: u64 = 64 << 20;

/// Variables that name a repository, whatever the directory is. A host that
/// was started from a hook would look at the wrong one.
const PLACES: [&str; 9] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
    "GIT_CONFIG_PARAMETERS",
];

/// Contents that were looked at already: their size, and whether a secret is
/// in them. The same files are asked about after every tool call.
static SEEN: LazyLock<Mutex<HashMap<String, (u64, bool)>>> = LazyLock::new(Mutex::default);

/// A directory with a clone of a repository.
#[derive(Debug, Clone)]
pub struct Checkout {
    pub dir: PathBuf,
    /// Files with more bytes are left out.
    pub largest: u64,
    /// The remote that is Pile. What was fetched from it need not be sent.
    pub remote: String,
}

/// What a checkout looked like.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Seen {
    pub tree: String,
    pub head: Option<String>,
    pub left_out: Vec<LeftOut>,
}

/// A name nobody else uses at the moment.
fn unique() -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    format!("pile-{}-{now:x}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed))
}

/// Deleted when it is not needed any more.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl Checkout {
    pub fn git(&self, args: &[&str], index: Option<&Path>, input: &[u8]) -> std::io::Result<Vec<u8>> {
        let mut c = Command::new("git");
        for k in PLACES {
            c.env_remove(k);
        }
        // A filter or watcher of the repository is started by git, and a
        // token of the host is not for it.
        for (k, _) in std::env::vars_os().filter(|(k, _)| k.to_string_lossy().starts_with("PILE_")) {
            c.env_remove(k);
        }
        // Hooks are for what the agent does, not for looking at it.
        c.arg("-C")
            .arg(&self.dir)
            .args(["-c", "core.hooksPath=/dev/null"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(i) = index {
            c.env("GIT_INDEX_FILE", i);
        }
        let mut child = c.env("GIT_OPTIONAL_LOCKS", "0").spawn()?;
        let mut stdin = child.stdin.take().ok_or_else(|| Error::other("no input"))?;
        std::thread::scope(|s| {
            s.spawn(move || stdin.write_all(input));
            let out = child.wait_with_output()?;
            if out.status.success() { Ok(out.stdout) } else { Err(Error::other(String::from_utf8_lossy(&out.stderr).into_owned())) }
        })
    }

    fn line(&self, args: &[&str]) -> std::io::Result<String> {
        Ok(String::from_utf8_lossy(&self.git(args, None, b"")?).trim().to_owned())
    }

    /// What the checkout looks like now.
    ///
    /// `head` is not always `HEAD`: a commit that was not pushed and has a
    /// secret or a large file in it stays here, with those after it.
    pub fn look(&self) -> std::io::Result<Seen> {
        let head = self.line(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).ok().filter(|h| !h.is_empty());
        let own = self.dir.join(self.line(&["rev-parse", "--git-path", "index"])?);
        // Copied each time: another `HEAD` can track files that are ignored.
        let index = Scratch(own.with_extension(unique()));
        let index = &index.0;
        if own.exists() {
            // Git takes a file that is older than its index as unchanged. With
            // a younger copy it would miss what was written in that second.
            let written = std::fs::metadata(&own)?.modified()?;
            std::fs::copy(&own, index)?;
            std::fs::File::options().append(true).open(index)?.set_modified(written)?;
        } else if let Some(h) = &head {
            self.git(&["read-tree", h], Some(index), b"")?;
        }
        // Files with a problem of their own do not stop the others.
        let left_unread = self.git(&["-c", "core.safecrlf=false", "add", "-A", "--ignore-errors", "--", "."], Some(index), b"").is_err();
        let head = match head {
            Some(h) => self.sendable(h)?,
            None => None,
        };
        let changed = match &head {
            Some(h) => self.git(&["diff-index", "--cached", "--raw", "--no-renames", "--abbrev=40", "-z", h, "--"], Some(index), b"")?,
            None => self.git(&["ls-files", "-s", "-z"], Some(index), b"")?,
        };
        let text = String::from_utf8_lossy(&changed).into_owned();
        let mut words = text.split('\0').filter(|w| !w.is_empty());
        let mut files = Vec::new();
        while let Some(about) = words.next() {
            let (path, oid, old) = if head.is_some() {
                let f: Vec<&str> = about.trim_start_matches(':').split(' ').collect();
                let (Some(path), [old_mode, mode, old, oid, how]) = (words.next(), &f[..]) else { break };
                if *how == "D" || *mode == SUBMODULE {
                    continue;
                }
                (path, *oid, Some((*old_mode, *old)).filter(|(m, _)| *m != "000000"))
            } else {
                let Some((about, path)) = about.split_once('\t') else { continue };
                let mut f = about.split(' ');
                let (Some(mode), Some(oid)) = (f.next(), f.next()) else { continue };
                if mode == SUBMODULE {
                    continue;
                }
                (path, oid, None)
            };
            files.push((path, oid, old));
        }
        let kept = self.keep_back(&files.iter().map(|(path, oid, _)| (*path, *oid)).collect::<Vec<_>>())?;
        let (mut left_out, mut undo, mut before) = (Vec::new(), Vec::new(), String::new());
        for ((path, _, old), why) in files.iter().zip(kept) {
            let Some(why) = why else { continue };
            left_out.push(LeftOut { path: (*path).into(), why: why.into() });
            // As it is in the commit, which people read anyway.
            match old {
                Some((mode, oid)) => before.extend([mode, " ", oid, "\t", path, "\0"]),
                None => undo.push(*path),
            }
        }
        if left_unread {
            let raw = self.git(&["ls-files", "-o", "-m", "-z", "--exclude-standard"], Some(index), b"")?;
            for p in String::from_utf8_lossy(&raw).split('\0').filter(|p| !p.is_empty()) {
                left_out.push(LeftOut { path: p.trim_end_matches('/').into(), why: "unreadable".into() });
            }
        }
        left_out.truncate(LEFT_OUT);
        if !undo.is_empty() {
            self.git(&["update-index", "--force-remove", "-z", "--stdin"], Some(index), (undo.join("\0") + "\0").as_bytes())?;
        }
        if !before.is_empty() {
            self.git(&["update-index", "-z", "--index-info"], Some(index), before.as_bytes())?;
        }
        let tree = String::from_utf8_lossy(&self.git(&["write-tree"], Some(index), b"")?).trim().to_owned();
        Ok(Seen { tree, head, left_out })
    }

    /// The commit itself, or the last one before it that may leave the
    /// machine. What a remote has is there already.
    fn sendable(&self, head: String) -> std::io::Result<Option<String>> {
        let not = format!("--remotes={}", self.remote);
        let count = self.line(&["rev-list", "--count", &format!("--max-count={}", UNSENT + 1), &head, "--not", &not])?;
        match count.parse::<usize>() {
            Ok(0) => return Ok(Some(head)),
            Ok(n) if n <= UNSENT => {}
            _ => return Ok(None),
        }
        // Oldest first, so that contents stand below the first commit that
        // has them, and no commit before it does.
        let order = ["rev-list", "--objects", "--in-commit-order", "--topo-order", "--reverse", "--format=. %P", &head, "--not", &not];
        let listed = String::from_utf8_lossy(&self.git(&order, None, b"")?).into_owned();
        // Each commit with its first parent, and the files that came with it.
        // The dot is there because git leaves out a line with nothing in it.
        let (mut commits, mut files) = (Vec::<(&str, Option<&str>)>::new(), Vec::new());
        let mut lines = listed.lines();
        while let Some(l) = lines.next() {
            if let Some(c) = l.strip_prefix("commit ") {
                commits.push((c, lines.next().and_then(|p| p.split(' ').nth(1)).filter(|p| !p.is_empty())));
            } else if let Some((oid, path)) = l.split_once(' ').filter(|(oid, path)| oid.len() >= 40 && !path.is_empty()) {
                files.push((commits.len().saturating_sub(1), path, oid));
            }
        }
        let kept = self.keep_back(&files.iter().map(|(_, path, oid)| (*path, *oid)).collect::<Vec<_>>())?;
        let Some(first) = files.iter().zip(kept).find_map(|((at, ..), why)| why.map(|_| *at)) else { return Ok(Some(head)) };
        let place: HashMap<&str, usize> = commits.iter().enumerate().map(|(i, (c, _))| (*c, i)).collect();
        let mut at = Some(head.as_str());
        while let Some(i) = at.and_then(|c| place.get(c)).filter(|i| **i >= first) {
            at = commits[*i].1;
        }
        Ok(at.map(Into::into))
    }

    /// Why each file stays here, if it does. Asked of what git has stored,
    /// because that is what would be sent.
    fn keep_back(&self, files: &[(&str, &str)]) -> std::io::Result<Vec<Option<&'static str>>> {
        let seen = || SEEN.lock().unwrap_or_else(PoisonError::into_inner);
        let new: BTreeSet<&str> = {
            let mut seen = seen();
            if seen.len() > 500_000 {
                seen.clear();
            }
            files.iter().map(|(_, oid)| *oid).filter(|oid| !seen.contains_key(*oid)).collect()
        };
        let mut read = Vec::new();
        if !new.is_empty() {
            let ask: String = new.iter().flat_map(|o| [o, "\n"]).collect();
            let sizes = self.git(&["cat-file", "--batch-check=%(objectname) %(objecttype) %(objectsize)"], None, ask.as_bytes())?;
            for l in String::from_utf8_lossy(&sizes).lines() {
                if let [oid, "blob", size] = l.split(' ').collect::<Vec<_>>()[..]
                    && let Ok(size) = size.parse::<u64>()
                {
                    read.push((oid.to_owned(), size));
                }
            }
        }
        // By their size alone, and not remembered: the limit can change.
        let large: HashMap<String, u64> = read.extract_if(.., |(_, size)| *size > self.largest).collect();
        let mut rest = &read[..];
        while !rest.is_empty() {
            let (mut n, mut sum) = (0, 0);
            while n < rest.len() && (n == 0 || sum + rest[n].1 <= AT_ONCE) {
                sum += rest[n].1;
                n += 1;
            }
            let (now, later) = rest.split_at(n);
            rest = later;
            let ask: String = now.iter().flat_map(|(o, _)| [o, "\n"]).collect();
            let all = self.git(&["cat-file", "--batch=%(objectname)"], None, ask.as_bytes())?;
            let mut at = 0;
            for (oid, size) in now {
                // A line with the name, the contents, and the end of a line.
                let from = at + oid.len() + 1;
                let to = from + usize::try_from(*size).map_err(Error::other)?;
                let data = all.get(from..to).ok_or_else(|| Error::other("git said less than it should"))?;
                seen().insert(oid.clone(), (*size, secrets::contents(data)));
                at = to + 1;
            }
        }
        let seen = seen();
        Ok(files
            .iter()
            .map(|(path, oid)| match (seen.get(*oid), large.contains_key(*oid)) {
                // A directory, which may be called what it likes.
                (None, false) => None,
                _ if secrets::name(path) => Some("secret"),
                (_, true) => Some("large"),
                (Some((size, _)), _) if *size > self.largest => Some("large"),
                (Some((_, true)), _) => Some("secret"),
                _ => None,
            })
            .collect())
    }

    /// The objects the server lacks, or `None` when it has them all. `known`
    /// is what it said it has.
    pub fn pack(&self, now: &Seen, known: Option<&Seen>) -> std::io::Result<Option<Vec<u8>>> {
        if known.is_some_and(|k| k.tree == now.tree && k.head == now.head) {
            return Ok(None);
        }
        let mut have: BTreeSet<String> = known.iter().flat_map(|k| [Some(k.tree.clone()), k.head.clone()]).flatten().collect();
        // What was fetched from the server, or pushed there.
        have.extend(
            self.line(&["for-each-ref", "--format=%(objectname)", &format!("refs/remotes/{}/", self.remote)])?.lines().map(Into::into),
        );
        self.objects(now, &have).map(Some)
    }

    /// Everything, for a server that lacks what it should have.
    pub fn whole_pack(&self, now: &Seen) -> std::io::Result<Vec<u8>> {
        self.objects(now, &BTreeSet::new())
    }

    fn objects(&self, now: &Seen, have: &BTreeSet<String>) -> std::io::Result<Vec<u8>> {
        let mut ask: String = [Some(&now.tree), now.head.as_ref()].into_iter().flatten().flat_map(|o| [o, "\n"]).collect();
        if !have.is_empty() {
            let asked: String = have.iter().flat_map(|h| [h, "\n"]).collect();
            let there = self.git(&["cat-file", "--batch-check=%(objectname) %(objecttype)"], None, asked.as_bytes())?;
            for l in String::from_utf8_lossy(&there).lines().filter(|l| !l.ends_with(" missing")) {
                ask.extend(["^", l.split(' ').next().unwrap_or_default(), "\n"]);
            }
        }
        let args = ["pack-objects", "--revs", "--thin", "--stdout", "--delta-base-offset", "-q"];
        self.git(&args, None, ask.as_bytes())
    }
}

/// The body of `PUT …/snapshots/{n}` and its content type.
pub fn body(mark: &Mark, packs: &[(String, Vec<u8>)]) -> serde_json::Result<(String, Vec<u8>)> {
    let edge = unique();
    let mut out =
        format!("--{edge}\r\nContent-Disposition: form-data; name=\"mark\"\r\nContent-Type: application/json\r\n\r\n").into_bytes();
    out.extend(serde_json::to_vec(mark)?);
    for (repo, pack) in packs {
        out.extend(format!("\r\n--{edge}\r\nContent-Disposition: form-data; name=\"{repo}\"; filename=\"pack\"\r\nContent-Type: application/x-git-pack\r\n\r\n").bytes());
        out.extend(pack);
    }
    out.extend(format!("\r\n--{edge}--\r\n").bytes());
    Ok((format!("multipart/form-data; boundary={edge}"), out))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Place {
        tmp: tempfile::TempDir,
        host: Checkout,
    }

    impl Place {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let host = Checkout { dir: tmp.path().to_owned(), largest: 1000, remote: "origin".into() };
            let p = Self { tmp, host };
            p.git(&["init", "-q", "-b", "main"]);
            p.write("a.txt", "a\n");
            p.commit();
            p.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
            p
        }

        fn git(&self, args: &[&str]) -> String {
            let mut all = vec!["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"];
            all.extend(args);
            self.host.line(&all).unwrap()
        }

        fn write(&self, path: &str, text: &str) {
            let p = self.tmp.path().join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }

        fn commit(&self) -> String {
            self.git(&["add", "-A"]);
            self.git(&["commit", "-q", "-m", "x"]);
            self.git(&["rev-parse", "HEAD"])
        }

        fn files(&self, r: &Seen) -> String {
            self.git(&["ls-tree", "-r", "--name-only", &r.tree]).replace('\n', " ")
        }
    }

    fn key() -> String {
        ["AKIA", "ABCDEFGHIJKLMNOP\n"].concat()
    }

    #[test]
    fn what_stays_here() {
        let p = Place::new();
        p.write(".env", "A=1\n");
        p.write("k.txt", &key());
        p.write("big", &"x\n".repeat(600));
        // Only a directory.
        p.write("tls.key/readme", "hello\n");
        let r = p.host.look().unwrap();
        assert_eq!(p.files(&r), "a.txt tls.key/readme");
        let out: Vec<_> = r.left_out.iter().map(|l| (l.path.as_str(), l.why.as_str())).collect();
        assert_eq!(out, [(".env", "secret"), ("big", "large"), ("k.txt", "secret")]);
        // The limit is not remembered with the contents.
        let more = Checkout { largest: 5000, ..p.host.clone() };
        assert_eq!(more.look().unwrap().left_out.len(), 2);
        assert_eq!(p.host.look().unwrap(), r);
        assert_eq!(p.git(&["status", "--porcelain"]).lines().count(), 4, "the checkout's own index is as it was");
    }

    #[test]
    fn a_secret_in_a_commit_that_was_not_pushed_stays_here() {
        let p = Place::new();
        p.write("b.txt", "b\n");
        let good = p.commit();
        assert_eq!(p.host.look().unwrap().head.as_ref(), Some(&good));
        p.write("k.txt", &key());
        p.commit();
        // The same contents again on another branch, where git lists them only once.
        p.git(&["checkout", "-q", "-b", "side", &good]);
        p.write("other.txt", &key());
        p.commit();
        p.git(&["checkout", "-q", "main"]);
        p.git(&["merge", "-q", "-m", "m", "side"]);
        p.write("c.txt", "c\n");
        p.commit();
        let r = p.host.look().unwrap();
        assert_eq!((r.head.as_ref(), p.files(&r).as_str()), (Some(&good), "a.txt b.txt c.txt"));
        assert_eq!(r.left_out.iter().map(|l| l.path.as_str()).collect::<Vec<_>>(), ["k.txt", "other.txt"]);
        // Nothing of it is in what is sent, not even in the whole.
        for pack in [p.host.pack(&r, None).unwrap().unwrap(), p.host.whole_pack(&r).unwrap()] {
            let other = tempfile::tempdir().unwrap();
            let there = Checkout { dir: other.path().to_owned(), ..p.host.clone() };
            there.git(&["init", "-q", "--bare"], None, b"").unwrap();
            // The thin one builds on what was pushed.
            let base = p.host.git(&["pack-objects", "--revs", "--stdout", "-q"], None, b"refs/remotes/origin/main\n").unwrap();
            there.git(&["unpack-objects", "-q"], None, &base).unwrap();
            there.git(&["unpack-objects", "-q"], None, &pack).unwrap();
            assert!(there.line(&["cat-file", "-t", &r.tree]).is_ok());
            let secret = p.git(&["rev-parse", "main:k.txt"]);
            assert!(there.line(&["cat-file", "-t", &secret]).is_err());
        }
        // Taken out of the commits again, they can go.
        p.git(&["reset", "-q", "--hard", &good]);
        p.write("c.txt", "c\n");
        let fixed = p.commit();
        assert_eq!(p.host.look().unwrap().head, Some(fixed));
    }

    #[test]
    fn before_the_first_commit() {
        let p = Place::new();
        p.git(&["checkout", "-q", "--orphan", "new"]);
        p.write("k.txt", &key());
        let r = p.host.look().unwrap();
        assert_eq!((r.head.as_ref(), p.files(&r).as_str()), (None, "a.txt"));
        let first = p.commit();
        let r = p.host.look().unwrap();
        assert_eq!((r.head, r.left_out.len()), (None, 1), "{first}");
    }

    #[test]
    fn nothing_is_sent_twice() {
        let p = Place::new();
        let r = p.host.look().unwrap();
        assert!(p.host.pack(&r, Some(&r)).unwrap().is_none());
        assert!(p.host.whole_pack(&r).unwrap().len() > p.host.pack(&r, None).unwrap().unwrap().len());
    }
}
