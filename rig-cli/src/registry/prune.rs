//! `rig repo prune`: drop catalog tags whose card is gone.
//!
//! The catalog keeps every tag it was ever told about, and publish carries that
//! list into each new card's `versions`. A tag whose `card.json` no longer sits
//! at its `tags/<tag>` prefix (deleted, or published before cards moved under
//! `/tags/`) still shows on the repo home and on every card page, and `rig pull`
//! of it fails. Prune checks each tag's card, removes the missing ones from the
//! catalog, from the repo home, and from the `versions` list of every card that
//! is still there. It deletes no objects.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use futures_util::stream::{self, StreamExt};

use crate::core::async_rt::block_on;
use crate::core::card::{ArtifactCard, RepoCatalog, RepoCatalogEntry};
use crate::core::error::RigError;
use crate::core::image_ref::{ImageKind, ImageRef};
use crate::core::time::now_rfc3339_millis;
use crate::registry::card_build::catalog_entry_from_card;
use crate::registry::card_html::render_artifact_card;
use crate::registry::publish::{card_prefixes, log, write_repo_home};
use crate::registry::pull::object_prefix;
use crate::registry::s3::S3Client;

/// Requests in flight at once while probing and rewriting cards.
const CONCURRENCY: usize = 16;

/// One tag the catalog names.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct TagKey {
    pub kind: ImageKind,
    pub name: String,
    pub tag: String,
}

/// What [`plan_prune`] decided, before any card is rewritten.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrunePlan {
    /// The catalog without the missing tags (and without empty entries).
    pub catalog: RepoCatalog,
    /// Tags dropped from the catalog.
    pub dropped: Vec<TagKey>,
    /// Entries dropped because none of their tags has a card.
    pub removed_entries: Vec<(ImageKind, String)>,
    /// Entries whose `latest` tag was dropped: rebuild them from the card of
    /// their newest remaining tag, which is now `latest`.
    pub moved_latest: Vec<(ImageKind, String)>,
}

/// Every tag the catalog names, `latest` included.
pub fn catalog_tags(catalog: &RepoCatalog) -> Vec<TagKey> {
    let mut tags = BTreeSet::new();
    for entry in catalog.agents.iter().chain(catalog.layers.iter()) {
        let named = entry
            .versions
            .iter()
            .map(|version| version.tag.as_str())
            .chain(std::iter::once(entry.latest.as_str()))
            .filter(|tag| !tag.is_empty());
        for tag in named {
            tags.insert(TagKey {
                kind: entry.kind,
                name: entry.name.clone(),
                tag: tag.to_string(),
            });
        }
    }
    tags.into_iter().collect()
}

/// Drop every version whose tag is not in `live`. An entry left with no
/// versions leaves the catalog; an entry whose `latest` was dropped points at
/// its newest remaining version (versions are newest first).
pub fn plan_prune(catalog: &RepoCatalog, live: &BTreeSet<TagKey>) -> PrunePlan {
    let dropped: Vec<TagKey> = catalog_tags(catalog)
        .into_iter()
        .filter(|key| !live.contains(key))
        .collect();
    let mut removed_entries = Vec::new();
    let mut moved_latest = Vec::new();
    let mut prune_list = |entries: &[RepoCatalogEntry]| -> Vec<RepoCatalogEntry> {
        let mut kept = Vec::new();
        for entry in entries {
            let is_live = |tag: &str| {
                live.contains(&TagKey {
                    kind: entry.kind,
                    name: entry.name.clone(),
                    tag: tag.to_string(),
                })
            };
            let mut next = entry.clone();
            next.versions.retain(|version| is_live(&version.tag));
            if next.versions.is_empty() {
                removed_entries.push((entry.kind, entry.name.clone()));
                continue;
            }
            if !is_live(&next.latest) {
                next.latest = next.versions[0].tag.clone();
                moved_latest.push((entry.kind, entry.name.clone()));
            }
            kept.push(next);
        }
        kept
    };
    let agents = prune_list(&catalog.agents);
    let layers = prune_list(&catalog.layers);
    let mut next = catalog.clone();
    next.agents = agents;
    next.layers = layers;
    if !dropped.is_empty() {
        next.updated_at = now_rfc3339_millis();
    }
    PrunePlan {
        catalog: next,
        dropped,
        removed_entries,
        moved_latest,
    }
}

/// Remove the versions whose tag is not live from a card. True when it changed.
pub fn prune_card_versions(card: &mut ArtifactCard, live: &BTreeSet<TagKey>) -> bool {
    let before = card.versions.len();
    let (kind, name) = (card.kind, card.name.clone());
    card.versions.retain(|version| {
        live.contains(&TagKey {
            kind,
            name: name.clone(),
            tag: version.tag.clone(),
        })
    });
    card.versions.len() != before
}

