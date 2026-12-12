//! The card-shaped half of the system table.
//!
//! Which closure a card carries for a system, and how a publish merges a new one
//! in, are about [`ArtifactCard`] — rig's own model. The pure half (the triple
//! list, its parse, the host mapping) lives in [`rig_nix::system`].

use std::collections::BTreeMap;

use rig_nix::system::{parse_nix_system, NixSystem};

use crate::core::card::{
    bytes_to_mib, ArtifactCard, CardLayerRef, CardSystemClosure, CardSystemLayer, CardSystems,
};
use crate::core::error::RigError;
use crate::core::image_ref::ImageKind;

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
            digest: card.digest.clone(),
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
            digest: card.digest.clone(),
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
    // The top-level digest names the host system's image, like storePath.
    next.digest = closure.digest.clone();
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
