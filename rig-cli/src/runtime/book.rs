use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::core::error::RigError;
use crate::core::paths::Paths;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedRuntime {
    pub name: String,
    pub url: String,
    pub token: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeBook {
    pub current: Option<String>,
    pub runtimes: Vec<SavedRuntime>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct BookFile {
    #[serde(skip_serializing_if = "Option::is_none")]
    current: Option<String>,
    #[serde(default)]
    runtimes: BTreeMap<String, SavedEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
struct SavedEntry {
    #[serde(default)]
    url: String,
    #[serde(default)]
    token: String,
}

/// `defaultNameForUrl` in `runtimes.ts`: `new URL(url).hostname || "runtime"`.
///
/// Uses the same URL parser as the browser, so an IPv6 literal keeps its
/// brackets (`https://[::1]:7443` → `[::1]`) and an unparseable value falls
/// back to `runtime`.
pub fn default_name_for_url(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(parsed) => parsed
            .host_str()
            .filter(|host| !host.is_empty())
            .unwrap_or("runtime")
            .to_string(),
        Err(_) => "runtime".to_string(),
    }
}

pub fn load(paths: &Paths) -> RuntimeBook {
    let text = match std::fs::read_to_string(paths.runtimes_path()) {
        Ok(text) => text,
        Err(_) => return RuntimeBook::default(),
    };
    let file: BookFile = serde_json::from_str(&text).unwrap_or_default();
    let runtimes = file
        .runtimes
        .into_iter()
        .filter(|(_, entry)| !entry.url.is_empty() && !entry.token.is_empty())
        .map(|(name, entry)| SavedRuntime {
            name,
            url: entry.url,
            token: entry.token,
        })
        .collect();
    RuntimeBook {
        current: file.current,
        runtimes,
    }
}

pub fn save(paths: &Paths, book: &RuntimeBook) -> Result<(), RigError> {
    let path = paths.runtimes_path();
    let mut runtimes = BTreeMap::new();
    for entry in &book.runtimes {
        runtimes.insert(
            entry.name.clone(),
            SavedEntry {
                url: entry.url.clone(),
                token: entry.token.clone(),
            },
        );
    }
    let file = BookFile {
        current: book.current.clone(),
        runtimes,
    };
    let text = serde_json::to_string_pretty(&file).expect("serialize runtimes.json");
    crate::core::atomic::write(&path, format!("{text}\n"))
        .map_err(|e| RigError::new(format!("cannot write {}: {e}", path.display())))
}

/// The name `current` points at when no usable entry backs it.
///
/// An entry disappears when its token or URL is empty, which is how a login with
/// an empty token used to leave the book claiming a runtime it had dropped.
pub fn unusable_current(book: &RuntimeBook) -> Option<&str> {
    match (&book.current, current(book)) {
        (Some(name), None) => Some(name.as_str()),
        _ => None,
    }
}

pub fn current(book: &RuntimeBook) -> Option<SavedRuntime> {
    book.runtimes
        .iter()
        .find(|e| Some(&e.name) == book.current.as_ref())
        .cloned()
}

pub fn login(
    paths: &Paths,
    url: &str,
    token: &str,
    name: Option<&str>,
) -> Result<SavedRuntime, RigError> {
    let url = url.trim_end_matches('/').to_string();
    let name = name
        .map(str::to_string)
        .unwrap_or_else(|| default_name_for_url(&url));
    // `load` drops entries with an empty token, so saving one would report
    // "(current)" and then behave as if nothing was saved.
    if token.trim().is_empty() {
        return Err(RigError::new(
            "runtime login needs a non-empty token: pass --token or set RIG_RUNTIME_TOKEN",
        ));
    }
    let mut book = load(paths);
    let entry = SavedRuntime {
        name: name.clone(),
        url,
        token: token.to_string(),
    };
    book.runtimes.retain(|e| e.name != name);
    book.runtimes.push(entry.clone());
    book.current = Some(name);
    save(paths, &book)?;
    Ok(entry)
}

pub fn switch(paths: &Paths, name: &str) -> Result<SavedRuntime, RigError> {
    let mut book = load(paths);
    let entry = book.runtimes.iter().find(|e| e.name == name).cloned();
    let known = book
        .runtimes
        .iter()
        .map(|e| e.name.clone())
        .collect::<Vec<_>>()
        .join(", ");
    let known = if known.is_empty() {
        "(none)".to_string()
    } else {
        known
    };
    let entry =
        entry.ok_or_else(|| RigError::new(format!("unknown runtime '{name}' — saved: {known}")))?;
    book.current = Some(name.to_string());
    save(paths, &book)?;
    Ok(entry)
}

pub fn format_list(book: &RuntimeBook) -> String {
    if book.runtimes.is_empty() {
        return "(no runtimes)".to_string();
    }
    book.runtimes
        .iter()
        .map(|e| {
            let mark = if Some(&e.name) == book.current.as_ref() {
                "*"
            } else {
                " "
            };
            format!("{mark} {}  {}", e.name, e.url)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::paths::Paths;

    #[test]
    fn default_name_matches_url_hostname() {
        assert_eq!(default_name_for_url("https://one.example/"), "one.example");
        assert_eq!(
            default_name_for_url("https://user:pw@one.example:7443/path"),
            "one.example"
        );
        // IPv6 hostnames keep their brackets, like `URL.hostname`.
        assert_eq!(default_name_for_url("https://[::1]:7443"), "[::1]");
        // Unparseable and host-less values fall back.
        assert_eq!(default_name_for_url("one.example"), "runtime");
        assert_eq!(default_name_for_url(""), "runtime");
    }

    #[test]
    fn an_empty_token_is_refused_not_saved() {
        let dir = std::env::temp_dir().join(format!("rig-book-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::with_home(&dir, &dir, &dir);
        let err = login(&paths, "https://one.example", "", Some("prod")).expect_err("refused");
        assert!(err.message.contains("non-empty token"), "{}", err.message);
        assert!(login(&paths, "https://one.example", "  ", None).is_err());
        assert!(load(&paths).runtimes.is_empty(), "nothing was written");
        assert!(current(&load(&paths)).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_current_name_without_a_usable_entry_is_reported() {
        let book = RuntimeBook {
            current: Some("prod".to_string()),
            runtimes: Vec::new(),
        };
        assert_eq!(unusable_current(&book), Some("prod"));
        let healthy = RuntimeBook {
            current: Some("prod".to_string()),
            runtimes: vec![SavedRuntime {
                name: "prod".to_string(),
                url: "https://one.example".to_string(),
                token: "t".to_string(),
            }],
        };
        assert_eq!(unusable_current(&healthy), None);
        assert_eq!(unusable_current(&RuntimeBook::default()), None);
    }

    #[test]
    fn round_trips_and_marks_current() {
        let dir = std::env::temp_dir().join(format!("rig-book-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::with_home(&dir, &dir, &dir);
        let one = login(&paths, "https://one.example/", "t1", None).unwrap();
        assert_eq!(one.name, "one.example");
        let two = login(&paths, "https://two.example", "t2", Some("prod")).unwrap();
        assert_eq!(two.name, "prod");
        assert_eq!(current(&load(&paths)).unwrap().name, "prod");
        switch(&paths, "one.example").unwrap();
        assert_eq!(current(&load(&paths)).unwrap().name, "one.example");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