/// Result of [`prune_repo`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PruneRepoResult {
    pub repo: String,
    pub checked: usize,
    pub dropped: Vec<TagKey>,
    pub removed_entries: Vec<(ImageKind, String)>,
    /// Card objects (`card.json` plus page) rewritten with a shorter `versions`.
    pub cards_rewritten: usize,
    pub dry_run: bool,
}

fn tag_ref(repo: &str, key: &TagKey) -> ImageRef {
    ImageRef {
        repo: repo.to_string(),
        kind: key.kind,
        name: key.name.clone(),
        tag: key.tag.clone(),
        digest: None,
    }
}

/// Run `f` over `items` with at most [`CONCURRENCY`] in flight, keeping order.
fn concurrently<T, R, F, Fut>(items: Vec<T>, f: F) -> Vec<R>
where
    F: Fn(T) -> Fut,
    Fut: std::future::Future<Output = R>,
{
    block_on(stream::iter(items).map(f).buffered(CONCURRENCY).collect())
}

async fn read_card(client: &S3Client, prefix: &str) -> Result<Option<ArtifactCard>, RigError> {
    let key = format!("{prefix}/card.json");
    let Some(bytes) = client.get(&key).await? else {
        return Ok(None);
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| RigError::new(format!("cannot parse {key}: {e}")))
}

/// Rewrite the card at `prefix` without its dead versions. True when it changed.
async fn prune_card_at(
    client: &S3Client,
    prefix: &str,
    live: &BTreeSet<TagKey>,
    dry_run: bool,
) -> Result<bool, RigError> {
    let Some(mut card) = read_card(client, prefix).await? else {
        return Ok(false);
    };
    if !prune_card_versions(&mut card, live) {
        return Ok(false);
    }
    if dry_run {
        log(&format!("would rewrite {prefix}"));
        return Ok(true);
    }
    let json = serde_json::to_string_pretty(&card)
        .map_err(|e| RigError::new(format!("cannot encode card.json: {e}")))?;
    client
        .put(
            &format!("{prefix}/card.json"),
            json.as_bytes(),
            "application/json",
        )
        .await?;
    client
        .put(
            prefix,
            render_artifact_card(&card).as_bytes(),
            "text/html; charset=utf-8",
        )
        .await?;
    log(&format!("rewrote {prefix}"));
    Ok(true)
}

