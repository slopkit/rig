//! The catalog of a published repository, safe to write from several publishers.
//!
//! Every image owns one object, `catalog/<kind>s/<name>.json`, and a publisher
//! writes only the objects of the images it published. `catalog.json` and the
//! home page are built from those objects, never edited: two publishers that
//! each read `catalog.json`, changed it and wrote it back used to drop each
//! other's images.
//!
//! S3 stores without conditional writes (Garage) cannot lock, so
//! [`CatalogStore::rebuild`] checks its own work instead. It lists the entries,
//! writes the catalog, and lists again; when an entry changed in between it
//! starts over. The publisher whose catalog lands last therefore saw no entry
//! change after it wrote, so the stored catalog holds every entry.

use std::path::Path;

use futures_util::stream::{self, StreamExt};

use crate::core::async_rt::block_on;
use crate::core::card::{RepoCatalog, RepoCatalogEntry};
use crate::core::error::RigError;
use crate::core::image_ref::ImageKind;
use crate::registry::avatar::avatar_file;
use crate::registry::card_build::{empty_catalog, upsert_catalog_entry};
use crate::registry::card_html::render_repo_home;
use crate::registry::s3::{split_s3_repo, ListedObject, S3Client};
use rig_core::registry::catalog::catalog_key;

/// Entry reads in flight at once.
const CONCURRENCY: usize = 16;

/// `key` under the repository's bucket prefix.
fn repo_key(repo: &str, key: &str) -> String {
    let split = split_s3_repo(repo);
    if split.bucket_prefix.is_empty() {
        key.to_string()
    } else {
        format!("{}/{key}", split.bucket_prefix)
    }
}

/// Object key of one image's catalog entry.
fn entry_key(repo: &str, kind: ImageKind, name: &str) -> String {
    repo_key(repo, &format!("catalog/{}s/{name}.json", kind.as_str()))
}

/// The catalog entries of one repository.
pub struct CatalogStore<'a> {
    client: &'a S3Client,
    repo: &'a str,
}

impl<'a> CatalogStore<'a> {
    pub fn new(client: &'a S3Client, repo: &'a str) -> Self {
        Self { client, repo }
    }

    /// One image's entry, or `None` when it was never published here.
    pub fn entry(&self, kind: ImageKind, name: &str) -> Result<Option<RepoCatalogEntry>, RigError> {
        block_on(self.read(&entry_key(self.repo, kind, name)))
    }

    /// Record one image. The catalog shows it after the next [`Self::rebuild`].
    pub fn put(&self, entry: &RepoCatalogEntry) -> Result<(), RigError> {
        let key = entry_key(self.repo, entry.kind, &entry.name);
        block_on(self.client.put(
            &key,
            pretty_json(entry, &key)?.as_bytes(),
            "application/json",
        ))
    }

    /// Forget one image. The catalog drops it at the next [`Self::rebuild`].
    pub fn remove(&self, kind: ImageKind, name: &str) -> Result<(), RigError> {
        block_on(self.client.delete(&entry_key(self.repo, kind, name)))
    }

    /// Every image of the repository, read from the entries.
    pub fn load(&self) -> Result<RepoCatalog, RigError> {
        self.assemble(&self.listing()?)
    }

    /// Write `catalog.json` and the home page from the entries, until no entry
    /// changed while they were written.
    pub fn rebuild(&self, root: &Path) -> Result<(), RigError> {
        let mut listing = self.listing()?;
        loop {
            self.write_home(root, &self.assemble(&listing)?)?;
            let after = self.listing()?;
            if after == listing {
                return Ok(());
            }
            listing = after;
        }
    }

    fn listing(&self) -> Result<Vec<ListedObject>, RigError> {
        block_on(self.client.list(&repo_key(self.repo, "catalog/")))
    }

    fn assemble(&self, listing: &[ListedObject]) -> Result<RepoCatalog, RigError> {
        let entries: Vec<Result<Option<RepoCatalogEntry>, RigError>> = block_on(
            stream::iter(listing)
                .map(|object| self.read(&object.key))
                .buffered(CONCURRENCY)
                .collect(),
        );
        let mut catalog = empty_catalog(self.repo);
        for entry in entries {
            // Gone since the listing: another publisher removed it.
            if let Some(entry) = entry? {
                upsert_catalog_entry(&mut catalog, entry);
            }
        }
        Ok(catalog)
    }

