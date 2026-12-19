//! Seeding the "Rig" provider into T3 Code's `settings.json`.
//!
//! T3 keeps server settings in `<T3CODE_HOME or ~/.t3>/userdata/settings.json`
//! and reloads the file live. A provider instance is
//! `providerInstances.<id> = { driver, displayName?, enabled?, config? }`
//! (`packages/contracts/src/providerInstance.ts`); the `acpRegistry` driver's
//! `config` is `{ source: "registry" | "local", commandPath, commandArgs, … }`
//! (`packages/provider-acp-registry/src/settings.ts`).
//!
//! Rig writes only `providerInstances.rig`, and only on a T3 whose version it was
//! tested with. Anything it does not recognise (another driver under `rig`, a
//! config field of the wrong type, a file that is not a JSON object) is left
//! alone, and the caller prints the wizard rows instead.

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

/// The provider instance id rig owns.
pub const INSTANCE_ID: &str = "rig";
/// T3's ACP driver kind.
pub const DRIVER: &str = "acpRegistry";
/// The name T3 shows in the provider list and model picker.
pub const DISPLAY_NAME: &str = "Rig";

/// T3 versions whose `acpRegistry` config shape rig was tested with:
/// `[MIN, MAX)`. 0.1.10 is the first release that keeps an ACP provider listed
/// after custom models are named; 0.2 is a minor bump rig has not seen.
pub const TESTED_MIN: (u64, u64, u64) = (0, 1, 10);
pub const TESTED_MAX: (u64, u64, u64) = (0, 2, 0);

/// `${T3CODE_HOME:-$HOME/.t3}`.
pub fn t3_home() -> PathBuf {
    if let Some(home) = crate::core::env::env_first(&["T3CODE_HOME"]) {
        return PathBuf::from(home);
    }
    let home = crate::core::env::env_first(&["HOME"]).unwrap_or_else(|| "/".into());
    PathBuf::from(home).join(".t3")
}

/// `<t3 home>/userdata/settings.json`.
pub fn settings_path(t3_home: &Path) -> PathBuf {
    t3_home.join("userdata").join("settings.json")
}

/// The `major.minor.patch` of `t3 --version` output (`t3 v0.1.14`,
/// `t3 v0.1.17-nightly.20261219.6451`). T3's own release format
/// (`packages/shared/src/cliRelease.ts`): a release, or a release followed by
/// `-nightly.<yyyymmdd>.<n>` / `-preview.<yyyymmdd>.<n>`, which counts as that
/// release's line. Any other suffix is not a version rig knows.
pub fn parse_t3_version(output: &str) -> Option<(u64, u64, u64)> {
    output.split_whitespace().find_map(|word| {
        let word = word.strip_prefix('v').unwrap_or(word);
        let (core, suffix) = match word.split_once('-') {
            Some((core, suffix)) => (core, Some(suffix)),
            None => (word, None),
        };
        if let Some(suffix) = suffix {
            let mut parts = suffix.split('.');
            let channel = parts.next()?;
            let date = parts.next()?;
            let build = parts.next()?;
            let known = matches!(channel, "nightly" | "preview")
                && date.len() == 8
                && date.bytes().all(|b| b.is_ascii_digit())
                && !build.is_empty()
                && build.bytes().all(|b| b.is_ascii_digit())
                && parts.next().is_none();
            if !known {
                return None;
            }
        }
        let mut parts = core.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some((major, minor, patch))
    })
}

pub fn version_tested(version: (u64, u64, u64)) -> bool {
    version >= TESTED_MIN && version < TESTED_MAX
}

pub fn format_version(version: (u64, u64, u64)) -> String {
    format!("{}.{}.{}", version.0, version.1, version.2)
}

/// `<t3 home>/service.env`: `KEY=VALUE` lines T3's background service adds to
/// the server's environment, which the providers it starts (`rig acp`) inherit.
pub fn service_env_path(t3_home: &Path) -> PathBuf {
    t3_home.join("service.env")
}

