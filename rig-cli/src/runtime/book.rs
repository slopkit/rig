//! The runner book: `~/.config/rig/runners.toml`.
//!
//! ```toml
//! default = "prod"
//!
//! [runners.prod]
//! url = "https://rig.acme.dev"
//! did = "did:key:z6Mk…"
//! token = "…"
//! ```
//!
//! A runner's DID is pinned the first time it is added, like `known_hosts`;
//! adding the same name again with a different key fails. The file holds
//! tokens, so it is written with mode 0600. `local` is the auto-started local
//! runtime and is never saved here unless the user saves one under that name.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::core::error::RigError;
use crate::core::paths::Paths;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedRunner {
    pub name: String,
    pub url: String,
    pub token: String,
    /// The runner's `did:key`, pinned at `rig runner add`. `None` for a runner
    /// that predates identities.
    pub did: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunnerBook {
    pub default: Option<String>,
    pub runners: Vec<SavedRunner>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct BookFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default: Option<String>,
    #[serde(default)]
    runners: BTreeMap<String, Entry>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Entry {
    url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    did: Option<String>,
    #[serde(default)]
    token: String,
}

impl RunnerBook {
    pub fn get(&self, name: &str) -> Option<&SavedRunner> {
        self.runners.iter().find(|r| r.name == name)
    }

    pub fn by_did(&self, did: &str) -> Option<&SavedRunner> {
        self.runners.iter().find(|r| r.did.as_deref() == Some(did))
    }

    pub fn names(&self) -> Vec<String> {
        self.runners.iter().map(|r| r.name.clone()).collect()
    }
}

/// The name `rig runner add` picks when none is given: the URL's host.
pub fn default_name_for_url(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(parsed) => parsed
            .host_str()
            .filter(|host| !host.is_empty())
            .unwrap_or("runner")
            .to_string(),
        Err(_) => "runner".to_string(),
    }
}

pub fn load(paths: &Paths) -> RunnerBook {
    let Ok(text) = std::fs::read_to_string(paths.runners_path()) else {
        return RunnerBook::default();
    };
    let file: BookFile = match toml::from_str(&text) {
        Ok(file) => file,
        Err(err) => {
            eprintln!(
                "rig: {} is invalid ({err}); ignoring it",
                paths.runners_path().display()
            );
            return RunnerBook::default();
        }
    };
    RunnerBook {
        default: file.default,
        runners: file
            .runners
            .into_iter()
            // An SSH runner authenticates in the tunnel and needs no token.
            .filter(|(_, entry)| {
                !entry.url.is_empty()
                    && (!entry.token.is_empty() || crate::runtime::ssh::is_ssh_url(&entry.url))
            })
            .map(|(name, entry)| SavedRunner {
                name,
                url: entry.url,
                token: entry.token,
                did: entry.did,
            })
            .collect(),
    }
}

pub fn save(paths: &Paths, book: &RunnerBook) -> Result<(), RigError> {
    let file = BookFile {
        default: book.default.clone(),
        runners: book
            .runners
            .iter()
            .map(|r| {
                (
                    r.name.clone(),
                    Entry {
                        url: r.url.clone(),
                        did: r.did.clone(),
                        token: r.token.clone(),
                    },
                )
            })
            .collect(),
    };
    let text = toml::to_string_pretty(&file).expect("serialize runners.toml");
    let path = paths.runners_path();
    write_private(&path, text.as_bytes())
        .map_err(|e| RigError::new(format!("cannot write {}: {e}", path.display())))
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let partial = path.with_extension(format!("partial-{}", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let result = options.open(&partial).and_then(|mut file| {
        file.write_all(bytes)?;
        file.sync_all()
    });
    if let Err(e) = result {
        let _ = std::fs::remove_file(&partial);
        return Err(e);
    }
    std::fs::rename(&partial, path)
}

/// The runner commands use when nothing names one.
pub fn default_runner(book: &RunnerBook) -> Option<SavedRunner> {
    book.default
        .as_deref()
        .and_then(|name| book.get(name))
        .cloned()
}

/// The default name when it points at nothing usable.
pub fn unusable_default(book: &RunnerBook) -> Option<&str> {
    match (&book.default, default_runner(book)) {
        (Some(name), None) => Some(name.as_str()),
        _ => None,
    }
}

/// Save a runner. A pinned DID that changed is refused: the key behind that
/// name is not the one first trusted. The first runner saved becomes the
/// default, and `make_default` makes this one the default.
pub fn add(
    paths: &Paths,
    runner: SavedRunner,
    make_default: bool,
) -> Result<SavedRunner, RigError> {
    if runner.token.trim().is_empty() && !crate::runtime::ssh::is_ssh_url(&runner.url) {
        return Err(RigError::new("a runner needs a non-empty token"));
    }
    let mut book = load(paths);
    if let (Some(pinned), Some(seen)) = (
        book.get(&runner.name).and_then(|r| r.did.clone()),
        runner.did.as_deref(),
    ) {
        if pinned != seen {
            return Err(RigError::with_hint(
                format!(
                    "runner '{}' now presents {seen}, not the {pinned} it was added with",
                    runner.name
                ),
                format!(
                    "if the runner was reinstalled on purpose, `rig runner rm {}` and add it again",
                    runner.name
                ),
            ));
        }
    }
    book.runners.retain(|r| r.name != runner.name);
    book.runners.push(runner.clone());
    if make_default || book.default.is_none() || unusable_default(&book).is_some() {
        book.default = Some(runner.name.clone());
    }
    save(paths, &book)?;
    Ok(runner)
}

pub fn remove(paths: &Paths, name: &str) -> Result<SavedRunner, RigError> {
    let mut book = load(paths);
    let Some(found) = book.get(name).cloned() else {
        return Err(unknown(&book, name));
    };
    book.runners.retain(|r| r.name != name);
    if book.default.as_deref() == Some(name) {
        book.default = None;
    }
    save(paths, &book)?;
    Ok(found)
}

pub fn set_default(paths: &Paths, name: &str) -> Result<SavedRunner, RigError> {
    let mut book = load(paths);
    let Some(found) = book.get(name).cloned() else {
        return Err(unknown(&book, name));
    };
    book.default = Some(name.to_string());
    save(paths, &book)?;
    Ok(found)
}

fn unknown(book: &RunnerBook, name: &str) -> RigError {
    let names = book.names();
    RigError::new(if names.is_empty() {
        format!("no runner named '{name}'; none are saved")
    } else {
        format!("no runner named '{name}'; saved: {}", names.join(", "))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runner(name: &str, did: Option<&str>) -> SavedRunner {
        SavedRunner {
            name: name.into(),
            url: format!("https://{name}.example"),
            token: "t".into(),
            did: did.map(str::to_string),
        }
    }

    fn paths() -> (tempfile::TempDir, Paths) {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::with_home(dir.path(), dir.path(), dir.path());
        (dir, paths)
    }

    #[test]
    fn the_first_runner_becomes_the_default_and_the_file_is_private() {
        let (_dir, paths) = paths();
        add(&paths, runner("one", Some("did:key:z1")), false).unwrap();
        add(&paths, runner("two", None), false).unwrap();
        let book = load(&paths);
        assert_eq!(default_runner(&book).unwrap().name, "one");
        assert_eq!(book.by_did("did:key:z1").unwrap().name, "one");
        set_default(&paths, "two").unwrap();
        assert_eq!(default_runner(&load(&paths)).unwrap().name, "two");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(paths.runners_path())
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        remove(&paths, "two").unwrap();
        assert!(load(&paths).default.is_none());
        assert!(remove(&paths, "two").is_err());
    }

    #[test]
    fn a_pinned_did_that_changes_is_refused() {
        let (_dir, paths) = paths();
        add(&paths, runner("prod", Some("did:key:zA")), false).unwrap();
        add(&paths, runner("prod", Some("did:key:zA")), false).unwrap();
        let err = add(&paths, runner("prod", Some("did:key:zB")), false).unwrap_err();
        assert!(err.message.contains("did:key:zB"), "{}", err.message);
        assert_eq!(
            load(&paths).get("prod").unwrap().did.as_deref(),
            Some("did:key:zA")
        );
    }

    #[test]
    fn an_empty_token_is_refused() {
        let (_dir, paths) = paths();
        let mut empty = runner("x", None);
        empty.token = " ".into();
        assert!(add(&paths, empty, false).is_err());
        assert!(load(&paths).runners.is_empty());
    }

    #[test]
    fn default_name_is_the_host() {
        assert_eq!(
            default_name_for_url("https://rig.acme.dev/"),
            "rig.acme.dev"
        );
        assert_eq!(default_name_for_url("nope"), "runner");
    }
}
