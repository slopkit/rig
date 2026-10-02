use std::collections::BTreeMap;
use std::fmt;

use crate::core::card::{
    bytes_to_mib, ArtifactCard, CardLayerRef, CardSystemClosure, CardSystemLayer, CardSystems,
};
use crate::core::error::RigError;
use crate::core::image_ref::ImageKind;

/// Nix `system` triples we can cross-build. Running a foreign ELF is not supported.
pub const NIX_SYSTEMS: [&str; 4] = [
    "x86_64-linux",
    "aarch64-linux",
    "aarch64-darwin",
    "x86_64-darwin",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NixSystem {
    X86_64Linux,
    Aarch64Linux,
    Aarch64Darwin,
    X86_64Darwin,
}

impl NixSystem {
    pub fn as_str(self) -> &'static str {
        match self {
            NixSystem::X86_64Linux => "x86_64-linux",
            NixSystem::Aarch64Linux => "aarch64-linux",
            NixSystem::Aarch64Darwin => "aarch64-darwin",
            NixSystem::X86_64Darwin => "x86_64-darwin",
        }
    }
}

impl fmt::Display for NixSystem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

pub fn parse_nix_system(raw: &str) -> Result<NixSystem, RigError> {
    match raw {
        "x86_64-linux" => Ok(NixSystem::X86_64Linux),
        "aarch64-linux" => Ok(NixSystem::Aarch64Linux),
        "aarch64-darwin" => Ok(NixSystem::Aarch64Darwin),
        "x86_64-darwin" => Ok(NixSystem::X86_64Darwin),
        _ => Err(RigError::new(format!(
            "unknown Nix system '{raw}' (supported: {})",
            NIX_SYSTEMS.join(", ")
        ))),
    }
}

/// Host flake/output system from `std::env::consts::OS`/`ARCH`.
pub fn host_nix_system() -> Result<NixSystem, RigError> {
    host_nix_system_for(std::env::consts::OS, std::env::consts::ARCH)
}

fn host_nix_system_for(os: &str, arch: &str) -> Result<NixSystem, RigError> {
    match (os, arch) {
        ("linux", "aarch64") => Ok(NixSystem::Aarch64Linux),
        ("linux", "x86_64") => Ok(NixSystem::X86_64Linux),
        ("macos", "aarch64") => Ok(NixSystem::Aarch64Darwin),
        ("macos", "x86_64") => Ok(NixSystem::X86_64Darwin),
        _ => Err(RigError::new(format!("unsupported host {os}/{arch}"))),
    }
}