/// Set `entries` in `service.env` text, keeping every other line (comments,
/// T3's own `T3CODE_LAN`) as written, like T3's `upsertServiceEnv`. A key is
/// matched with an optional `export ` prefix. `None` when nothing changes.
pub fn upsert_service_env(contents: &str, entries: &[(&str, &str)]) -> Option<String> {
    let key_of = |line: &str| -> Option<String> {
        let trimmed = line.trim_start();
        let trimmed = trimmed.strip_prefix("export ").unwrap_or(trimmed);
        let (key, _) = trimmed.split_once('=')?;
        let key = key.trim_end();
        (!key.is_empty() && !key.starts_with('#')).then(|| key.to_string())
    };
    let mut written: Vec<&str> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    for line in contents.lines() {
        match key_of(line).and_then(|key| entries.iter().find(|(k, _)| *k == key)) {
            Some((key, value)) => {
                if !written.contains(key) {
                    written.push(key);
                    lines.push(format!("{key}={value}"));
                }
            }
            None => lines.push(line.to_string()),
        }
    }
    while lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    for (key, value) in entries {
        if !written.contains(key) {
            lines.push(format!("{key}={value}"));
        }
    }
    let next = if lines.is_empty() {
        String::new()
    } else {
        format!("{}\n", lines.join("\n"))
    };
    (next != contents).then_some(next)
}

/// Whether `service.env` text already holds every entry.
pub fn service_env_has(contents: &str, entries: &[(&str, &str)]) -> bool {
    upsert_service_env(contents, entries).is_none()
}

/// What an upsert did, or why it would not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seed {
    /// The file or the instance did not exist; it does now.
    Created,
    /// The instance existed and rig changed its command.
    Updated,
    /// The instance already runs this command.
    Unchanged,
    /// Rig left the file alone; the reason says why.
    Refused(String),
}

/// The instance rig writes for a fresh file or a missing entry.
pub fn rig_instance(command: &str) -> Value {
    json!({
        "driver": DRIVER,
        "displayName": DISPLAY_NAME,
        "config": {
            "source": "local",
            "commandPath": command,
            "commandArgs": ["acp"],
        },
    })
}

/// Upsert `providerInstances.rig` into the text of a settings file. `None` is
/// a missing file. Returns the outcome and, when something changed, the new
/// text. Pure, so the rules are tested without a T3.
pub fn upsert(existing: Option<&str>, command: &str) -> (Seed, Option<String>) {
    let mut root = match existing {
        None => Value::Object(Map::new()),
        Some(text) if text.trim().is_empty() => Value::Object(Map::new()),
        Some(text) => match serde_json::from_str::<Value>(text) {
            Ok(value) => value,
            Err(err) => {
                return (
                    Seed::Refused(format!("settings.json is not valid JSON ({err})")),
                    None,
                )
            }
        },
    };
    let Some(object) = root.as_object_mut() else {
        return (
            Seed::Refused("settings.json is not a JSON object".into()),
            None,
        );
    };
    let instances = object
        .entry("providerInstances")
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(instances) = instances.as_object_mut() else {
        return (
            Seed::Refused("providerInstances is not an object".into()),
            None,
        );
    };
    let outcome = match instances.get_mut(INSTANCE_ID) {
        None => {
            instances.insert(INSTANCE_ID.into(), rig_instance(command));
            Seed::Created
        }
        Some(instance) => match update_instance(instance, command) {
            Ok(true) => Seed::Updated,
            Ok(false) => Seed::Unchanged,
            Err(reason) => return (Seed::Refused(reason), None),
        },
    };
    if outcome == Seed::Unchanged {
        return (outcome, None);
    }
    let mut text = serde_json::to_string_pretty(&root).expect("serialize settings");
    text.push('\n');
    (outcome, Some(text))
}

/// Point an existing `rig` instance at `command`, keeping every field rig does
/// not own (custom models, an auth method, a rename, `enabled`). Returns whether
/// anything changed.
fn update_instance(instance: &mut Value, command: &str) -> Result<bool, String> {
    let Some(instance) = instance.as_object_mut() else {
        return Err("providerInstances.rig is not an object".into());
    };
    match instance.get("driver").and_then(Value::as_str) {
        Some(DRIVER) => {}
        Some(other) => {
            return Err(format!(
                "providerInstances.rig uses the \"{other}\" driver, not \"{DRIVER}\""
            ))
        }
        None => return Err("providerInstances.rig has no driver".into()),
    }
    let mut changed = false;
    if !instance.contains_key("displayName") {
        instance.insert("displayName".into(), Value::from(DISPLAY_NAME));
        changed = true;
    }
    let config = instance
        .entry("config")
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(config) = config.as_object_mut() else {
        return Err("providerInstances.rig.config is not an object".into());
    };
    for (key, check) in [
        ("source", Value::is_string as fn(&Value) -> bool),
        ("commandPath", Value::is_string),
        ("commandArgs", |v: &Value| {
            v.as_array()
                .is_some_and(|items| items.iter().all(Value::is_string))
        }),
    ] {
        if let Some(value) = config.get(key) {
            if !check(value) {
                return Err(format!(
                    "providerInstances.rig.config.{key} has a shape rig does not know"
                ));
            }
        }
    }
    for (key, want) in [
        ("source", Value::from("local")),
        ("commandPath", Value::from(command)),
        ("commandArgs", json!(["acp"])),
    ] {
        if config.get(key) != Some(&want) {
            config.insert(key.into(), want);
            changed = true;
        }
    }
    Ok(changed)
}

