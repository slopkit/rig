//! Artifact card types mirrored from `rig/src/lib/card.ts` and
//! `rig/src/lib/nix-system.ts`. Data shapes, and [`ArtifactCard::check`] for a card
//! somebody else wrote.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::core::error::RigError;
use crate::core::image_ref::ImageKind;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CardSecret {
    pub name: String,
    pub required: bool,
    pub description: Option<String>,
    /// The layer's declared default, when it has one. The start form pre-fills
    /// this for a non-secret var so a human sees the value the layer expects.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// True when the layer marks the value secret. The form lists the name but
    /// never renders a value for it, even a default.
    pub secret: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CardSkill {
    pub name: String,
    pub repo: Option<String>,
    pub skill: Option<String>,
    pub rev: Option<String>,
    pub hash: Option<String>,
    /// Browser URL for the pinned skill source, when we can derive one.
    pub url: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CardHook {
    pub id: String,
    pub command: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CardMcp {
    pub name: String,
    pub description: String,
    pub command: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CardModelProvider {
    pub name: String,
    pub kind: String,
    pub models: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CardModels {
    /// Always emitted: TS `cardModels` writes `"default": null` when unset.
    pub default: Option<String>,
    pub providers: Vec<CardModelProvider>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CardRunCommand {
    pub label: String,
    pub command: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CardSandboxCounts {
    pub network_allow: i64,
    pub write_allow: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CardSandboxRules {
    pub network_allow: Vec<String>,
    pub write_allow: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CardLayerRef {
    pub name: String,
    pub tag: String,
    pub image: String,
    pub card_url: String,
    /// Layer session-root store path when this layer has packages.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store_path: Option<String>,
    /// Compressed unique NAR download for this layer on this card (FileSize).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nar_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depends: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packages: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scripts: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<CardSkill>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models: Option<CardModels>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp: Option<Vec<CardMcp>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secrets: Option<Vec<CardSecret>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hooks: Option<Vec<CardHook>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<CardSandboxRules>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CardVersion {
    pub tag: String,
    pub published_at: String,
    pub size_bytes: u64,
}

/// One layer's closure inside a system (`systems.<system>.layers.<name>`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CardSystemLayer {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
}

/// One system's closure inside `systems`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CardSystemClosure {
    /// `sha256:<hex>` of this system's OCI image manifest: the image identity.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub materialize_store_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub home_size_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layers: Option<BTreeMap<String, CardSystemLayer>>,
}

/// Per-system closures, keyed by Nix system string (`x86_64-linux`, …).
pub type CardSystems = BTreeMap<String, CardSystemClosure>;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CardFlake {
    pub url: String,
    pub nar_hash: String,
}

/// `card.tag ?? "latest"` in the TS: an absent tag defaults to `latest`, while
/// an explicitly empty tag is preserved.
fn latest_tag() -> String {
    "latest".to_string()
}

/// `null` a tag and a missing tag both mean `latest` (`card.tag ?? "latest"`),
/// while `""` is preserved. `#[serde(default)]` alone rejects `null`.
fn deserialize_tag<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_else(latest_tag))
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ArtifactCard {
    pub kind: ImageKind,
    pub name: String,
    #[serde(default = "latest_tag", deserialize_with = "deserialize_tag")]
    pub tag: String,
    pub description: String,
    pub repo: String,
    pub image: String,
    pub avatar_url: String,
    pub compose: Vec<String>,
    pub depends: Vec<String>,
    pub layers: Vec<CardLayerRef>,
    pub secrets: Vec<CardSecret>,
    pub skills: Vec<String>,
    pub mcp: Vec<String>,
    pub sandbox: CardSandboxCounts,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packages: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hooks: Option<Vec<CardHook>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scripts: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill_details: Option<Vec<CardSkill>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_servers: Option<Vec<CardMcp>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models_info: Option<CardModels>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sandbox_rules: Option<CardSandboxRules>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harnesses: Option<Vec<String>>,
    /// Always emitted: TS writes `"defaultModel": null` when there is no default.
    pub default_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_commands: Option<Vec<CardRunCommand>>,
    /// Session-root store path. Pull key for `nix copy`. Omitted on package-less layers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub materialize_store_path: Option<String>,
    /// Unique FileSize of home NARs not already in the session root. Agents only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub home_size_bytes: Option<u64>,
    /// Nix system of the top-level storePath. Set on every published card.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    /// `sha256:<hex>` OCI manifest digest of `system`'s image; every system's
    /// digest is in `systems[*].digest`. A `name#sha256:…` ref matches either.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    /// Per-system closures for the same name@tag. Pull uses the host entry.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub systems: Option<CardSystems>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nar_hash: Option<String>,
    /// Compressed unique NAR download for a fresh pull (`FileSize`). Agents: unique(root∪home).
    pub size_bytes: u64,
    #[serde(rename = "sizeMiB")]
    pub size_mib: f64,
    pub versions: Vec<CardVersion>,
    pub published_at: String,
    pub pull_command: String,
    /// Published, self-contained layer composition flake.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flake: Option<CardFlake>,
}

impl ArtifactCard {
    /// Refuse a card whose store paths or cache address are not plain ones.
    /// They become arguments of `nix copy` and names in the store, and whoever
    /// published the card chose them. Every card from outside passes here once.
    /// An empty path is a layer without packages.
    pub fn check(&self) -> Result<(), RigError> {
        let closures = self.systems.iter().flat_map(BTreeMap::values);
        let layers = closures.clone().filter_map(|c| c.layers.as_ref());
        [&self.store_path, &self.materialize_store_path]
            .into_iter()
            .chain(self.layers.iter().map(|layer| &layer.store_path))
            .chain(closures.flat_map(|c| [&c.store_path, &c.materialize_store_path]))
            .chain(layers.flat_map(BTreeMap::values).map(|l| &l.store_path))
            .flatten()
            .filter(|path| !path.is_empty())
            .try_for_each(|path| rig_nix::store_path::base(path).map(drop))?;
        match self.cache_url.as_deref() {
            None | Some("") => Ok(()),
            Some(url) => check_cache_url(url),
        }
    }
}

/// A binary cache a card names is a plain `http(s)` address. Nix also takes
/// other kinds of store there (`ssh://`, `local?root=`) and settings after a
/// `?`, some of which name files to write.
fn check_cache_url(raw: &str) -> Result<(), RigError> {
    let plain = url::Url::parse(raw).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.query().is_none()
            && url.fragment().is_none()
    });
    if plain && !raw.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return Ok(());
    }
    Err(RigError::new(format!(
        "{raw:?} is not a plain http(s) binary cache address"
    )))
}

/// One artifact in a repository's `catalog.json` (`RepoCatalogEntry` in `card.ts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RepoCatalogEntry {
    pub kind: ImageKind,
    pub name: String,
    pub latest: String,
    pub description: String,
    pub image: String,
    pub avatar_url: String,
    pub size_bytes: u64,
    pub versions: Vec<CardVersion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compose: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depends: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packages: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp: Option<Vec<String>>,
}

/// A repository home-page catalog (`RepoCatalog` in `card.ts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RepoCatalog {
    pub repo: String,
    pub updated_at: String,
    pub agents: Vec<RepoCatalogEntry>,
    pub layers: Vec<RepoCatalogEntry>,
}

pub fn bytes_to_mib(bytes: u64) -> f64 {
    (bytes as f64 / (1024.0 * 1024.0) * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_to_mib_rounds_to_one_decimal() {
        assert_eq!(bytes_to_mib(8 * 1024 * 1024), 8.0);
        assert_eq!(bytes_to_mib(575), 0.0);
        assert_eq!(bytes_to_mib(256 * 1024), 0.3);
    }

    #[test]
    fn deserializes_camel_case_card() {
        let json = r#"{
            "kind": "layer",
            "name": "base",
            "tag": "latest",
            "description": "the base layer",
            "repo": "https://repo.slopkit.dev",
            "image": "https://repo.slopkit.dev/layers/base/tags/latest",
            "avatarUrl": "https://repo.slopkit.dev/avatars/base.png",
            "compose": ["shell"],
            "depends": [],
            "layers": [{"name": "base", "tag": "latest", "image": "x", "cardUrl": "y", "storePath": "/nix/store/abc", "sizeBytes": 12}],
            "secrets": [{"name": "TOKEN", "required": true, "description": "api token", "default": "abc", "secret": true}],
            "skills": ["find-skills"],
            "mcp": [],
            "sandbox": {"networkAllow": 2, "writeAllow": 1},
            "skillDetails": [{"name": "find-skills", "repo": "vercel-labs/skills"}],
            "mcpServers": [{"name": "srv", "description": "d", "command": "run"}],
            "sandboxRules": {"networkAllow": ["a.com"], "writeAllow": ["/tmp"]},
            "storePath": "/nix/store/root",
            "materializeStorePath": "/nix/store/mat",
            "homeSizeBytes": 99,
            "system": "x86_64-linux",
            "systems": {"x86_64-linux": {"storePath": "/nix/store/root", "materializeStorePath": "/nix/store/mat", "sizeBytes": 5, "homeSizeBytes": 99, "layers": {"base": {"storePath": "/nix/store/abc", "sizeBytes": 12}}}},
            "sizeBytes": 5,
            "sizeMiB": 0.1,
            "pulls": 7,
            "versions": [{"tag": "latest", "publishedAt": "2026-01-01T00:00:00Z", "sizeBytes": 5, "pulls": 7}],
            "publishedAt": "2026-01-01T00:00:00Z",
            "pullCommand": "rig pull x",
            "flake": {"url": "git+https://x", "narHash": "sha256-abc"}
        }"#;
        let card: ArtifactCard = serde_json::from_str(json).unwrap();
        assert_eq!(card.kind, ImageKind::Layer);
        assert_eq!(card.name, "base");
        assert_eq!(card.avatar_url, "https://repo.slopkit.dev/avatars/base.png");
        assert_eq!(card.sandbox.network_allow, 2);
        assert_eq!(card.store_path.as_deref(), Some("/nix/store/root"));
        assert_eq!(card.home_size_bytes, Some(99));
        assert_eq!(card.system.as_deref(), Some("x86_64-linux"));
        assert_eq!(
            card.systems.as_ref().unwrap()["x86_64-linux"]
                .store_path
                .as_deref(),
            Some("/nix/store/root")
        );
        assert_eq!(
            card.sandbox_rules.as_ref().unwrap().network_allow,
            vec!["a.com".to_string()]
        );
        assert_eq!(card.versions[0].published_at, "2026-01-01T00:00:00Z");
        assert_eq!(card.flake.as_ref().unwrap().nar_hash, "sha256-abc");
        assert_eq!(card.secrets[0].default.as_deref(), Some("abc"));
        assert!(card.secrets[0].secret);
    }

    #[test]
    fn card_secret_default_and_flag_are_optional() {
        // A card published before these fields existed still parses: no default,
        // not secret. The form then lists the name with an empty value.
        let json = r#"{"kind":"agent","name":"a","tag":"latest",
            "secrets":[{"name":"PLAIN","required":false,"description":"d"}]}"#;
        let card: ArtifactCard = serde_json::from_str(json).unwrap();
        assert_eq!(card.secrets[0].name, "PLAIN");
        assert_eq!(card.secrets[0].default, None);
        assert!(!card.secrets[0].secret);
    }

    #[test]
    fn optional_fields_default_when_missing() {
        let json = r#"{"kind":"agent","name":"a","tag":"latest"}"#;
        let card: ArtifactCard = serde_json::from_str(json).unwrap();
        assert_eq!(card.kind, ImageKind::Agent);
        assert!(card.store_path.is_none());
        assert!(card.systems.is_none());
        assert!(card.sandbox_rules.is_none());
        assert_eq!(card.sandbox.network_allow, 0);
    }

    #[test]
    fn absent_tag_defaults_to_latest_but_empty_is_preserved() {
        let absent: ArtifactCard = serde_json::from_str(r#"{"kind":"agent","name":"a"}"#).unwrap();
        assert_eq!(absent.tag, "latest");
        let empty: ArtifactCard =
            serde_json::from_str(r#"{"kind":"agent","name":"a","tag":""}"#).unwrap();
        assert_eq!(empty.tag, "");
        let null: ArtifactCard =
            serde_json::from_str(r#"{"kind":"agent","name":"a","tag":null}"#).unwrap();
        assert_eq!(null.tag, "latest");
    }

    #[test]
    fn null_optionals_deserialize_to_none() {
        let json =
            r#"{"kind":"agent","name":"a","tag":"latest","defaultModel":null,"narHash":null}"#;
        let card: ArtifactCard = serde_json::from_str(json).unwrap();
        assert!(card.default_model.is_none());
        assert!(card.nar_hash.is_none());
    }

    #[test]
    fn serializes_back_to_camel_case() {
        let card = ArtifactCard {
            kind: ImageKind::Agent,
            name: "a".into(),
            tag: "latest".into(),
            avatar_url: "u".into(),
            store_path: Some("/nix/store/x".into()),
            home_size_bytes: Some(3),
            ..Default::default()
        };
        let value = serde_json::to_value(&card).unwrap();
        assert_eq!(value["avatarUrl"], "u");
        assert_eq!(value["storePath"], "/nix/store/x");
        assert_eq!(value["homeSizeBytes"], 3);
    }
}