    async fn read(&self, key: &str) -> Result<Option<RepoCatalogEntry>, RigError> {
        let Some(bytes) = self.client.get(key).await? else {
            return Ok(None);
        };
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| RigError::new(format!("cannot parse {key}: {e}")))
    }

    /// Write `catalog.json`, `index.html`, and the repo avatar.
    fn write_home(&self, root: &Path, catalog: &RepoCatalog) -> Result<(), RigError> {
        let avatar = avatar_file(root, "repo");
        let key = catalog_key(self.repo);
        block_on(async {
            self.client
                .put(
                    &key,
                    pretty_json(catalog, &key)?.as_bytes(),
                    "application/json",
                )
                .await?;
            self.client
                .put(
                    &repo_key(self.repo, "index.html"),
                    render_repo_home(catalog).as_bytes(),
                    "text/html; charset=utf-8",
                )
                .await?;
            self.client
                .put(
                    &repo_key(self.repo, "avatar.png"),
                    &avatar.bytes,
                    avatar.content_type,
                )
                .await
        })
    }
}

fn pretty_json<T: serde::Serialize>(value: &T, key: &str) -> Result<String, RigError> {
    serde_json::to_string_pretty(value)
        .map_err(|e| RigError::new(format!("cannot encode {key}: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::test_support::{StubS3, TempTree};

    const REPO: &str = "https://repo.slopkit.dev";

    fn entry(kind: ImageKind, name: &str, latest: &str) -> RepoCatalogEntry {
        RepoCatalogEntry {
            kind,
            name: name.to_string(),
            latest: latest.to_string(),
            ..RepoCatalogEntry::default()
        }
    }

    fn published(s3: &StubS3) -> Vec<String> {
        let catalog: RepoCatalog =
            serde_json::from_str(&s3.get("catalog.json").expect("catalog.json")).unwrap();
        catalog
            .agents
            .iter()
            .chain(&catalog.layers)
            .map(|entry| format!("{}:{}", entry.name, entry.latest))
            .collect()
    }

    #[test]
    fn entries_live_under_the_repository_prefix() {
        assert_eq!(
            entry_key(REPO, ImageKind::Agent, "dev"),
            "catalog/agents/dev.json"
        );
        assert_eq!(
            entry_key("s3://bucket/team", ImageKind::Layer, "base"),
            "team/catalog/layers/base.json"
        );
    }

    #[test]
    fn the_catalog_is_built_from_the_entries_and_follows_a_removal() {
        let s3 = StubS3::start();
        let tree = TempTree::new("catalog-store");
        let store = CatalogStore::new(&s3.client, REPO);
        // An agent and a layer may share a name.
        store.put(&entry(ImageKind::Agent, "gawk", "1")).unwrap();
        store.put(&entry(ImageKind::Layer, "gawk", "2")).unwrap();
        store.put(&entry(ImageKind::Agent, "dev", "1")).unwrap();
        store.rebuild(tree.path()).unwrap();
        assert_eq!(published(&s3), ["dev:1", "gawk:1", "gawk:2"]);
        assert!(s3.get("index.html").is_some());

        store.remove(ImageKind::Agent, "gawk").unwrap();
        store.rebuild(tree.path()).unwrap();
        assert_eq!(published(&s3), ["dev:1", "gawk:2"]);
        assert_eq!(store.entry(ImageKind::Agent, "gawk").unwrap(), None);
    }

    /// The lost update this store exists for: another publisher records its
    /// image after this one listed the entries and before its catalog landed.
    #[test]
    fn an_entry_written_during_a_rebuild_is_in_the_catalog() {
        let s3 = StubS3::start();
        let tree = TempTree::new("catalog-race");
        let store = CatalogStore::new(&s3.client, REPO);
        store.put(&entry(ImageKind::Agent, "dev", "1")).unwrap();
        let late = serde_json::to_string(&entry(ImageKind::Agent, "late", "1")).unwrap();
        s3.on_next_put("catalog.json", "catalog/agents/late.json", &late);
        store.rebuild(tree.path()).unwrap();
        assert_eq!(published(&s3), ["dev:1", "late:1"]);
    }

    #[test]
    fn publishers_running_at_once_all_end_up_in_the_catalog() {
        let s3 = StubS3::start();
        let tree = TempTree::new("catalog-parallel");
        let names: Vec<String> = (0..12).map(|n| format!("agent-{n:02}")).collect();
        std::thread::scope(|scope| {
            for name in &names {
                let (client, root) = (&s3.client, tree.path());
                scope.spawn(move || {
                    let store = CatalogStore::new(client, REPO);
                    store.put(&entry(ImageKind::Agent, name, "1")).unwrap();
                    store.rebuild(root).unwrap();
                });
            }
        });
        let expected: Vec<String> = names.iter().map(|name| format!("{name}:1")).collect();
        assert_eq!(published(&s3), expected);
    }
}