/// Read, upsert and write `settings.json` at `path`. A file that cannot be read
/// is refused, never overwritten.
pub fn seed_file(path: &Path, command: &str) -> Seed {
    let existing = match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Seed::Refused(format!("cannot read {}: {err}", path.display())),
    };
    let (outcome, text) = upsert(existing.as_deref(), command);
    if let Some(text) = text {
        if let Some(parent) = path.parent() {
            if let Err(err) = create_private_dir(parent) {
                return Seed::Refused(format!("cannot create {}: {err}", parent.display()));
            }
        }
        if let Err(err) = crate::core::atomic::write(path, text) {
            return Seed::Refused(format!("cannot write {}: {err}", path.display()));
        }
    }
    outcome
}

/// T3 keeps `userdata` at mode 0700; a directory rig creates matches.
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    if dir.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Whether the file at `path` already holds a rig instance running `command`.
pub fn is_seeded(path: &Path, command: &str) -> bool {
    std::fs::read_to_string(path)
        .map(|text| upsert(Some(&text), command).0 == Seed::Unchanged)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RIG: &str = "/home/me/.local/bin/rig";

    fn parse(text: &str) -> Value {
        serde_json::from_str(text).expect("json")
    }

    #[test]
    fn a_fresh_file_gets_only_the_rig_instance() {
        let (outcome, text) = upsert(None, RIG);
        assert_eq!(outcome, Seed::Created);
        let value = parse(&text.expect("text"));
        assert_eq!(
            value,
            json!({"providerInstances": {"rig": {
                "driver": "acpRegistry",
                "displayName": "Rig",
                "config": {"source": "local", "commandPath": RIG, "commandArgs": ["acp"]}
            }}})
        );
        assert_eq!(upsert(Some("  \n"), RIG).0, Seed::Created);
    }

    #[test]
    fn other_instances_and_settings_are_preserved() {
        let existing = r#"{
          "enableAssistantStreaming": true,
          "providerInstances": {
            "codex": {"driver": "codex", "enabled": false},
            "devin": {"driver": "acpRegistry", "config": {"source": "registry", "agentId": "devin"}}
          }
        }"#;
        let (outcome, text) = upsert(Some(existing), RIG);
        assert_eq!(outcome, Seed::Created);
        let value = parse(&text.expect("text"));
        let before = parse(existing);
        assert_eq!(value["enableAssistantStreaming"], json!(true));
        assert_eq!(
            value["providerInstances"]["codex"],
            before["providerInstances"]["codex"]
        );
        assert_eq!(
            value["providerInstances"]["devin"],
            before["providerInstances"]["devin"]
        );
        assert_eq!(value["providerInstances"]["rig"], rig_instance(RIG));
    }

    #[test]
    fn an_existing_rig_instance_is_repointed_and_keeps_its_own_fields() {
        let existing = r#"{"providerInstances": {"rig": {
            "driver": "acpRegistry", "displayName": "My box", "enabled": true,
            "config": {"source": "local", "commandPath": "/old/rig", "commandArgs": ["acp", "--agent", "x"],
                       "customModels": [{"slug": "m"}], "authMethodId": "a"}}}}"#;
        let (outcome, text) = upsert(Some(existing), RIG);
        assert_eq!(outcome, Seed::Updated);
        let rig = parse(&text.expect("text"))["providerInstances"]["rig"].clone();
        assert_eq!(rig["displayName"], json!("My box"));
        assert_eq!(rig["enabled"], json!(true));
        assert_eq!(rig["config"]["commandPath"], json!(RIG));
        assert_eq!(rig["config"]["commandArgs"], json!(["acp"]));
        assert_eq!(rig["config"]["customModels"], json!([{"slug": "m"}]));
        assert_eq!(rig["config"]["authMethodId"], json!("a"));
    }

    #[test]
    fn a_second_upsert_changes_nothing() {
        let (_, first) = upsert(None, RIG);
        let first = first.expect("text");
        let (outcome, text) = upsert(Some(&first), RIG);
        assert_eq!(outcome, Seed::Unchanged);
        assert!(text.is_none(), "an unchanged file is not rewritten");
    }

    #[test]
    fn anything_rig_does_not_recognise_is_refused() {
        for (existing, needle) in [
            ("{not json", "not valid JSON"),
            ("[1, 2]", "not a JSON object"),
            (r#"{"providerInstances": []}"#, "providerInstances"),
            (r#"{"providerInstances": {"rig": "x"}}"#, "not an object"),
            (
                r#"{"providerInstances": {"rig": {"driver": "codex"}}}"#,
                "\"codex\" driver",
            ),
            (r#"{"providerInstances": {"rig": {}}}"#, "no driver"),
            (
                r#"{"providerInstances": {"rig": {"driver": "acpRegistry", "config": 3}}}"#,
                "config is not an object",
            ),
            (
                r#"{"providerInstances": {"rig": {"driver": "acpRegistry", "config": {"commandArgs": "acp"}}}}"#,
                "commandArgs",
            ),
        ] {
            let (outcome, text) = upsert(Some(existing), RIG);
            match outcome {
                Seed::Refused(reason) => assert!(reason.contains(needle), "{existing}: {reason}"),
                other => panic!("{existing}: expected a refusal, got {other:?}"),
            }
            assert!(text.is_none());
        }
    }

    #[test]
    fn t3_versions_parse_and_only_tested_ones_pass() {
        assert_eq!(
            parse_t3_version("t3 v0.1.16-nightly.20261211.6042\n"),
            Some((0, 1, 16))
        );
        assert_eq!(
            parse_t3_version("t3 v0.1.17-nightly.20261219.6451"),
            Some((0, 1, 17))
        );
        assert_eq!(
            parse_t3_version("t3 v0.1.17-preview.20261219.1"),
            Some((0, 1, 17))
        );
        assert_eq!(parse_t3_version("t3 v0.1.17-rc.1"), None);
        assert_eq!(parse_t3_version("t3 v0.1.17-nightly.2026121.1"), None);
        assert_eq!(parse_t3_version("t3 v0.1.17+build"), None);
        assert_eq!(parse_t3_version("0.1.14"), Some((0, 1, 14)));
        assert_eq!(parse_t3_version("t3 dev"), None);
        assert!(version_tested((0, 1, 14)));
        assert!(version_tested((0, 1, 10)));
        assert!(!version_tested((0, 1, 9)));
        assert!(!version_tested((0, 2, 0)));
        assert!(!version_tested((1, 0, 0)));
    }

    #[test]
    fn service_env_entries_are_set_and_other_lines_kept() {
        let entries = [
            ("RIG_RUNTIME_URL", "http://127.0.0.1:7443"),
            ("RIG_RUNTIME_TOKEN", "abc"),
        ];
        let fresh = upsert_service_env("", &entries).expect("changed");
        assert_eq!(
            fresh,
            "RIG_RUNTIME_URL=http://127.0.0.1:7443\nRIG_RUNTIME_TOKEN=abc\n"
        );
        assert!(upsert_service_env(&fresh, &entries).is_none());
        assert!(service_env_has(&fresh, &entries));

        let theirs = "# mine\nT3CODE_LAN=false\nexport RIG_RUNTIME_TOKEN=old\n";
        let updated = upsert_service_env(theirs, &entries).expect("changed");
        assert_eq!(
            updated,
            "# mine\nT3CODE_LAN=false\nRIG_RUNTIME_TOKEN=abc\nRIG_RUNTIME_URL=http://127.0.0.1:7443\n"
        );
        assert!(!service_env_has(theirs, &entries));
    }

    #[test]
    fn seed_file_writes_once_and_refuses_a_malformed_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = settings_path(dir.path());
        assert_eq!(seed_file(&path, RIG), Seed::Created);
        assert!(is_seeded(&path, RIG));
        let written = std::fs::read_to_string(&path).expect("read");
        assert_eq!(seed_file(&path, RIG), Seed::Unchanged);
        assert_eq!(std::fs::read_to_string(&path).expect("read"), written);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o700);
        }

        std::fs::write(&path, "{oops").expect("write");
        assert!(matches!(seed_file(&path, RIG), Seed::Refused(_)));
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "{oops");
        assert!(!is_seeded(&path, RIG));
    }
}