fn layers_from_card(card: &ArtifactCard) -> Option<BTreeMap<String, CardSystemLayer>> {
    let mut out: BTreeMap<String, CardSystemLayer> = BTreeMap::new();
    for layer in &card.layers {
        if let Some(store_path) = &layer.store_path {
            if !store_path.is_empty() {
                out.insert(
                    layer.name.clone(),
                    CardSystemLayer {
                        store_path: Some(store_path.clone()),
                        size_bytes: layer.size_bytes,
                    },
                );
            }
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// The closure for `want` if this card names it (`tryClosureForSystem`).
pub fn try_closure_for_system(card: &ArtifactCard, want: NixSystem) -> Option<CardSystemClosure> {
    if let Some(mapped) = card.systems.as_ref().and_then(|m| m.get(want.as_str())) {
        if mapped.store_path.is_some() {
            return Some(mapped.clone());
        }
    }
    if card.system.as_deref() == Some(want.as_str()) && card.store_path.is_some() {
        return Some(CardSystemClosure {
            store_path: card.store_path.clone(),
            materialize_store_path: card.materialize_store_path.clone(),
            size_bytes: Some(card.size_bytes),
            home_size_bytes: card.home_size_bytes,
            layers: layers_from_card(card),
        });
    }
    None
}

/// Like [`try_closure_for_system`] but errors when no system matches.
pub fn closure_for_system(
    card: &ArtifactCard,
    want: NixSystem,
) -> Result<CardSystemClosure, RigError> {
    if let Some(found) = try_closure_for_system(card, want) {
        if found.store_path.is_some() {
            return Ok(found);
        }
    }
    let mut have: Vec<String> = Vec::new();
    if let Some(system) = &card.system {
        have.push(system.clone());
    }
    if let Some(systems) = &card.systems {
        for name in systems.keys() {
            if !have.contains(name) {
                have.push(name.clone());
            }
        }
    }
    let have = if have.is_empty() {
        "none".to_string()
    } else {
        have.join(", ")
    };
    Err(RigError::new(format!(
        "no {want} closure in this image (have {have}). Cross-build and publish with --system {want}."
    )))
}

/// Merge a newly published closure into the card's per-system map.
pub fn merge_card_systems(
    previous: Option<&CardSystems>,
    system: NixSystem,
    closure: CardSystemClosure,
) -> CardSystems {
    let mut out = previous.cloned().unwrap_or_default();
    out.insert(system.as_str().to_string(), closure);
    out
}

/// Seed `systems` from a card that already names its architecture.
pub fn seed_systems(card: Option<&ArtifactCard>) -> Option<CardSystems> {
    let card = card?;
    if let Some(systems) = &card.systems {
        return Some(systems.clone());
    }
    let store_path = card.store_path.as_ref()?;
    let system = card
        .system
        .as_deref()
        .and_then(|raw| parse_nix_system(raw).ok())?;
    let mut out = CardSystems::new();
    out.insert(
        system.as_str().to_string(),
        CardSystemClosure {
            store_path: Some(store_path.clone()),
            materialize_store_path: card.materialize_store_path.clone(),
            size_bytes: Some(card.size_bytes),
            home_size_bytes: card.home_size_bytes,
            layers: layers_from_card(card),
        },
    );
    Some(out)
}

/// Rewrite top-level store paths to the host's closure. Throws if missing.
pub fn apply_host_closure(card: ArtifactCard, want: NixSystem) -> Result<ArtifactCard, RigError> {
    if card.kind == ImageKind::Layer
        && try_closure_for_system(&card, want)
            .and_then(|closure| closure.store_path)
            .is_none()
    {
        return Ok(card);
    }
    let closure = closure_for_system(&card, want)?;
    let size_bytes = closure.size_bytes.unwrap_or(card.size_bytes);
    let mut next = card;
    next.system = Some(want.as_str().to_string());
    next.store_path = closure.store_path.clone();
    next.materialize_store_path = closure
        .materialize_store_path
        .clone()
        .or(next.materialize_store_path.clone());
    next.size_bytes = size_bytes;
    next.size_mib = bytes_to_mib(size_bytes);
    next.home_size_bytes = closure.home_size_bytes.or(next.home_size_bytes);
    let old_layers = std::mem::take(&mut next.layers);
    next.layers = old_layers
        .into_iter()
        .map(
            |layer| match closure.layers.as_ref().and_then(|m| m.get(&layer.name)) {
                Some(sys_layer) => CardLayerRef {
                    store_path: sys_layer.store_path.clone(),
                    size_bytes: sys_layer.size_bytes,
                    ..layer
                },
                None => layer,
            },
        )
        .collect();
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_rejects() {
        assert_eq!(
            parse_nix_system("aarch64-linux").unwrap(),
            NixSystem::Aarch64Linux
        );
        assert!(parse_nix_system("x86_64-freebsd")
            .unwrap_err()
            .message
            .contains("unknown Nix system"));
    }

    #[test]
    fn all_systems_round_trip() {
        for name in NIX_SYSTEMS {
            let parsed = parse_nix_system(name).unwrap();
            assert_eq!(parsed.as_str(), name);
        }
    }

    #[test]
    fn unknown_system_message_is_exact() {
        let e = parse_nix_system("x86_64-freebsd").unwrap_err();
        assert_eq!(
            e.message,
            "unknown Nix system 'x86_64-freebsd' (supported: x86_64-linux, aarch64-linux, aarch64-darwin, x86_64-darwin)"
        );
    }

    #[test]
    fn maps_host_os_and_arch() {
        assert_eq!(
            host_nix_system_for("linux", "aarch64").unwrap(),
            NixSystem::Aarch64Linux
        );
        assert_eq!(
            host_nix_system_for("linux", "x86_64").unwrap(),
            NixSystem::X86_64Linux
        );
        assert_eq!(
            host_nix_system_for("macos", "aarch64").unwrap(),
            NixSystem::Aarch64Darwin
        );
        assert_eq!(
            host_nix_system_for("macos", "x86_64").unwrap(),
            NixSystem::X86_64Darwin
        );
        let e = host_nix_system_for("freebsd", "x86_64").unwrap_err();
        assert_eq!(e.message, "unsupported host freebsd/x86_64");
    }

    #[test]
    fn seeds_and_merges_system_closures() {
        let card = ArtifactCard {
            kind: ImageKind::Agent,
            name: "a".into(),
            tag: "latest".into(),
            system: Some("x86_64-linux".into()),
            store_path: Some("/nix/store/x86".into()),
            size_bytes: 10,
            ..ArtifactCard::default()
        };
        let seeded = seed_systems(Some(&card)).unwrap();
        assert_eq!(
            seeded["x86_64-linux"].store_path.as_deref(),
            Some("/nix/store/x86")
        );
        let merged = merge_card_systems(
            Some(&seeded),
            NixSystem::Aarch64Linux,
            CardSystemClosure {
                store_path: Some("/nix/store/arm".into()),
                ..CardSystemClosure::default()
            },
        );
        assert_eq!(merged.len(), 2);
        assert_eq!(
            merged["aarch64-linux"].store_path.as_deref(),
            Some("/nix/store/arm")
        );
    }

    #[test]
    fn closure_for_system_reports_available_systems() {
        let card = ArtifactCard {
            kind: ImageKind::Agent,
            name: "a".into(),
            tag: "latest".into(),
            system: Some("x86_64-linux".into()),
            store_path: Some("/nix/store/x86".into()),
            ..ArtifactCard::default()
        };
        let e = closure_for_system(&card, NixSystem::Aarch64Linux).unwrap_err();
        assert_eq!(
            e.message,
            "no aarch64-linux closure in this image (have x86_64-linux). Cross-build and publish with --system aarch64-linux."
        );
    }

    #[test]
    fn apply_host_closure_rewrites_top_level_paths() {
        let mut systems = CardSystems::new();
        systems.insert(
            "x86_64-linux".into(),
            CardSystemClosure {
                store_path: Some("/nix/store/x86".into()),
                size_bytes: Some(64),
                layers: Some(
                    [(
                        "base".to_string(),
                        CardSystemLayer {
                            store_path: Some("/nix/store/x86-base".into()),
                            size_bytes: Some(9),
                        },
                    )]
                    .into_iter()
                    .collect(),
                ),
                ..CardSystemClosure::default()
            },
        );
        systems.insert(
            "aarch64-linux".into(),
            CardSystemClosure {
                store_path: Some("/nix/store/arm".into()),
                size_bytes: Some(32),
                layers: Some(
                    [(
                        "base".to_string(),
                        CardSystemLayer {
                            store_path: Some("/nix/store/arm-base".into()),
                            size_bytes: Some(4),
                        },
                    )]
                    .into_iter()
                    .collect(),
                ),
                ..CardSystemClosure::default()
            },
        );
        let card = ArtifactCard {
            kind: ImageKind::Agent,
            name: "a".into(),
            tag: "latest".into(),
            store_path: Some("/nix/store/x86".into()),
            size_bytes: 64,
            layers: vec![CardLayerRef {
                name: "base".into(),
                ..CardLayerRef::default()
            }],
            systems: Some(systems),
            ..ArtifactCard::default()
        };
        let applied = apply_host_closure(card, NixSystem::Aarch64Linux).unwrap();
        assert_eq!(applied.system.as_deref(), Some("aarch64-linux"));
        assert_eq!(applied.store_path.as_deref(), Some("/nix/store/arm"));
        assert_eq!(applied.size_bytes, 32);
        assert_eq!(applied.size_mib, 0.0);
        assert_eq!(
            applied.layers[0].store_path.as_deref(),
            Some("/nix/store/arm-base")
        );
    }

    #[test]
    fn apply_host_closure_leaves_package_less_layer_alone() {
        let card = ArtifactCard {
            kind: ImageKind::Layer,
            name: "unslop".into(),
            tag: "latest".into(),
            ..ArtifactCard::default()
        };
        let applied = apply_host_closure(card, NixSystem::Aarch64Linux).unwrap();
        assert!(applied.store_path.is_none());
    }
}