/// Check every catalog tag's card, drop the missing tags from the catalog, the
/// repo home and the remaining cards' `versions`. Deletes no objects.
pub fn prune_repo(
    root: &Path,
    client: &S3Client,
    catalog: RepoCatalog,
    dry_run: bool,
) -> Result<PruneRepoResult, RigError> {
    let repo = catalog.repo.clone();
    let tags = catalog_tags(&catalog);
    let checked = tags.len();
    log(&format!("checking {checked} tags in {repo}"));

    let probes = concurrently(tags.clone(), |key| {
        let prefix = object_prefix(&tag_ref(&repo, &key));
        async move { client.head(&format!("{prefix}/card.json")).await }
    });
    let mut live = BTreeSet::new();
    for (key, probe) in tags.into_iter().zip(probes) {
        if probe? {
            live.insert(key);
        }
    }

    let plan = plan_prune(&catalog, &live);
    for key in &plan.dropped {
        log(&format!(
            "{} {}s/{}:{}",
            if dry_run { "would drop" } else { "dropped" },
            key.kind.as_str(),
            key.name,
            key.tag
        ));
    }
    if plan.dropped.is_empty() {
        return Ok(PruneRepoResult {
            repo,
            checked,
            dropped: Vec::new(),
            removed_entries: Vec::new(),
            cards_rewritten: 0,
            dry_run,
        });
    }

    // Cards of entries that lost a tag still list it. Read each remaining card
    // once to learn its digest copies, then rewrite every copy that lists a
    // dropped tag.
    let touched: BTreeSet<(ImageKind, String)> = plan
        .dropped
        .iter()
        .map(|key| (key.kind, key.name.clone()))
        .collect();
    let remaining: Vec<TagKey> = live
        .iter()
        .filter(|key| touched.contains(&(key.kind, key.name.clone())))
        .cloned()
        .collect();
    let cards = concurrently(remaining.clone(), |key| {
        let reference = tag_ref(&repo, &key);
        async move { read_card(client, &object_prefix(&reference)).await }
    });
    let mut prefixes = BTreeSet::new();
    let mut by_tag: BTreeMap<TagKey, ArtifactCard> = BTreeMap::new();
    for (key, card) in remaining.into_iter().zip(cards) {
        let Some(card) = card? else { continue };
        prefixes.extend(card_prefixes(&tag_ref(&repo, &key), &card));
        by_tag.insert(key, card);
    }
    let rewrites = concurrently(prefixes.into_iter().collect(), |prefix: String| {
        let live = &live;
        async move { prune_card_at(client, &prefix, live, dry_run).await }
    });
    let mut cards_rewritten = 0;
    for rewrite in rewrites {
        if rewrite? {
            cards_rewritten += 1;
        }
    }

    let mut next = plan.catalog;
    for (kind, name) in &plan.moved_latest {
        let list = match kind {
            ImageKind::Agent => &mut next.agents,
            ImageKind::Layer => &mut next.layers,
        };
        let Some(entry) = list.iter_mut().find(|entry| &entry.name == name) else {
            continue;
        };
        let key = TagKey {
            kind: *kind,
            name: name.clone(),
            tag: entry.latest.clone(),
        };
        if let Some(card) = by_tag.get(&key) {
            let mut card = card.clone();
            prune_card_versions(&mut card, &live);
            *entry = catalog_entry_from_card(&card);
        }
    }

    if !dry_run {
        write_repo_home(client, root, &next)?;
        log(&format!("rewrote the catalog and home of {repo}"));
    }
    Ok(PruneRepoResult {
        repo,
        checked,
        dropped: plan.dropped,
        removed_entries: plan.removed_entries,
        cards_rewritten,
        dry_run,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::card::CardVersion;

    fn version(tag: &str) -> CardVersion {
        CardVersion {
            tag: tag.into(),
            ..CardVersion::default()
        }
    }

    fn entry(kind: ImageKind, name: &str, latest: &str, tags: &[&str]) -> RepoCatalogEntry {
        RepoCatalogEntry {
            kind,
            name: name.into(),
            latest: latest.into(),
            versions: tags.iter().map(|tag| version(tag)).collect(),
            ..RepoCatalogEntry::default()
        }
    }

    fn key(kind: ImageKind, name: &str, tag: &str) -> TagKey {
        TagKey {
            kind,
            name: name.into(),
            tag: tag.into(),
        }
    }

    fn catalog() -> RepoCatalog {
        RepoCatalog {
            repo: "https://repo.slopkit.dev".into(),
            updated_at: "then".into(),
            agents: vec![
                entry(ImageKind::Agent, "dev", "b", &["b", "latest", "a"]),
                entry(ImageKind::Agent, "old", "latest", &["latest", "x"]),
            ],
            layers: vec![entry(ImageKind::Layer, "base", "b", &["b", "a"])],
        }
    }

    #[test]
    fn catalog_tags_include_latest_once() {
        let tags = catalog_tags(&catalog());
        assert_eq!(tags.len(), 7);
        assert!(tags.contains(&key(ImageKind::Agent, "old", "latest")));
    }

    #[test]
    fn plan_keeps_a_fully_live_catalog() {
        let catalog = catalog();
        let live: BTreeSet<_> = catalog_tags(&catalog).into_iter().collect();
        let plan = plan_prune(&catalog, &live);
        assert_eq!(plan.catalog, catalog);
        assert!(plan.dropped.is_empty());
        assert!(plan.removed_entries.is_empty());
    }

    #[test]
    fn plan_drops_dead_tags_and_empty_entries() {
        let live: BTreeSet<_> = [
            key(ImageKind::Agent, "dev", "b"),
            key(ImageKind::Agent, "dev", "latest"),
            key(ImageKind::Layer, "base", "b"),
            key(ImageKind::Layer, "base", "a"),
        ]
        .into_iter()
        .collect();
        let plan = plan_prune(&catalog(), &live);
        let dev = &plan.catalog.agents[0];
        assert_eq!(
            dev.versions
                .iter()
                .map(|v| v.tag.as_str())
                .collect::<Vec<_>>(),
            ["b", "latest"]
        );
        assert_eq!(plan.catalog.agents.len(), 1);
        assert_eq!(plan.catalog.layers[0].versions.len(), 2);
        assert_eq!(
            plan.dropped,
            vec![
                key(ImageKind::Agent, "dev", "a"),
                key(ImageKind::Agent, "old", "latest"),
                key(ImageKind::Agent, "old", "x"),
            ]
        );
        assert_eq!(plan.removed_entries, vec![(ImageKind::Agent, "old".into())]);
        assert!(plan.moved_latest.is_empty());
        assert_ne!(plan.catalog.updated_at, "then");
    }

    #[test]
    fn plan_moves_latest_to_the_newest_live_version() {
        let live: BTreeSet<_> = [key(ImageKind::Agent, "dev", "a")].into_iter().collect();
        let mut catalog = catalog();
        catalog.agents.truncate(1);
        catalog.layers.clear();
        let plan = plan_prune(&catalog, &live);
        assert_eq!(plan.catalog.agents[0].latest, "a");
        assert_eq!(plan.moved_latest, vec![(ImageKind::Agent, "dev".into())]);
    }

    #[test]
    fn card_versions_lose_dead_tags() {
        let mut card = ArtifactCard {
            kind: ImageKind::Layer,
            name: "base".into(),
            versions: vec![version("b"), version("a")],
            ..ArtifactCard::default()
        };
        let live: BTreeSet<_> = [key(ImageKind::Layer, "base", "b")].into_iter().collect();
        assert!(prune_card_versions(&mut card, &live));
        assert_eq!(card.versions.len(), 1);
        assert!(!prune_card_versions(&mut card, &live));
    }
}
