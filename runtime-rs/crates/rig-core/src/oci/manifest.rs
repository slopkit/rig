//! OCI descriptors, image manifests and the per-system index of a rig image.
//!
//! Every document serializes to one canonical byte string — fields in a fixed
//! order, maps sorted, no whitespace — so its digest is a function of its
//! content. The manifest digest is the image's identity.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::core::error::RigError;
use crate::oci::layer::{sha256_digest, LAYER_MEDIA_TYPE};

pub const MANIFEST_MEDIA_TYPE: &str = "application/vnd.oci.image.manifest.v1+json";
pub const INDEX_MEDIA_TYPE: &str = "application/vnd.oci.image.index.v1+json";
/// The config blob of a rig image: what the build produced, never the card's
/// presentation fields, so a description edit does not change the digest.
pub const CONFIG_MEDIA_TYPE: &str = "application/vnd.slopkit.rig.image.config.v1+json";
/// `artifactType` of a rig agent or layer image.
pub const AGENT_ARTIFACT_TYPE: &str = "application/vnd.slopkit.rig.agent.v1";
pub const LAYER_ARTIFACT_TYPE: &str = "application/vnd.slopkit.rig.layer.v1";

/// Layer annotations that let an import register a path without reading NARs.
pub const ANNOTATION_STORE_PATH: &str = "org.slopkit.rig.storePath";
pub const ANNOTATION_NAR_HASH: &str = "org.slopkit.rig.narHash";
pub const ANNOTATION_NAR_SIZE: &str = "org.slopkit.rig.narSize";
/// Space-separated store paths this path references.
pub const ANNOTATION_REFERENCES: &str = "org.slopkit.rig.references";
/// Manifest annotations naming the session root and the materialized home.
pub const ANNOTATION_ROOT: &str = "org.slopkit.rig.root";
pub const ANNOTATION_HOME: &str = "org.slopkit.rig.home";
pub const ANNOTATION_TITLE: &str = "org.opencontainers.image.title";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Platform {
    pub architecture: String,
    pub os: String,
}

impl Platform {
    /// The OCI platform of a Nix system (`x86_64-linux`, `aarch64-darwin`).
    pub fn from_nix_system(system: &str) -> Option<Self> {
        let (arch, os) = system.split_once('-')?;
        let architecture = match arch {
            "x86_64" => "amd64",
            "aarch64" => "arm64",
            "i686" => "386",
            "armv7l" => "arm",
            "riscv64" => "riscv64",
            _ => return None,
        };
        Some(Self {
            architecture: architecture.to_string(),
            os: os.to_string(),
        })
    }

