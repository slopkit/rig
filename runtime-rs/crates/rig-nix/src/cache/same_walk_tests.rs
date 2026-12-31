//! A walk beside a second nix gives what the same walk gives alone: the same
//! paths and hashes and the same copied store, or the same error. Checked with
//! the real nix over closures made from fixed seeds: of every three, one is
//! sound, one has a broken narinfo, and one a cycle.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{BufRead as _, BufReader, Write as _};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use super::tests::{script, TempDir};
use super::*;

const CLOSURES: u64 = 15;

/// The archive of a file that holds `x`, and its hash: what every path is.
const NAR: &str = "\r\0\0\0\0\0\0\0nix-archive-1\0\0\0\u{1}\0\0\0\0\0\0\0(\0\0\0\0\0\0\0\
    \u{4}\0\0\0\0\0\0\0type\0\0\0\0\u{7}\0\0\0\0\0\0\0regular\0\
    \u{8}\0\0\0\0\0\0\0contents\u{1}\0\0\0\0\0\0\0x\0\0\0\0\0\0\0\
    \u{1}\0\0\0\0\0\0\0)\0\0\0\0\0\0\0";
const NAR_HASH: &str = "0rsv7kag23nvdpy4500mv2m0b4sm4c8fkgqrfsrmv1kgk77bi81c";

/// Longer than any walk here: the second nix does not start.
const NEVER: Duration = Duration::from_secs(3600);

/// splitmix64: the same numbers on every machine.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % limit
    }
}

/// What the cache answers for the hash of a path; none of them is 404.
type Narinfos = HashMap<String, String>;

/// The roots and the narinfos of closure `seed`, and how many paths it has.
fn closure(seed: u64) -> (Vec<String>, Narinfos, usize) {
    let mut random = Random(seed);
    let paths = 2 + random.below(30);
    // No digit of a hash may be e, o, t or u.
    let hash = |path: u64| format!("{seed:04}{path:028}");
    let name = |path: u64| format!("{}-p{path}", hash(path));
    // The first one, a root, in every other such closure.
    let broken = (seed % 3 == 1).then(|| random.below(paths) * (seed % 2));
    let turn = (seed % 3 == 2).then(|| 1 + random.below(paths - 1));
    let narinfos = (0..paths).filter_map(|path| {
        // To itself or a later path, and to the next, so all are reached.
        let mut references: Vec<String> = (0..random.below(4))
            .map(|_| name(path + random.below(paths - path)))
            .collect();
        references.extend((path + 1 < paths).then(|| name(path + 1)));
        references.extend((turn == Some(path)).then(|| name(0)));
        let text = format!(
            "StorePath: /nix/store/{}\nURL: nar/{path}.nar\nCompression: none\n\
             NarHash: sha256:{NAR_HASH}\nNarSize: {}\nReferences: {}\n",
            name(path),
            NAR.len(),
            references.join(" ")
        );
        let text = match (broken == Some(path)).then_some(seed / 3) {
            None => text,
            Some(0) => return None,
            Some(1) => text.replace("NarHash: sha256:", "NarHash: "),
            Some(2) => text[..text.len() / 3].to_string(),
            Some(3) => String::new(),
            Some(_) => text.replace(&name(path), &format!("{}x", name(path))),
        };
        Some((hash(path), text))
    });
    let narinfos = narinfos.collect();
    let roots = vec![
        format!("/nix/store/{}", name(0)),
        format!("/nix/store/{}", name(random.below(paths))),
    ];
    (roots, narinfos, paths as usize)
}

/// A binary cache that takes a moment for each answer, and the requests it got.
fn serve(narinfos: Narinfos) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let narinfos = Arc::new(narinfos);
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&requests);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let (narinfos, seen) = (Arc::clone(&narinfos), Arc::clone(&seen));
            std::thread::spawn(move || {
                let mut stream = stream.unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                // One request after the other on a connection, as nix sends them.
                while let Some(Ok(request)) = lines.next() {
                    while lines
                        .next()
                        .is_some_and(|line| line.is_ok_and(|l| !l.is_empty()))
                    {}
                    let path = request.split(' ').nth(1).unwrap_or_default().to_string();
                    let file = path.rsplit('/').next().unwrap_or_default();
                    let body = match file.strip_suffix(".narinfo") {
                        Some(hash) => narinfos.get(hash).cloned(),
                        None if file == "nix-cache-info" => Some("StoreDir: /nix/store\n".into()),
                        None => Some(NAR.to_string()),
                    };
                    std::thread::sleep(Duration::from_millis(3));
                    let (status, body) = match body {
                        Some(body) => ("200 OK", body),
                        None => ("404 Not Found", String::new()),
                    };
                    seen.lock().unwrap().push(path);
                    let answer = format!(
                        "HTTP/1.1 {status}\r\ncontent-length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    if stream.write_all(answer.as_bytes()).is_err() {
                        return;
                    }
                }
            });
        }
    });
    (url, requests)
}

/// What a pull learns and does: the hashes of the closure or nix's error, then
/// whether the copy into an empty store went well and what that store holds.
type Pulled = (
    Result<BTreeMap<String, String>, String>,
    bool,
    BTreeSet<String>,
);

/// Each `arm` has URLs and a store of its own, so none finds the narinfos of
/// another in nix's cache.
fn pull(nix: &Path, url: &str, roots: &[String], arm: &str, warm_after: Duration) -> Pulled {
    let cache = format!("{url}/{arm}/walk");
    let hashes = closure_nar_hashes_with(nix, &cache, roots, warm_after)
        .map(|hashes| hashes.into_iter().collect())
        .map_err(|error| error.message.replace(&cache, "CACHE"));
    let store = TempDir::new(&format!("same-walk-{arm}"));
    let cache = format!("{url}/{arm}/copy");
    let copied = copy_from_cache_with(nix, &cache, store.path(), roots, warm_after).is_ok();
    let held = std::fs::read_dir(store.path().join("nix/store"))
        .into_iter()
        .flatten()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| copied && !name.starts_with('.'))
        .collect();
    (hashes, copied, held)
}

#[test]
fn a_walk_beside_a_second_nix_equals_a_walk_alone() {
    let Ok(nix) = resolve_nix() else {
        eprintln!("skipped: no nix on this machine");
        return;
    };
    let tmp = TempDir::new("same-walk");
    // Nothing of this machine: no settings, and a narinfo cache of its own.
    let nix = script(
        tmp.path(),
        &format!(
            "exec env -i HOME='{0}' XDG_CACHE_HOME='{0}/cache' '{1}' \"$@\"\n",
            tmp.path().display(),
            nix.display()
        ),
    );
    for seed in 0..CLOSURES {
        let (roots, narinfos, paths) = closure(seed);
        let (url, requests) = serve(narinfos);
        let alone = pull(&nix, &url, &roots, "alone", NEVER);
        let beside = pull(&nix, &url, &roots, "beside", Duration::ZERO);
        assert_eq!(beside, alone, "closure {seed}");
        // What was compared: all of a sound closure, or an error.
        let (hashes, copied, held) = &alone;
        let found = hashes.as_ref().map(BTreeMap::len).ok();
        let sound = (seed % 3 == 0).then_some(paths);
        assert_eq!(found, sound, "closure {seed}: {alone:?}");
        assert_eq!(
            copied.then_some(held.len()),
            sound,
            "closure {seed}: {alone:?}"
        );
        // The walk before the copy asks for nothing but narinfos.
        for request in requests.lock().unwrap().iter() {
            assert!(!request.contains("/walk/nar/"), "closure {seed}: {request}");
        }
    }
}
