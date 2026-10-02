//! Artifact card types mirrored from `rig/src/lib/card.ts` and
//! `rig/src/lib/nix-system.ts`. Data shapes only — no validation.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::core::image_ref::ImageKind;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CardSecret {
    pub name: String,
    pub required: bool,
    pub description: Option<String>,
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
    pub store_path: Option<String>,
    /// Compressed unique NAR download for this layer on this card (FileSize).
    pub size_bytes: Option<u64>,
    #[serde(rename = "narHash")]
    pub nar_hash: Option<String>,
    pub description: Option<String>,
    pub depends: Option<Vec<String>>,
    pub packages: Option<Vec<String>>,
    pub scripts: Option<Vec<String>>,
    pub skills: Option<Vec<CardSkill>>,
    pub models: Option<CardModels>,
    pub mcp: Option<Vec<CardMcp>>,
    pub secrets: Option<Vec<CardSecret>>,
    pub hooks: Option<Vec<CardHook>>,
    pub files: Option<Vec<String>>,
    pub sandbox: Option<CardSandboxRules>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CardVersion {
    pub tag: String,
    pub published_at: String,
    pub size_bytes: u64,
    pub pulls: u64,
}

/// One system's closure inside `systems`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CardSystemLayer {
    pub store_path: Option<String>,
    pub size_bytes: Option<u64>,
}

/// One system's closure inside `systems`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CardSystemClosure {
    pub store_path: Option<String>,
    pub materialize_store_path: Option<String>,
    pub size_bytes: Option<u64>,
    pub home_size_bytes: Option<u64>,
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

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ArtifactCard {
    pub kind: ImageKind,
    pub name: String,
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
    pub packages: Option<Vec<String>>,
    pub hooks: Option<Vec<CardHook>>,
    pub scripts: Option<Vec<String>>,
    pub files: Option<Vec<String>>,
    pub skill_details: Option<Vec<CardSkill>>,
    pub mcp_servers: Option<Vec<CardMcp>>,
    pub models_info: Option<CardModels>,
    pub sandbox_rules: Option<CardSandboxRules>,
    pub harnesses: Option<Vec<String>>,
    pub default_model: Option<String>,
    pub run_commands: Option<Vec<CardRunCommand>>,
    /// Session-root store path. Pull key for `nix copy`. Omitted on package-less layers.
    pub store_path: Option<String>,
    pub materialize_store_path: Option<String>,
    /// Unique FileSize of home NARs not already in the session root. Agents only.
    pub home_size_bytes: Option<u64>,
    /// Nix system of the top-level storePath. Set on every published card.
    pub system: Option<String>,
    /// Per-system closures for the same name@tag. Pull uses the host entry.
    pub systems: Option<CardSystems>,
    pub cache_url: Option<String>,
    pub nar_hash: Option<String>,
    /// @deprecated unused — materialize is a store path in the cache.
    pub materialize_nar_hash: Option<String>,
    /// Compressed unique NAR download for a fresh pull (`FileSize`). Agents: unique(root∪home).
    pub size_bytes: u64,
    #[serde(rename = "sizeMiB")]
    pub size_mib: f64,
    pub pulls: u64,
    pub versions: Vec<CardVersion>,
    pub published_at: String,
    pub pull_command: String,
    /// Published, self-contained layer composition flake.
    pub flake: Option<CardFlake>,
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
    pub pulls: u64,
    pub versions: Vec<CardVersion>,
    pub compose: Option<Vec<String>>,
    pub depends: Option<Vec<String>>,
    pub skills: Option<Vec<String>>,
    pub packages: Option<Vec<String>>,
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

/// Stable fake pull counter until the repo records real traffic.
pub fn fake_pulls(name: &str, tag: &str) -> u64 {
    let mut h: u32 = 2_166_136_261;
    let s = format!("{name}@{tag}");
    for unit in s.encode_utf16() {
        h ^= unit as u32;
        h = h.wrapping_mul(16_777_619);
    }
    120 + (h % 9800) as u64
}

pub fn bytes_to_mib(bytes: u64) -> f64 {
    (bytes as f64 / (1024.0 * 1024.0) * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_pulls_matches_js_fnv1a() {
        assert_eq!(fake_pulls("a", "b"), 7770);
        assert_eq!(fake_pulls("devops", "latest"), 779);
        assert_eq!(fake_pulls("base", "latest"), 8611);
        assert_eq!(fake_pulls("deepwriter", "latest"), 3459);
        assert_eq!(fake_pulls("gitlab", "1.2.0"), 1263);
    }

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
            "image": "https://repo.slopkit.dev/layers/base@latest",
            "avatarUrl": "https://repo.slopkit.dev/avatars/base.png",
            "compose": ["shell"],
            "depends": [],
            "layers": [{"name": "base", "tag": "latest", "image": "x", "cardUrl": "y", "storePath": "/nix/store/abc", "sizeBytes": 12}],
            "secrets": [{"name": "TOKEN", "required": true, "description": "api token"}],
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