    pub fn nix_system(&self) -> Option<String> {
        let arch = match self.architecture.as_str() {
            "amd64" => "x86_64",
            "arm64" => "aarch64",
            "386" => "i686",
            "arm" => "armv7l",
            "riscv64" => "riscv64",
            _ => return None,
        };
        Some(format!("{arch}-{}", self.os))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Descriptor {
    pub media_type: String,
    pub digest: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<Platform>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub annotations: BTreeMap<String, String>,
}

impl Descriptor {
    pub fn of(media_type: &str, bytes: &[u8]) -> Self {
        Self {
            media_type: media_type.to_string(),
            digest: sha256_digest(bytes),
            size: bytes.len() as u64,
            artifact_type: None,
            platform: None,
            annotations: BTreeMap::new(),
        }
    }
}

/// What an import needs to register one store path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorePathInfo {
    pub store_path: String,
    /// `sha256:<nix32>` or SRI, as `nix path-info` prints it.
    pub nar_hash: String,
    pub nar_size: u64,
    pub references: Vec<String>,
}

/// A layer descriptor for an encoded store path, carrying its path info.
pub fn store_path_layer(digest: &str, size: u64, info: &StorePathInfo) -> Descriptor {
    let mut references = info.references.clone();
    references.sort();
    references.dedup();
    let mut annotations = BTreeMap::new();
    annotations.insert(ANNOTATION_STORE_PATH.into(), info.store_path.clone());
    annotations.insert(ANNOTATION_NAR_HASH.into(), info.nar_hash.clone());
    annotations.insert(ANNOTATION_NAR_SIZE.into(), info.nar_size.to_string());
    annotations.insert(ANNOTATION_REFERENCES.into(), references.join(" "));
    Descriptor {
        media_type: LAYER_MEDIA_TYPE.to_string(),
        digest: digest.to_string(),
        size,
        artifact_type: None,
        platform: None,
        annotations,
    }
}

/// Read a layer descriptor's path info back; `None` when an annotation is
/// missing or names something else than a store path.
pub fn layer_store_path_info(layer: &Descriptor) -> Option<StorePathInfo> {
    let get = |key: &str| layer.annotations.get(key);
    let info = StorePathInfo {
        store_path: get(ANNOTATION_STORE_PATH)?.clone(),
        nar_hash: get(ANNOTATION_NAR_HASH)?.clone(),
        nar_size: get(ANNOTATION_NAR_SIZE)?.parse().ok()?,
        references: get(ANNOTATION_REFERENCES)
            .map(|refs| refs.split_whitespace().map(str::to_string).collect())
            .unwrap_or_default(),
    };
    let paths = std::iter::once(&info.store_path).chain(&info.references);
    rig_nix::store_path::check_all(paths).ok()?;
    Some(info)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageManifest {
    pub schema_version: u32,
    pub media_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_type: Option<String>,
    pub config: Descriptor,
    pub layers: Vec<Descriptor>,
    /// The image an overlay applies to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<Descriptor>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub annotations: BTreeMap<String, String>,
}

impl ImageManifest {
    /// A manifest whose layers are sorted by store path, so the order a
    /// closure was listed in never changes the digest.
    pub fn new(
        artifact_type: &str,
        config: Descriptor,
        mut layers: Vec<Descriptor>,
        annotations: BTreeMap<String, String>,
    ) -> Self {
        layers.sort_by(|a, b| {
            let key = |d: &Descriptor| d.annotations.get(ANNOTATION_STORE_PATH).cloned();
            key(a).cmp(&key(b)).then_with(|| a.digest.cmp(&b.digest))
        });
        layers.dedup_by(|a, b| a.digest == b.digest);
        Self {
            schema_version: 2,
            media_type: MANIFEST_MEDIA_TYPE.to_string(),
            artifact_type: Some(artifact_type.to_string()),
            config,
            layers,
            subject: None,
            annotations,
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        canonical_json(self)
    }

    pub fn descriptor(&self) -> Descriptor {
        let mut descriptor = Descriptor::of(MANIFEST_MEDIA_TYPE, &self.to_bytes());
        descriptor.artifact_type = self.artifact_type.clone();
        descriptor
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageIndex {
    pub schema_version: u32,
    pub media_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_type: Option<String>,
    pub manifests: Vec<Descriptor>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub annotations: BTreeMap<String, String>,
}

impl ImageIndex {
    /// One manifest per system, sorted by platform.
    pub fn new(artifact_type: &str, manifests: Vec<(Platform, Descriptor)>) -> Self {
        let mut manifests: Vec<Descriptor> = manifests
            .into_iter()
            .map(|(platform, mut descriptor)| {
                descriptor.platform = Some(platform);
                descriptor
            })
            .collect();
        manifests.sort_by(|a, b| {
            let key = |d: &Descriptor| {
                d.platform
                    .as_ref()
                    .map(|p| (p.os.clone(), p.architecture.clone()))
            };
            key(a).cmp(&key(b))
        });
        Self {
            schema_version: 2,
            media_type: INDEX_MEDIA_TYPE.to_string(),
            artifact_type: Some(artifact_type.to_string()),
            manifests,
            annotations: BTreeMap::new(),
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        canonical_json(self)
    }

    pub fn digest(&self) -> String {
        sha256_digest(&self.to_bytes())
    }

    /// The manifest for a Nix system.
    pub fn for_system(&self, system: &str) -> Option<&Descriptor> {
        self.manifests.iter().find(|descriptor| {
            descriptor
                .platform
                .as_ref()
                .and_then(Platform::nix_system)
                .as_deref()
                == Some(system)
        })
    }
}

/// Parse one OCI JSON document, naming it in the error.
pub(crate) fn parse_json<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
    what: &str,
) -> Result<T, RigError> {
    serde_json::from_slice(bytes).map_err(|e| RigError::new(format!("{what} is invalid: {e}")))
}

/// Serialize with sorted object keys and no whitespace.
pub fn canonical_json<T: Serialize>(value: &T) -> Vec<u8> {
    let value = serde_json::to_value(value).expect("serializable");
    serde_json::to_vec(&sort_keys(value)).expect("json")
}

fn sort_keys(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let sorted: BTreeMap<String, serde_json::Value> =
                map.into_iter().map(|(k, v)| (k, sort_keys(v))).collect();
            serde_json::Value::Object(sorted.into_iter().collect())
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.into_iter().map(sort_keys).collect())
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(path: &str, refs: &[&str]) -> StorePathInfo {
        StorePathInfo {
            store_path: path.to_string(),
            nar_hash: "sha256:1b8m03r63zqhnjf7l5wnldhh7c134ap5vpj0850ymkq1iyzicy5s".into(),
            nar_size: 1024,
            references: refs.iter().map(|r| r.to_string()).collect(),
        }
    }

    const A: &str = "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-a";
    const B: &str = "/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-b";

    fn manifest(order: [&str; 2]) -> ImageManifest {
        let layers = order
            .iter()
            .map(|path| {
                store_path_layer(&sha256_digest(path.as_bytes()), 10, &info(path, &[B, A, A]))
            })
            .collect();
        let config = Descriptor::of(CONFIG_MEDIA_TYPE, br#"{"name":"x"}"#);
        ImageManifest::new(AGENT_ARTIFACT_TYPE, config, layers, BTreeMap::new())
    }

    #[test]
    fn the_manifest_digest_ignores_closure_order() {
        assert_eq!(
            manifest([A, B]).descriptor().digest,
            manifest([B, A]).descriptor().digest
        );
    }

    #[test]
    fn layer_annotations_round_trip() {
        let layer = store_path_layer("sha256:00", 1, &info(A, &[B, A, B]));
        let back = layer_store_path_info(&layer).unwrap();
        assert_eq!(back.store_path, A);
        assert_eq!(back.references, [A, B]);
        assert_eq!(back.nar_size, 1024);
    }

    #[test]
    fn canonical_json_sorts_keys_and_has_no_whitespace() {
        let bytes = manifest([A, B]).to_bytes();
        let text = String::from_utf8(bytes).unwrap();
        assert!(!text.contains(": ") && !text.contains(", "), "{text}");
        assert!(text.starts_with(r#"{"artifactType":"#), "{text}");
        let parsed: ImageManifest = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed, manifest([A, B]));
    }

    #[test]
    fn the_index_picks_a_manifest_by_nix_system() {
        let x86 = manifest([A, B]).descriptor();
        let arm = manifest([B, A]).descriptor();
        let index = ImageIndex::new(
            AGENT_ARTIFACT_TYPE,
            vec![
                (Platform::from_nix_system("aarch64-darwin").unwrap(), arm),
                (Platform::from_nix_system("x86_64-linux").unwrap(), x86),
            ],
        );
        assert_eq!(index.manifests[0].platform.as_ref().unwrap().os, "darwin");
        assert!(index.for_system("x86_64-linux").is_some());
        assert!(index.for_system("aarch64-linux").is_none());
        assert_eq!(index.digest(), sha256_digest(&index.to_bytes()));
    }

    #[test]
    fn platforms_map_both_ways() {
        for system in [
            "x86_64-linux",
            "aarch64-linux",
            "aarch64-darwin",
            "x86_64-darwin",
        ] {
            let platform = Platform::from_nix_system(system).unwrap();
            assert_eq!(platform.nix_system().as_deref(), Some(system));
        }
        assert!(Platform::from_nix_system("mips-linux").is_none());
    }
}
