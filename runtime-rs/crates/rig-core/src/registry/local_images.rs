//! Local pulled-image index in `$RIG_DATA_DIR/rigdb.sqlite`.
//!
//! The schema: an `images` table plus a `units` table, foreign keys on,
//! idempotent `CREATE TABLE IF NOT EXISTS`, and the `units_store_path` index.
//! Do not invent columns.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;

use crate::core::card::{ArtifactCard, CardSecret};
use crate::core::error::RigError;
use crate::core::fs::chmod_tree_writable;
use crate::core::image_ref::{parse_image_ref, ImageKind};

impl From<rusqlite::Error> for RigError {
    fn from(e: rusqlite::Error) -> Self {
        RigError::new(e.to_string())
    }
}

pub fn rig_db_path(data_dir: &Path) -> PathBuf {
    data_dir.join("rigdb.sqlite")
}

pub fn open_rig_db(data_dir: &Path) -> Result<Connection, RigError> {
    std::fs::create_dir_all(data_dir).map_err(|e| {
        RigError::new(format!(
            "cannot create data dir {}: {e}",
            data_dir.display()
        ))
    })?;
    let db = Connection::open(rig_db_path(data_dir))?;
    db.execute_batch(
        "PRAGMA busy_timeout = 10000;
         PRAGMA foreign_keys = ON;
         CREATE TABLE IF NOT EXISTS images (
           id INTEGER PRIMARY KEY,
           kind TEXT NOT NULL,
           name TEXT NOT NULL,
           tag TEXT NOT NULL,
           repo TEXT NOT NULL,
           image TEXT NOT NULL UNIQUE,
           card_json TEXT NOT NULL,
           store_path TEXT,
           materialize_store_path TEXT,
           size_bytes INTEGER NOT NULL DEFAULT 0,
           pulled_at TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS units (
           id INTEGER PRIMARY KEY,
           image_id INTEGER NOT NULL REFERENCES images(id) ON DELETE CASCADE,
           name TEXT NOT NULL,
           store_path TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS units_store_path ON units(store_path);
         CREATE TABLE IF NOT EXISTS image_digests (
           id INTEGER PRIMARY KEY,
           image_id INTEGER NOT NULL REFERENCES images(id) ON DELETE CASCADE,
           system TEXT NOT NULL,
           digest TEXT NOT NULL,
           card_json TEXT NOT NULL,
           recorded_at TEXT NOT NULL,
           UNIQUE(image_id, system, digest)
         );
         CREATE INDEX IF NOT EXISTS image_digests_digest ON image_digests(digest);",
    )?;
    // Where a record came from: `pull` (fetched from the registry its key
    // names) or `upload:<tenant>` (`POST /v1/images`). Rows from before the
    // column are pulls: no upload path existed outside the administrative
    // token.
    let has_source: bool = db
        .prepare("SELECT 1 FROM pragma_table_info('images') WHERE name = 'source'")?
        .exists([])?;
    if !has_source {
        db.execute_batch("ALTER TABLE images ADD COLUMN source TEXT NOT NULL DEFAULT 'pull'")?;
    }
    Ok(db)
}

/// `images.source` of a registry pull.
pub const SOURCE_PULL: &str = "pull";
/// `images.source` of an image file imported on this machine.
pub const SOURCE_IMPORT: &str = "import";
/// Key prefix of an uploaded image (`upload/<tenant>/<name>:<tag>`).
pub const UPLOAD_PREFIX: &str = "upload/";

/// The inventory key of an image `tenant` uploaded: never a registry ref, so
/// an upload satisfies no ref but its own.
pub fn upload_key(tenant: &str, name: &str, tag: &str) -> String {
    let clean = |raw: &str| -> String {
        raw.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    };
    format!(
        "{UPLOAD_PREFIX}{}/{}:{}",
        clean(tenant),
        clean(name),
        clean(tag)
    )
}

/// Record an image `tenant` uploaded under [`upload_key`], with only the
/// digest the upload was verified to have (`manifest_digest`): a card may
/// claim any digest, and a claimed one would answer another image's pin.
pub fn record_uploaded_image(
    db: &mut Connection,
    pulled: &PulledImage,
    tenant: &str,
    manifest_digest: &str,
) -> Result<(), RigError> {
    let named = card_digests(&pulled.card)
        .into_iter()
        .any(|(_, digest)| digest == manifest_digest);
    if !named {
        return Err(RigError::new(format!(
            "the image's card does not name its own digest {manifest_digest}"
        )));
    }
    let mut card = pulled.card.clone();
    card.systems.iter_mut().for_each(|systems| {
        systems.retain(|_, closure| closure.digest.as_deref() == Some(manifest_digest))
    });
    if card.digest.as_deref() != Some(manifest_digest) {
        card.digest = None;
    }
    let key = upload_key(tenant, &card.name, &card.tag);
    record_image(
        db,
        &PulledImage {
            image: key,
            card,
            ..pulled.clone()
        },
        &format!("upload:{tenant}"),
    )
}

/// Record an image file imported on this machine (`rig agent import`) under
/// `<name>:<tag>`, never the registry ref its card claims: it answers its own
/// name but is no pull, so it matches no registry repository.
pub fn record_imported_image(db: &mut Connection, pulled: &PulledImage) -> Result<(), RigError> {
    let key = format!("{}:{}", pulled.card.name, pulled.card.tag);
    if key.contains("://") || key.starts_with(UPLOAD_PREFIX) || key.contains('/') {
        return Err(RigError::new(format!(
            "the image's card names '{key}', not a plain name:tag"
        )));
    }
    record_image(
        db,
        &PulledImage {
            image: key,
            ..pulled.clone()
        },
        SOURCE_IMPORT,
    )
}

/// The registry repository a pulled record names (`host[/path]/<name>`,
/// without scheme, kind, tag or digest), when the record is a pull.
pub fn pulled_repository(image: &str) -> Option<String> {
    if image.starts_with(UPLOAD_PREFIX) {
        return None;
    }
    let bare = image
        .strip_prefix("https://")
        .or_else(|| image.strip_prefix("http://"))
        .or_else(|| image.strip_prefix("s3://"))
        .unwrap_or(image);
    // `repo/<agents|layers>/<name>/<tags|digests>/<x>`.
    let parts: Vec<&str> = bare.split('/').collect();
    let repository = 'found: {
        if parts.len() >= 5 {
            let n = parts.len();
            if matches!(parts[n - 4], "agents" | "layers")
                && matches!(parts[n - 2], "tags" | "digests")
            {
                break 'found format!("{}/{}", parts[..n - 4].join("/"), parts[n - 3]);
            }
        }
        // OCI: `host/path[:tag][@digest]`.
        let no_digest = bare.split('@').next().unwrap_or(bare);
        let last_slash = no_digest.rfind('/')?;
        let repo = match no_digest[last_slash..].rfind(':') {
            Some(colon) => &no_digest[..last_slash + colon],
            None => no_digest,
        };
        repo.to_string()
    };
    plain_repository(&repository)
}

/// `host/path/name` with a dotted host (lowercased, no trailing dot) and only
/// plain segments, or `None`. A record from before refs were checked could
/// carry `..` or an escape: it then names no repository, so it matches no
/// allowlist entry.
fn plain_repository(repository: &str) -> Option<String> {
    let (host, path) = repository.split_once('/')?;
    let host = host.to_ascii_lowercase();
    let host_ok = host.contains('.')
        && !host.starts_with('.')
        && !host.ends_with('.')
        && !host.contains("..")
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b));
    let path_ok = path.split('/').all(|seg| {
        !seg.is_empty()
            && seg != "."
            && seg != ".."
            && seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    });
    (host_ok && path_ok).then(|| format!("{host}/{path}"))
}

/// One registry pull that installed a materialized root: the repository its
/// key names and every digest recorded for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PulledFrom {
    pub repository: String,
    pub digests: Vec<String>,
}

/// The registry pulls that installed `materialize_store_path` (one per pulled
/// record that names it). Uploads and workspace builds name none: they are
/// nobody's registry.
pub fn pulls_of_materialize(
    db: &Connection,
    materialize_store_path: &str,
) -> Result<Vec<PulledFrom>, RigError> {
    let mut stmt = db.prepare(
        "SELECT id, image FROM images WHERE source = 'pull' AND materialize_store_path = ?",
    )?;
    let rows = stmt
        .query_map([materialize_store_path], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut out = Vec::new();
    for (id, image) in rows {
        let Some(repository) = pulled_repository(&image) else {
            continue;
        };
        let mut digests = db.prepare("SELECT digest FROM image_digests WHERE image_id = ?")?;
        let digests = digests
            .query_map([id], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        out.push(PulledFrom {
            repository,
            digests,
        });
    }
    Ok(out)
}

/// The registry pulls that installed `materialize_store_path` as a version
/// their tag has since moved on from: `images` holds only the newest one,
/// `image_digests` the card of each. Every entry carries only the digests of
/// cards that name the path. What a card says of a path is not what the store
/// holds under that name now, so a caller that grants something on it also
/// asks who installed the path (`StoreTarget::trusted_pull`).
pub fn replaced_pulls_of_materialize(
    db: &Connection,
    materialize_store_path: &str,
) -> Result<Vec<PulledFrom>, RigError> {
    if materialize_store_path.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt = db.prepare(
        "SELECT i.image, d.digest, d.card_json FROM image_digests d
         JOIN images i ON i.id = d.image_id
         WHERE i.source = 'pull' AND i.materialize_store_path IS NOT ?1
           AND instr(d.card_json, ?1) > 0
         ORDER BY i.id, d.id",
    )?;
    let rows = stmt
        .query_map([materialize_store_path], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut out: Vec<PulledFrom> = Vec::new();
    for (image, digest, card) in rows {
        // The text match only narrows the rows; the card's own fields decide.
        let Ok(card) = serde_json::from_str::<ArtifactCard>(&card) else {
            continue;
        };
        let named =
            card.materialize_store_path.as_deref() == Some(materialize_store_path)
                || card.systems.iter().flatten().any(|(_, c)| {
                    c.materialize_store_path.as_deref() == Some(materialize_store_path)
                });
        let Some(repository) = pulled_repository(&image).filter(|_| named) else {
            continue;
        };
        match out.iter_mut().find(|p| p.repository == repository) {
            Some(pull) if pull.digests.contains(&digest) => {}
            Some(pull) => pull.digests.push(digest),
            None => out.push(PulledFrom {
                repository,
                digests: vec![digest],
            }),
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LocalAgent {
    pub id: i64,
    pub name: String,
    pub tag: String,
    pub repo: String,
    pub image: String,
    pub store_path: Option<String>,
    pub compose: Vec<String>,
    pub size_bytes: i64,
    pub pulled_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LocalImage {
    pub id: i64,
    pub kind: String,
    pub name: String,
    pub tag: String,
    pub image: String,
    pub store_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LocalInspectImage {
    pub id: i64,
    pub kind: String,
    pub name: String,
    pub tag: String,
    pub image: String,
    pub store_path: Option<String>,
    pub card: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LocalLayer {
    pub id: Option<i64>,
    pub name: String,
    pub tag: String,
    pub image: String,
    pub store_path: Option<String>,
    pub used_by: Vec<String>,
}

/// Minimal session view for the remove safety check. Mirrors the fields the
/// TypeScript `remove*` callbacks read (`id`, `name`, `agent`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionRef {
    pub id: String,
    pub name: Option<String>,
    pub agent: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RemoveResult {
    pub image: String,
    pub dropped: Vec<String>,
    pub kept: Vec<String>,
}

/// What `record_pulled_image` needs from a Phase 4 `rig pull`.
#[derive(Debug, Clone)]
pub struct PulledImage {
    pub image: String,
    pub card: ArtifactCard,
    pub store_path: Option<String>,
    pub materialize_store_path: Option<String>,
}

impl From<&crate::registry::pull::PullResult> for PulledImage {
    fn from(pulled: &crate::registry::pull::PullResult) -> Self {
        Self {
            image: pulled.image.clone(),
            card: pulled.card.clone(),
            store_path: pulled.store_path.clone(),
            materialize_store_path: pulled.materialize_store_path.clone(),
        }
    }
}

pub fn list_local_inspect_images(db: &Connection) -> Result<Vec<LocalInspectImage>, RigError> {
    let mut stmt = db.prepare(&format!(
        "SELECT id, kind, name, tag, image, store_path, card_json FROM images
         WHERE kind <> 'agent' OR {NOT_RETIRED} ORDER BY name, tag"
    ))?;
    let rows = stmt.query_map([], |r| {
        Ok(LocalInspectImage {
            id: r.get(0)?,
            kind: r.get(1)?,
            name: r.get(2)?,
            tag: r.get(3)?,
            image: r.get(4)?,
            store_path: r.get(5)?,
            card: r.get(6)?,
        })
    })?;
    collect_rows(rows)
}

fn units_from_pull(pulled: &PulledImage) -> Vec<(String, String)> {
    let mut units = Vec::new();
    if pulled.card.kind == ImageKind::Layer {
        if let Some(store_path) = &pulled.store_path {
            units.push((pulled.card.name.clone(), store_path.clone()));
        }
        return units;
    }
    for layer in &pulled.card.layers {
        if let Some(store_path) = &layer.store_path {
            units.push((layer.name.clone(), store_path.clone()));
        }
    }
    if let Some(store_path) = &pulled.store_path {
        units.push(("root".to_string(), store_path.clone()));
    }
    if let Some(store_path) = &pulled.materialize_store_path {
        units.push(("home".to_string(), store_path.clone()));
    }
    units
}

pub fn record_pulled_image(db: &mut Connection, pulled: &PulledImage) -> Result<(), RigError> {
    if pulled.image.starts_with(UPLOAD_PREFIX) {
        return Err(RigError::new(format!(
            "{} is an upload's key, not a registry ref",
            pulled.image
        )));
    }
    record_image(db, pulled, SOURCE_PULL)
}

fn record_image(db: &mut Connection, pulled: &PulledImage, source: &str) -> Result<(), RigError> {
    let card = &pulled.card;
    // `card.tag ?? "latest"`: an absent tag was already defaulted to `latest`
    // by deserialization, so an explicit empty tag is preserved here.
    let tag = card.tag.clone();
    let card_json = serde_json::to_string(card).unwrap_or_else(|_| "{}".to_string());
    let tx = db.transaction()?;
    tx.execute(
        "INSERT INTO images (
           kind, name, tag, repo, image, card_json, store_path,
           materialize_store_path, size_bytes, pulled_at, source
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, strftime('%Y-%m-%dT%H:%M:%fZ','now'), ?)
         ON CONFLICT(image) DO UPDATE SET
           source = excluded.source,
           kind = excluded.kind,
           name = excluded.name,
           tag = excluded.tag,
           repo = excluded.repo,
           card_json = excluded.card_json,
           store_path = excluded.store_path,
           materialize_store_path = excluded.materialize_store_path,
           size_bytes = excluded.size_bytes,
           pulled_at = excluded.pulled_at",
        rusqlite::params![
            card.kind.as_str(),
            card.name,
            tag,
            card.repo,
            pulled.image,
            card_json,
            pulled.store_path,
            pulled.materialize_store_path,
            card.size_bytes as i64,
            source,
        ],
    )?;
    let image_id: i64 = tx.query_row(
        "SELECT id FROM images WHERE image = ?",
        [&pulled.image],
        |r| r.get(0),
    )?;
    // Every digest a tag has pointed to stays, with the card it was pulled
    // with, so a pin still resolves to its own store paths after the tag moved.
    for (system, digest) in card_digests(card) {
        tx.execute(
            "INSERT INTO image_digests (image_id, system, digest, card_json, recorded_at)
             VALUES (?, ?, ?, ?, strftime('%Y-%m-%dT%H:%M:%fZ','now'))
             ON CONFLICT(image_id, system, digest) DO UPDATE SET card_json = excluded.card_json",
            rusqlite::params![image_id, system, digest, card_json],
        )?;
    }
    tx.execute("DELETE FROM units WHERE image_id = ?", [image_id])?;
    for (name, store_path) in units_from_pull(pulled) {
        tx.execute(
            "INSERT INTO units (image_id, name, store_path) VALUES (?, ?, ?)",
            rusqlite::params![image_id, name, store_path],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// `(system, digest)` for every system a card names.
pub fn card_digests(card: &ArtifactCard) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = card
        .systems
        .iter()
        .flatten()
        .filter_map(|(system, closure)| Some((system.clone(), closure.digest.clone()?)))
        .collect();
    if let (Some(system), Some(digest)) = (&card.system, &card.digest) {
        out.push((system.clone(), digest.clone()));
    }
    out.sort();
    out.dedup();
    out
}

/// One recorded digest of a pulled image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestRecord {
    pub system: String,
    pub digest: String,
    pub recorded_at: String,
}

/// Every digest recorded for an image, oldest first.
pub fn image_digest_history(db: &Connection, image: &str) -> Result<Vec<DigestRecord>, RigError> {
    let mut stmt = db.prepare(
        "SELECT d.system, d.digest, d.recorded_at FROM image_digests d
         JOIN images i ON i.id = d.image_id WHERE i.image = ?
         ORDER BY d.recorded_at, d.id",
    )?;
    let rows = stmt.query_map([image], |r| {
        Ok(DigestRecord {
            system: r.get(0)?,
            digest: r.get(1)?,
            recorded_at: r.get(2)?,
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// A pulled image found without the network: its inventory key and card.
#[derive(Debug, Clone)]
pub struct LocalPull {
    pub image: String,
    pub card: ArtifactCard,
}

/// Resolve a ref from the inventory: by digest when it pins one, else by
/// name and tag. `None` when nothing local matches.
pub fn find_local_pull(db: &Connection, raw: &str) -> Result<Option<LocalPull>, RigError> {
    let trimmed = raw.trim();
    let pinned = trimmed
        .split_once('#')
        .map(|(_, digest)| digest.to_string())
        .or_else(|| {
            parse_image_ref(
                trimmed,
                Some("https://repositories.invalid"),
                ImageKind::Agent,
            )
            .ok()
            .and_then(|reference| reference.digest)
        });
    let row: Option<(String, String)> = match pinned {
        Some(digest) => db
            .query_row(
                "SELECT i.image, d.card_json FROM image_digests d
                 JOIN images i ON i.id = d.image_id WHERE d.digest = ?
                 ORDER BY (i.source = 'pull') DESC, (i.source = 'import') DESC, d.recorded_at DESC LIMIT 1",
                [&digest],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?,
        None if crate::oci::registry::is_oci_ref(trimmed) => {
            let key = crate::oci::distribution::OciRef::parse(trimmed)?.display();
            db.query_row(
                "SELECT image, card_json FROM images WHERE image = ?",
                [&key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
        }
        None => match find_local_agent(db, trimmed) {
            Ok(found) => db
                .query_row(
                    "SELECT image, card_json FROM images WHERE id = ?",
                    [found.id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?,
            Err(_) => None,
        },
    };
    let Some((image, card_json)) = row else {
        return Ok(None);
    };
    let card: ArtifactCard = serde_json::from_str(&card_json)
        .map_err(|e| RigError::new(format!("recorded card for {image} is unreadable: {e}")))?;
    Ok(Some(LocalPull { image, card }))
}

pub fn list_local_agents(db: &Connection) -> Result<Vec<LocalAgent>, RigError> {
    let mut stmt = db.prepare("SELECT * FROM images WHERE kind = 'agent' ORDER BY name, tag")?;
    let rows = stmt.query_map([], |r| {
        let card_json: String = r.get("card_json")?;
        Ok(LocalAgent {
            id: r.get("id")?,
            name: r.get("name")?,
            tag: r.get("tag")?,
            repo: r.get("repo")?,
            image: r.get("image")?,
            store_path: r.get("store_path")?,
            compose: compose_from_card(&card_json),
            size_bytes: r.get("size_bytes")?,
            pulled_at: r.get("pulled_at")?,
        })
    })?;
    collect_rows(rows)
}

/// One pulled agent version, as the runtime's start form needs it: the ref that
/// would start it, and the card fields the form pre-fills.
///
/// One row per `(name, tag)`, not one per name — choosing the tag to offer is
/// the caller's job. A card that is missing, unreadable, or older than the
/// fields below answers an empty value rather than dropping the row, so a stale
/// entry still lists the agent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PulledAgentVersion {
    pub name: String,
    pub tag: String,
    pub image: String,
    pub pulled_at: String,
    pub avatar_url: Option<String>,
    pub description: Option<String>,
    pub secrets: Vec<CardSecret>,
}

/// Every pulled agent version in the local index.
///
/// This is the only reader of the `images` table outside this module: the
/// hosted start form. The query lives here so a schema or card-field change
/// lands in one file, and so a runtime that cannot open the index answers an
/// empty list instead of failing a page.
pub fn list_pulled_agent_versions(data_dir: &Path) -> Vec<PulledAgentVersion> {
    let Ok(db) = open_rig_db(data_dir) else {
        return Vec::new();
    };
    let Ok(mut stmt) = db
        .prepare("SELECT name, tag, image, card_json, pulled_at FROM images WHERE kind = 'agent'")
    else {
        return Vec::new();
    };
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
        ))
    });
    let Ok(rows) = rows else {
        return Vec::new();
    };
    let mut agents: Vec<PulledAgentVersion> = Vec::new();
    for row in rows.flatten() {
        let card: Option<Value> = serde_json::from_str(&row.3).ok();
        let text = |key: &str| {
            card.as_ref()
                .and_then(|card| card.get(key))
                .and_then(|value| value.as_str())
                .map(str::to_string)
                .filter(|value| !value.is_empty())
        };
        // The card's `secrets` carry name, required, description, default and
        // the secret flag. An older card without the new fields still parses
        // (they default), it just pre-fills nothing.
        let secrets: Vec<CardSecret> = card
            .as_ref()
            .and_then(|card| card.get("secrets"))
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default();
        agents.push(PulledAgentVersion {
            name: row.0,
            tag: row.1,
            image: row.2,
            pulled_at: row.4,
            avatar_url: text("avatarUrl"),
            description: text("description"),
            secrets,
        });
    }
    agents
}

fn compose_from_card(card_json: &str) -> Vec<String> {
    serde_json::from_str::<Value>(card_json)
        .ok()
        .and_then(|v| {
            v.get("compose").and_then(Value::as_array).map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
        })
        .unwrap_or_default()
}

/// Leaves out a record keyed the way refs were written before `name:tag`,
/// `<repo>/agents/<name>@<tag>`, once the same registry's record for that tag
/// exists. Refs refuse that spelling now, so no pull refreshes such a record:
/// a lookup by name that found it first got an agent as old as the record, from
/// a repository no allowlist names. Compared within one registry, so another
/// one's agent of the same name never takes its place.
const NOT_RETIRED: &str = "NOT (image = repo || '/agents/' || name || '@' || tag
     AND EXISTS (SELECT 1 FROM images AS current
                 WHERE current.kind = 'agent' AND current.source = 'pull'
                   AND current.image =
                       images.repo || '/agents/' || images.name || '/tags/' || images.tag))";

/// The current record's ref when `raw` is one [`NOT_RETIRED`] leaves out. An
/// editor remembers the agent a user picked, and keeps sending the old spelling
/// after the list stopped offering it.
pub fn replacement_of_retired(db: &Connection, raw: &str) -> Result<Option<String>, RigError> {
    Ok(db
        .query_row(
            "SELECT current.image FROM images AS old JOIN images AS current
               ON current.image = old.repo || '/agents/' || old.name || '/tags/' || old.tag
             WHERE old.image = ?
               AND old.image = old.repo || '/agents/' || old.name || '@' || old.tag
               AND old.kind = 'agent' AND current.kind = 'agent' AND current.source = 'pull'",
            [raw.trim()],
            |r| r.get(0),
        )
        .optional()?)
}

const SELECT_LOCAL_IMAGE: &str = "SELECT id, kind, name, tag, image, store_path FROM images";

fn agent_by_name_tag(
    db: &Connection,
    name: &str,
    tag: &str,
) -> Result<Option<LocalImage>, RigError> {
    query_local_image(
        db,
        &format!(
            "{SELECT_LOCAL_IMAGE}
             WHERE kind = 'agent' AND source IN ('pull', 'import') AND name = ? AND tag = ?
               AND {NOT_RETIRED} ORDER BY id"
        ),
        rusqlite::params![name, tag],
    )
}

pub fn find_local_agent(db: &Connection, raw: &str) -> Result<LocalImage, RigError> {
    let trimmed = raw.trim();
    if let Some(row) = query_local_image(
        db,
        &format!("{SELECT_LOCAL_IMAGE} WHERE image = ?"),
        [trimmed],
    )? {
        return Ok(row);
    }

    if let Some(at) = trimmed.rfind(':') {
        if at > 0 && !trimmed[at..].contains('/') {
            let name = &trimmed[..at];
            let tag = &trimmed[at + 1..];
            if let Some(row) = agent_by_name_tag(db, name, tag)? {
                return Ok(row);
            }
        }
    }

    // A ref that names its repository is answered only by a pull recorded
    // under that very key: an import, an upload or a pull from another
    // registry that shares the image's name is not it.
    if trimmed.contains('/') {
        if let Ok(reference) = parse_image_ref(trimmed, None, ImageKind::Agent) {
            let key = crate::core::image_ref::format_image_ref(&reference);
            if let Some(row) = query_local_image(
                db,
                &format!(
                    "{SELECT_LOCAL_IMAGE}
                     WHERE kind = 'agent' AND source = 'pull' AND image = ?"
                ),
                [&key],
            )? {
                return Ok(row);
            }
        }
        return Err(RigError::new(format!("pulled agent not found: {trimmed}")));
    }
    if let Ok(reference) = parse_image_ref(trimmed, None, ImageKind::Agent) {
        if let Some(row) = agent_by_name_tag(db, &reference.name, &reference.tag)? {
            return Ok(row);
        }
    }

    let matches = query_local_images(
        db,
        &format!(
            "{SELECT_LOCAL_IMAGE}
             WHERE kind = 'agent' AND source IN ('pull', 'import') AND name = ?
               AND {NOT_RETIRED} ORDER BY tag, id"
        ),
        [trimmed],
    )?;
    match matches.len() {
        0 => Err(RigError::new(format!("pulled agent not found: {trimmed}"))),
        1 => Ok(matches.into_iter().next().unwrap()),
        _ => {
            if let Some(latest) = matches.iter().find(|m| m.tag == "latest") {
                return Ok(latest.clone());
            }
            let tags = matches
                .iter()
                .map(|m| format!("{}:{}", m.name, m.tag))
                .collect::<Vec<_>>()
                .join(", ");
            Err(RigError::new(format!(
                "ambiguous agent '{trimmed}': {tags}"
            )))
        }
    }
}

pub fn session_uses_image(session: &SessionRef, name: &str, tag: &str, image: &str) -> bool {
    let agent = session.agent.trim();
    if agent == image || agent == name || agent == format!("{name}:{tag}") {
        return true;
    }
    match parse_image_ref(agent, None, ImageKind::Agent) {
        Ok(reference) => {
            reference.kind == ImageKind::Agent && reference.name == name && reference.tag == tag
        }
        Err(_) => false,
    }
}

/// Where `store_path` is in `dest_store`: always a direct child of its store
/// directory. A value without a last component (`/`, `..`) names a file no
/// store holds, so nobody reads or deletes what it points to.
pub fn realized_store_path(dest_store: &Path, store_path: &str) -> PathBuf {
    let base = Path::new(store_path)
        .file_name()
        .unwrap_or_else(|| ".not-a-store-path".as_ref());
    dest_store.join("nix").join("store").join(base)
}

/// Nix dest-store paths are 0555; chmod then rm so `rig agent remove --force`
/// can GC. A path that is not a directory (e.g. a store symlink) is removed as
/// a file. Returns true only when the path was actually removed, so GC counts
/// successful deletions instead of attempts.
pub fn remove_store_path(path: &Path) -> bool {
    if !path.exists() {
        return false;
    }
    if !path.is_dir() {
        return std::fs::remove_file(path).is_ok();
    }
    chmod_tree_writable(path);
    std::fs::remove_dir_all(path).is_ok()
}

/// Delete the store paths `names` (basenames) from the dest store rooted at
/// `dest_store` (`<dest_store>/nix/store`, database in
/// `<dest_store>/nix/var/nix/db/db.sqlite`), unregistering each in the same
/// step, so Nix never holds a `ValidPaths` row for a directory that is gone.
/// A name some path outside `names` still references is kept, as is every
/// registered name when the database cannot be updated. Returns how many were
/// removed.
pub fn delete_store_paths(dest_store: &Path, names: &[String]) -> usize {
    let store_dir = dest_store.join("nix").join("store");
    let db_path = dest_store.join("nix/var/nix/db/db.sqlite");
    let mut doomed: Vec<String> = names
        .iter()
        .filter(|name| !name.is_empty() && !name.contains('/') && *name != "." && *name != "..")
        .cloned()
        .collect();
    if db_path.is_file() {
        match unregister_store_paths(&db_path, &doomed) {
            Ok(kept) => doomed.retain(|name| !kept.contains(name)),
            Err(err) => {
                eprintln!(
                    "store: cannot unregister store paths in {}: {err}; keeping registered ones",
                    db_path.display()
                );
                let registered =
                    registered_names(&db_path, &doomed).unwrap_or_else(|_| doomed.clone());
                doomed.retain(|name| !registered.contains(name));
            }
        }
    }
    doomed
        .iter()
        .filter(|name| remove_store_path(&store_dir.join(name)))
        .count()
}

fn open_nix_db(db_path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(
        db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(std::time::Duration::from_secs(30))?;
    Ok(conn)
}

fn registered_names(db_path: &Path, names: &[String]) -> rusqlite::Result<Vec<String>> {
    let conn = open_nix_db(db_path)?;
    let mut out = Vec::new();
    for name in names {
        let found: Option<i64> = conn
            .query_row(
                "SELECT id FROM ValidPaths WHERE path = ?1",
                [format!("/nix/store/{name}")],
                |r| r.get(0),
            )
            .optional()?;
        if found.is_some() {
            out.push(name.clone());
        }
    }
    Ok(out)
}

/// Drop the `ValidPaths` rows of `names` with their references and derivation
/// outputs, in one transaction. Answers the names kept because a path outside
/// the set still references them.
fn unregister_store_paths(db_path: &Path, names: &[String]) -> rusqlite::Result<Vec<String>> {
    use std::collections::{HashMap, HashSet};
    let mut conn = open_nix_db(db_path)?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut ids: HashMap<i64, String> = HashMap::new();
    for name in names {
        let id: Option<i64> = tx
            .query_row(
                "SELECT id FROM ValidPaths WHERE path = ?1",
                [format!("/nix/store/{name}")],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = id {
            ids.insert(id, name.clone());
        }
    }
    let mut kept = Vec::new();
    loop {
        let set: HashSet<i64> = ids.keys().copied().collect();
        let mut held = Vec::new();
        {
            let mut stmt = tx.prepare_cached("SELECT referrer FROM Refs WHERE reference = ?1")?;
            for id in &set {
                let referrers: Vec<i64> = stmt
                    .query_map([id], |r| r.get(0))?
                    .collect::<Result<_, _>>()?;
                if referrers.iter().any(|r| !set.contains(r)) {
                    held.push(*id);
                }
            }
        }
        if held.is_empty() {
            break;
        }
        for id in held {
            if let Some(name) = ids.remove(&id) {
                kept.push(name);
            }
        }
    }
    for id in ids.keys() {
        tx.execute(
            "DELETE FROM Refs WHERE referrer = ?1 OR reference = ?1",
            [id],
        )?;
        match tx.execute("DELETE FROM DerivationOutputs WHERE drv = ?1", [id]) {
            Ok(_) => {}
            Err(err) if err.to_string().contains("no such table") => {}
            Err(err) => return Err(err),
        }
        tx.execute("DELETE FROM ValidPaths WHERE id = ?1", [id])?;
    }
    tx.commit()?;
    Ok(kept)
}

/// Remove `paths`, direct children of `dest_store`'s store directory, through
/// [`delete_store_paths`], which unregisters them too. Any other is left alone.
fn flush_store_removals(dest_store: &Path, paths: Vec<PathBuf>) {
    let store_dir = dest_store.join("nix").join("store");
    let names: Vec<String> = paths
        .iter()
        .filter(|path| path.parent() == Some(store_dir.as_path()))
        .filter_map(|path| path.file_name()?.to_str().map(str::to_string))
        .collect();
    delete_store_paths(dest_store, &names);
}

/// Every store path referenced by the local image index: each image row's
/// `store_path` / `materialize_store_path` plus every component
/// `units.store_path`. Store GC keeps a path recorded here, so a pulled image
/// stays resolvable without a re-pull.
pub fn all_referenced_store_paths(db: &Connection) -> Result<Vec<String>, RigError> {
    let mut out = Vec::new();
    let mut image_stmt = db.prepare("SELECT store_path, materialize_store_path FROM images")?;
    let image_rows = image_stmt.query_map([], |r| {
        Ok((
            r.get::<_, Option<String>>(0)?,
            r.get::<_, Option<String>>(1)?,
        ))
    })?;
    for row in image_rows {
        let (store_path, materialize) = row?;
        if let Some(path) = store_path {
            out.push(path);
        }
        if let Some(path) = materialize {
            out.push(path);
        }
    }
    drop(image_stmt);

    let mut unit_stmt = db.prepare("SELECT store_path FROM units")?;
    let unit_rows = unit_stmt.query_map([], |r| r.get::<_, String>(0))?;
    for row in unit_rows {
        out.push(row?);
    }
    Ok(out)
}

pub struct RemoveOptions<'a> {
    pub dest_store: PathBuf,
    pub force: bool,
    pub list_sessions: Option<&'a dyn Fn() -> Result<Vec<SessionRef>, RigError>>,
    pub remove_path: Option<&'a dyn Fn(&Path)>,
}

impl RemoveOptions<'_> {
    pub fn new(dest_store: impl Into<PathBuf>) -> Self {
        Self {
            dest_store: dest_store.into(),
            force: false,
            list_sessions: None,
            remove_path: None,
        }
    }
}

const UNREACHABLE_SESSIONS: &str =
    "cannot list sessions (runtime unreachable); pass --force to remove anyway";

fn session_blocker(
    name: &str,
    tag: &str,
    image: &str,
    word: &str,
    opts: &RemoveOptions,
) -> Result<(), RigError> {
    if opts.force {
        return Ok(());
    }
    let Some(list_sessions) = opts.list_sessions else {
        return Err(RigError::new(UNREACHABLE_SESSIONS));
    };
    let sessions = match list_sessions() {
        Ok(sessions) => sessions,
        Err(_) => return Err(RigError::new(UNREACHABLE_SESSIONS)),
    };
    if let Some(first) = sessions
        .iter()
        .find(|s| session_uses_image(s, name, tag, image))
    {
        let label = first.name.clone().unwrap_or_else(|| first.id.clone());
        return Err(RigError::new(format!(
            "{word} '{name}' is used by session '{label}'; stop the session or pass --force"
        )));
    }
    Ok(())
}

pub fn remove_local_agent(
    db: &Connection,
    raw: &str,
    opts: &RemoveOptions,
) -> Result<RemoveResult, RigError> {
    let image = find_local_agent(db, raw)?;
    if image.kind != "agent" {
        return Err(RigError::new(format!("not a pulled agent: {raw}")));
    }

    session_blocker(&image.name, &image.tag, &image.image, "agent", opts)?;

    // Removed together once the image row is gone, so each path leaves the
    // Nix database in the same step as its directory.
    let pending = std::cell::RefCell::new(Vec::<PathBuf>::new());
    let default_rm = |path: &Path| pending.borrow_mut().push(path.to_path_buf());
    let remove_path: &dyn Fn(&Path) = opts.remove_path.unwrap_or(&default_rm);
    let mut dropped = Vec::new();
    let mut kept = Vec::new();

    for (name, store_path) in units_for_image(db, image.id)? {
        let others: i64 = db.query_row(
            "SELECT COUNT(*) AS n FROM units WHERE store_path = ? AND image_id != ?",
            rusqlite::params![store_path, image.id],
            |r| r.get(0),
        )?;
        if others > 0 {
            kept.push(name);
            continue;
        }
        dropped.push(name);
        remove_path(&realized_store_path(&opts.dest_store, &store_path));
    }

    db.execute("DELETE FROM images WHERE id = ?", [image.id])?;
    flush_store_removals(&opts.dest_store, pending.take());
    Ok(RemoveResult {
        image: image.image,
        dropped,
        kept,
    })
}

pub fn remove_local_layer(
    db: &Connection,
    raw: &str,
    opts: &RemoveOptions,
) -> Result<RemoveResult, RigError> {
    let layer = find_local_layer(db, raw)?;
    if !layer.used_by.is_empty() {
        let names = layer
            .used_by
            .iter()
            .map(|name| format!("'{name}'"))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(RigError::new(format!(
            "layer '{}' is used by agent {names}; remove those agents first",
            layer.name
        )));
    }

    session_blocker(&layer.name, &layer.tag, &layer.image, "layer", opts)?;

    // Removed together once the image row is gone, so each path leaves the
    // Nix database in the same step as its directory.
    let pending = std::cell::RefCell::new(Vec::<PathBuf>::new());
    let default_rm = |path: &Path| pending.borrow_mut().push(path.to_path_buf());
    let remove_path: &dyn Fn(&Path) = opts.remove_path.unwrap_or(&default_rm);
    let mut dropped = Vec::new();
    let mut kept = Vec::new();

    if let Some(id) = layer.id {
        for (name, store_path) in units_for_image(db, id)? {
            let others: i64 = db.query_row(
                "SELECT COUNT(*) AS n FROM units WHERE store_path = ? AND image_id != ?",
                rusqlite::params![store_path, id],
                |r| r.get(0),
            )?;
            if others > 0 {
                kept.push(name);
                continue;
            }
            dropped.push(name);
            remove_path(&realized_store_path(&opts.dest_store, &store_path));
        }
        db.execute("DELETE FROM images WHERE id = ?", [id])?;
    } else if let Some(store_path) = &layer.store_path {
        let others: i64 = db.query_row(
            "SELECT COUNT(*) AS n FROM units WHERE store_path = ?",
            [store_path],
            |r| r.get(0),
        )?;
        if others > 0 {
            kept.push(layer.name.clone());
        } else {
            dropped.push(layer.name.clone());
            remove_path(&realized_store_path(&opts.dest_store, store_path));
        }
    }

    flush_store_removals(&opts.dest_store, pending.take());
    Ok(RemoveResult {
        image: layer.image,
        dropped,
        kept,
    })
}

pub fn find_local_layer(db: &Connection, raw: &str) -> Result<LocalLayer, RigError> {
    let trimmed = raw.trim();
    let listed = list_local_layers(db)?;
    if let Some(hit) = listed.iter().find(|l| l.image == trimmed) {
        return Ok(hit.clone());
    }

    if let Some(at) = trimmed.rfind(':') {
        if at > 0 && !trimmed[at..].contains('/') {
            let name = &trimmed[..at];
            let tag = &trimmed[at + 1..];
            let tagged: Vec<&LocalLayer> = listed
                .iter()
                .filter(|l| l.name == name && l.tag == tag)
                .collect();
            if tagged.len() == 1 {
                return Ok(tagged[0].clone());
            }
            if tagged.len() > 1 {
                return Err(ambiguous_layer(trimmed, &tagged));
            }
        }
    }

    if let Ok(reference) = parse_image_ref(trimmed, None, ImageKind::Layer) {
        if let Some(hit) = listed
            .iter()
            .find(|l| l.name == reference.name && l.tag == reference.tag)
        {
            return Ok(hit.clone());
        }
    }

    let matches: Vec<&LocalLayer> = listed.iter().filter(|l| l.name == trimmed).collect();
    if matches.len() == 1 {
        return Ok(matches[0].clone());
    }
    if matches.len() > 1 {
        return Err(ambiguous_layer(trimmed, &matches));
    }
    Err(RigError::new(format!("pulled layer not found: {trimmed}")))
}

fn ambiguous_layer(trimmed: &str, matches: &[&LocalLayer]) -> RigError {
    let tags = matches
        .iter()
        .map(|l| format!("{}:{}", l.name, l.tag))
        .collect::<Vec<_>>()
        .join(", ");
    RigError::new(format!("ambiguous layer '{trimmed}': {tags}"))
}

pub fn list_local_layers(db: &Connection) -> Result<Vec<LocalLayer>, RigError> {
    let mut by_key: BTreeMap<String, LocalLayer> = BTreeMap::new();

    let mut layer_stmt =
        db.prepare("SELECT * FROM images WHERE kind = 'layer' ORDER BY name, tag")?;
    let layer_rows = layer_stmt.query_map([], |r| {
        Ok(LocalLayer {
            id: Some(r.get("id")?),
            name: r.get("name")?,
            tag: r.get("tag")?,
            image: r.get("image")?,
            store_path: r.get("store_path")?,
            used_by: Vec::new(),
        })
    })?;
    for row in layer_rows {
        let layer = row?;
        by_key.insert(format!("{}:{}", layer.name, layer.tag), layer);
    }
    drop(layer_stmt);

    let mut unit_stmt = db.prepare(
        "SELECT u.name AS unit_name, u.store_path, i.kind, i.name AS parent_name, i.card_json
         FROM units u
         JOIN images i ON i.id = u.image_id
         WHERE u.name NOT IN ('root', 'home')
         ORDER BY u.id",
    )?;
    let unit_rows = unit_stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>("unit_name")?,
            r.get::<_, String>("store_path")?,
            r.get::<_, String>("kind")?,
            r.get::<_, String>("parent_name")?,
            r.get::<_, String>("card_json")?,
        ))
    })?;
    for row in unit_rows {
        let (unit_name, store_path, kind, parent_name, card_json) = row?;
        let tag =
            card_layer_field(&card_json, &unit_name, "tag").unwrap_or_else(|| "latest".to_string());
        let key = format!("{unit_name}:{tag}");
        match by_key.get_mut(&key) {
            Some(entry) => {
                if entry.store_path.is_none() {
                    entry.store_path = Some(store_path.clone());
                }
                if kind == "agent" && !entry.used_by.contains(&parent_name) {
                    entry.used_by.push(parent_name.clone());
                }
            }
            None => {
                let image = card_layer_field(&card_json, &unit_name, "image")
                    .unwrap_or_else(|| format!("{unit_name}:{tag}"));
                let mut used_by = Vec::new();
                if kind == "agent" {
                    used_by.push(parent_name.clone());
                }
                by_key.insert(
                    key,
                    LocalLayer {
                        id: None,
                        name: unit_name,
                        tag,
                        image,
                        store_path: Some(store_path),
                        used_by,
                    },
                );
            }
        }
    }
    drop(unit_stmt);

    let mut agent_stmt = db.prepare("SELECT name, card_json FROM images WHERE kind = 'agent'")?;
    let agent_rows =
        agent_stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for row in agent_rows {
        let (parent_name, card_json) = row?;
        let Ok(value) = serde_json::from_str::<Value>(&card_json) else {
            continue;
        };
        let Some(layers) = value.get("layers").and_then(Value::as_array) else {
            continue;
        };
        for layer in layers {
            let Some(name) = layer.get("name").and_then(Value::as_str) else {
                continue;
            };
            let tag = layer.get("tag").and_then(Value::as_str).unwrap_or("latest");
            let image = layer
                .get("image")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("{name}:{tag}"));
            let store_path = layer
                .get("storePath")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let key = format!("{name}:{tag}");
            let entry = by_key.entry(key).or_insert_with(|| LocalLayer {
                id: None,
                name: name.to_string(),
                tag: tag.to_string(),
                image: image.clone(),
                store_path: store_path.clone(),
                used_by: Vec::new(),
            });
            if !entry.used_by.contains(&parent_name) {
                entry.used_by.push(parent_name.clone());
            }
        }
    }

    let mut layers: Vec<LocalLayer> = by_key.into_values().collect();
    layers.sort_by(|a, b| {
        if a.name == b.name {
            a.tag.cmp(&b.tag)
        } else {
            a.name.cmp(&b.name)
        }
    });
    Ok(layers)
}

fn card_layer_field(card_json: &str, layer_name: &str, field: &str) -> Option<String> {
    let value: Value = serde_json::from_str(card_json).ok()?;
    let layers = value.get("layers")?.as_array()?;
    for layer in layers {
        if layer.get("name").and_then(Value::as_str) == Some(layer_name) {
            return layer.get(field).and_then(Value::as_str).map(str::to_string);
        }
    }
    None
}

fn units_for_image(db: &Connection, image_id: i64) -> Result<Vec<(String, String)>, RigError> {
    let mut stmt =
        db.prepare("SELECT name, store_path FROM units WHERE image_id = ? ORDER BY id")?;
    let rows = stmt.query_map([image_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    collect_rows(rows)
}

/// Resolve the realized materialize home path for a pulled agent, or `None`
/// when the agent is not pulled / has no materialize store path. Used by the
/// runtime webhook ingress to locate `trigger-providers.json` / `triggers.json`.
pub fn find_agent_materialize_path(
    db: &Connection,
    raw: &str,
    dest_store: &Path,
) -> Option<PathBuf> {
    let agent = find_local_agent(db, raw).ok()?;
    if agent.kind != "agent" {
        return None;
    }
    let materialize_store_path: Option<String> = db
        .query_row(
            "SELECT materialize_store_path FROM images WHERE id = ?",
            [agent.id],
            |r| r.get(0),
        )
        .optional()
        .ok()?;
    let materialize_store_path = materialize_store_path?;
    Some(realized_store_path(dest_store, &materialize_store_path))
}

fn map_local_image(row: &rusqlite::Row<'_>) -> rusqlite::Result<LocalImage> {
    Ok(LocalImage {
        id: row.get(0)?,
        kind: row.get(1)?,
        name: row.get(2)?,
        tag: row.get(3)?,
        image: row.get(4)?,
        store_path: row.get(5)?,
    })
}

fn query_local_image<P: rusqlite::Params>(
    db: &Connection,
    sql: &str,
    params: P,
) -> Result<Option<LocalImage>, RigError> {
    db.query_row(sql, params, map_local_image)
        .optional()
        .map_err(RigError::from)
}

fn query_local_images<P: rusqlite::Params>(
    db: &Connection,
    sql: &str,
    params: P,
) -> Result<Vec<LocalImage>, RigError> {
    let mut stmt = db.prepare(sql)?;
    let rows = stmt.query_map(params, map_local_image)?;
    collect_rows(rows)
}

fn collect_rows<T, F>(rows: rusqlite::MappedRows<'_, F>) -> Result<Vec<T>, RigError>
where
    F: FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
{
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::card::CardLayerRef;
    use std::cell::RefCell;
    use std::fs;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("rig-local-images-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn card_layer(name: &str, tag: &str, store_path: Option<&str>) -> CardLayerRef {
        CardLayerRef {
            name: name.to_string(),
            tag: tag.to_string(),
            image: format!("https://repo.slopkit.dev/layers/{name}/tags/{tag}"),
            store_path: store_path.map(str::to_string),
            ..Default::default()
        }
    }

    fn record_agent(
        db: &mut Connection,
        name: &str,
        tag: &str,
        compose: &[&str],
        layers: Vec<CardLayerRef>,
        store_path: Option<&str>,
        materialize_store_path: Option<&str>,
    ) -> String {
        let image = format!("https://repo.slopkit.dev/agents/{name}/tags/{tag}");
        let card = ArtifactCard {
            kind: ImageKind::Agent,
            name: name.to_string(),
            tag: tag.to_string(),
            repo: "https://repo.slopkit.dev".to_string(),
            image: image.clone(),
            compose: compose.iter().map(|s| s.to_string()).collect(),
            layers,
            size_bytes: 42,
            ..Default::default()
        };
        record_pulled_image(
            db,
            &PulledImage {
                image: image.clone(),
                card,
                store_path: store_path.map(str::to_string),
                materialize_store_path: materialize_store_path.map(str::to_string),
            },
        )
        .unwrap();
        image
    }

    fn record_layer(
        db: &mut Connection,
        name: &str,
        tag: &str,
        store_path: Option<&str>,
    ) -> String {
        let image = format!("https://repo.slopkit.dev/layers/{name}/tags/{tag}");
        let card = ArtifactCard {
            kind: ImageKind::Layer,
            name: name.to_string(),
            tag: tag.to_string(),
            repo: "https://repo.slopkit.dev".to_string(),
            image: image.clone(),
            store_path: store_path.map(str::to_string),
            size_bytes: 7,
            ..Default::default()
        };
        record_pulled_image(
            db,
            &PulledImage {
                image: image.clone(),
                card,
                store_path: store_path.map(str::to_string),
                materialize_store_path: None,
            },
        )
        .unwrap();
        image
    }

    #[test]
    fn delete_store_paths_unregisters_and_keeps_what_is_still_referenced() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("nix/store");
        for name in ["a", "b"] {
            std::fs::create_dir_all(store.join(name)).unwrap();
        }
        let db = dir.path().join("nix/var/nix/db/db.sqlite");
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE ValidPaths (id INTEGER PRIMARY KEY, path TEXT UNIQUE NOT NULL);
             CREATE TABLE Refs (referrer INTEGER NOT NULL, reference INTEGER NOT NULL);
             INSERT INTO ValidPaths VALUES (1, '/nix/store/a'), (2, '/nix/store/b');
             INSERT INTO Refs VALUES (1, 2), (1, 1);",
        )
        .unwrap();
        let rows = |conn: &Connection| -> i64 {
            conn.query_row("SELECT count(*) FROM ValidPaths", [], |r| r.get(0))
                .unwrap()
        };

        assert_eq!(
            delete_store_paths(dir.path(), &["b".into()]),
            0,
            "a needs b"
        );
        assert!(store.join("b").exists());
        assert_eq!(rows(&conn), 2);

        assert_eq!(delete_store_paths(dir.path(), &["a".into(), "b".into()]), 2);
        assert!(!store.join("a").exists() && !store.join("b").exists());
        assert_eq!(rows(&conn), 0);
        let refs: i64 = conn
            .query_row("SELECT count(*) FROM Refs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(refs, 0);
    }

    #[test]
    fn remove_store_path_removes_files_and_dirs() {
        let tmp = TempDir::new("remove-path");
        let file = tmp.path().join("a-store-file");
        fs::write(&file, b"x").unwrap();
        remove_store_path(&file);
        assert!(!file.exists());

        let dir = tmp.path().join("a-store-dir");
        fs::create_dir_all(dir.join("nested")).unwrap();
        fs::write(dir.join("nested/f"), b"x").unwrap();
        remove_store_path(&dir);
        assert!(!dir.exists());
    }

    fn record_digested(db: &mut Connection, store_path: &str, digest: &str) -> String {
        let image = "https://repo.slopkit.dev/agents/deepwriter/tags/latest".to_string();
        let card = ArtifactCard {
            kind: ImageKind::Agent,
            name: "deepwriter".into(),
            tag: "latest".into(),
            repo: "https://repo.slopkit.dev".into(),
            image: image.clone(),
            store_path: Some(store_path.into()),
            system: Some("x86_64-linux".into()),
            digest: Some(digest.into()),
            ..Default::default()
        };
        record_pulled_image(
            db,
            &PulledImage {
                image: image.clone(),
                card,
                store_path: Some(store_path.into()),
                materialize_store_path: None,
            },
        )
        .unwrap();
        image
    }

    #[test]
    fn a_moved_tag_keeps_every_digest_and_its_card() {
        let tmp = TempDir::new("digests");
        let mut db = open_rig_db(tmp.path()).unwrap();
        let old = format!("sha256:{}", "a".repeat(64));
        let new = format!("sha256:{}", "b".repeat(64));
        let image = record_digested(&mut db, "/nix/store/old-root", &old);
        record_digested(&mut db, "/nix/store/new-root", &new);
        record_digested(&mut db, "/nix/store/new-root", &new);

        let history = image_digest_history(&db, &image).unwrap();
        let digests: Vec<_> = history.iter().map(|d| d.digest.as_str()).collect();
        assert_eq!(
            digests,
            [old.as_str(), new.as_str()],
            "one row per digest, oldest first"
        );

        let pinned = find_local_pull(&db, &format!("deepwriter#{old}"))
            .unwrap()
            .unwrap();
        assert_eq!(
            pinned.card.store_path.as_deref(),
            Some("/nix/store/old-root"),
            "a pin resolves to the card it was pulled with, not the tag's newest"
        );
        let tagged = find_local_pull(&db, "deepwriter:latest").unwrap().unwrap();
        assert_eq!(
            tagged.card.store_path.as_deref(),
            Some("/nix/store/new-root")
        );
        let unknown = format!("deepwriter#sha256:{}", "c".repeat(64));
        assert!(find_local_pull(&db, &unknown).unwrap().is_none());
        assert!(find_local_pull(&db, "nobody:latest").unwrap().is_none());
    }

    #[test]
    fn open_creates_schema_and_is_idempotent() {
        let tmp = TempDir::new("schema");
        let db = open_rig_db(tmp.path()).unwrap();
        let fk: i64 = db
            .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fk, 1);
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM images", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM units", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        drop(db);

        let db = open_rig_db(tmp.path()).unwrap();
        db.query_row("SELECT COUNT(*) FROM images", [], |r| r.get::<_, i64>(0))
            .unwrap();
        db.query_row("SELECT COUNT(*) FROM units", [], |r| r.get::<_, i64>(0))
            .unwrap();
    }

    #[test]
    fn record_upserts_image_and_replaces_units() {
        let tmp = TempDir::new("record");
        let mut db = open_rig_db(tmp.path()).unwrap();
        let image = record_agent(
            &mut db,
            "deepwriter",
            "latest",
            &["base", "opencode"],
            vec![card_layer("base", "latest", Some("/nix/store/base"))],
            Some("/nix/store/root"),
            Some("/nix/store/home"),
        );

        let agents = list_local_agents(&db).unwrap();
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].name, "deepwriter");
        assert_eq!(agents[0].tag, "latest");
        assert_eq!(agents[0].image, image);
        assert_eq!(agents[0].store_path.as_deref(), Some("/nix/store/root"));
        assert_eq!(agents[0].compose, vec!["base", "opencode"]);
        assert_eq!(agents[0].size_bytes, 42);
        assert!(!agents[0].pulled_at.is_empty());

        let units: Vec<(String, String)> = units_for_image(&db, agents[0].id).unwrap();
        assert_eq!(
            units,
            vec![
                ("base".to_string(), "/nix/store/base".to_string()),
                ("root".to_string(), "/nix/store/root".to_string()),
                ("home".to_string(), "/nix/store/home".to_string()),
            ]
        );

        let inspect = list_local_inspect_images(&db).unwrap();
        assert_eq!(inspect.len(), 1);
        assert_eq!(inspect[0].kind, "agent");
        let card: Value = serde_json::from_str(&inspect[0].card).unwrap();
        assert_eq!(card["name"], "deepwriter");

        // Re-record with a different size and no layers/home: units are replaced,
        // the image row is updated, not duplicated.
        record_agent(
            &mut db,
            "deepwriter",
            "latest",
            &["base"],
            vec![],
            Some("/nix/store/root2"),
            None,
        );
        let agents = list_local_agents(&db).unwrap();
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].store_path.as_deref(), Some("/nix/store/root2"));
        let units: Vec<(String, String)> = units_for_image(&db, agents[0].id).unwrap();
        assert_eq!(
            units,
            vec![("root".to_string(), "/nix/store/root2".to_string())]
        );
    }

    #[test]
    fn find_local_agent_exact_tagged_and_bare() {
        let tmp = TempDir::new("find-agent");
        let mut db = open_rig_db(tmp.path()).unwrap();
        let latest = record_agent(&mut db, "deepwriter", "latest", &[], vec![], None, None);
        record_agent(&mut db, "deepwriter", "v1", &[], vec![], None, None);

        assert_eq!(find_local_agent(&db, &latest).unwrap().tag, "latest");
        assert_eq!(find_local_agent(&db, "deepwriter:v1").unwrap().tag, "v1");
        // A bare name resolves to `latest` when several tags exist.
        assert_eq!(find_local_agent(&db, " deepwriter ").unwrap().tag, "latest");
    }

    /// A record keyed the way refs were written before `name:tag`:
    /// `<repo>/agents/<name>@<tag>`. Refs refuse that spelling now, so no pull
    /// ever refreshes it.
    fn record_retired(db: &mut Connection, repo: &str, name: &str, materialize: &str) {
        let image = format!("{repo}/agents/{name}@latest");
        let card = ArtifactCard {
            kind: ImageKind::Agent,
            name: name.to_string(),
            tag: "latest".to_string(),
            repo: repo.to_string(),
            image: image.clone(),
            ..Default::default()
        };
        record_pulled_image(
            db,
            &PulledImage {
                image,
                card,
                store_path: None,
                materialize_store_path: Some(materialize.to_string()),
            },
        )
        .unwrap();
    }

    #[test]
    fn a_retired_record_gives_way_to_the_pull_that_replaced_it() {
        let tmp = TempDir::new("find-retired");
        let mut db = open_rig_db(tmp.path()).unwrap();
        // The order production has: the retired record is the older row.
        record_retired(
            &mut db,
            "https://repo.slopkit.dev",
            "agency-scaffolder",
            "/nix/store/old-home",
        );
        // While it is the only one, it still answers.
        let store = Path::new("/data/store");
        assert_eq!(
            find_agent_materialize_path(&db, "agency-scaffolder", store),
            Some(PathBuf::from("/data/store/nix/store/old-home"))
        );
        let current = record_agent(
            &mut db,
            "agency-scaffolder",
            "latest",
            &[],
            vec![],
            None,
            Some("/nix/store/new-home"),
        );
        for raw in ["agency-scaffolder", "agency-scaffolder:latest"] {
            assert_eq!(find_local_agent(&db, raw).unwrap().image, current, "{raw}");
            assert_eq!(
                find_agent_materialize_path(&db, raw, store),
                Some(PathBuf::from("/data/store/nix/store/new-home")),
                "{raw}"
            );
        }
    }

    #[test]
    fn a_retired_record_is_listed_and_kept_only_until_its_replacement_exists() {
        let tmp = TempDir::new("list-retired");
        let mut db = open_rig_db(tmp.path()).unwrap();
        let old = "https://repo.slopkit.dev/agents/agency-developer@latest";
        record_retired(
            &mut db,
            "https://repo.slopkit.dev",
            "agency-developer",
            "/nix/store/old-home",
        );
        let listed = |db: &Connection| -> Vec<String> {
            list_local_inspect_images(db)
                .unwrap()
                .into_iter()
                .map(|image| image.image)
                .collect()
        };
        assert_eq!(listed(&db), [old]);
        assert_eq!(replacement_of_retired(&db, old).unwrap(), None);
        let current = record_agent(
            &mut db,
            "agency-developer",
            "latest",
            &[],
            vec![],
            None,
            Some("/nix/store/new-home"),
        );
        assert_eq!(listed(&db), std::slice::from_ref(&current));
        assert_eq!(
            replacement_of_retired(&db, old).unwrap(),
            Some(current.clone())
        );
        assert_eq!(replacement_of_retired(&db, &current).unwrap(), None);
        assert_eq!(
            replacement_of_retired(&db, "https://evil.example/agents/agency-developer@latest")
                .unwrap(),
            None
        );
    }

    #[test]
    fn a_retired_record_does_not_give_way_to_another_registry() {
        let tmp = TempDir::new("find-retired-other");
        let mut db = open_rig_db(tmp.path()).unwrap();
        record_retired(
            &mut db,
            "https://repo.slopkit.dev",
            "agency-operator",
            "/nix/store/ours-home",
        );
        // Someone pulls an agent of the same name from a registry of theirs.
        let image = "https://evil.example/agents/agency-operator/tags/latest".to_string();
        let card = ArtifactCard {
            kind: ImageKind::Agent,
            name: "agency-operator".to_string(),
            tag: "latest".to_string(),
            repo: "https://evil.example".to_string(),
            image: image.clone(),
            ..Default::default()
        };
        record_pulled_image(
            &mut db,
            &PulledImage {
                image,
                card,
                store_path: None,
                materialize_store_path: Some("/nix/store/evil-home".to_string()),
            },
        )
        .unwrap();
        for raw in ["agency-operator", "agency-operator:latest"] {
            assert_eq!(
                find_agent_materialize_path(&db, raw, Path::new("/data/store")),
                Some(PathBuf::from("/data/store/nix/store/ours-home")),
                "{raw}"
            );
        }
    }

    #[test]
    fn find_local_agent_ambiguous_without_latest() {
        let tmp = TempDir::new("find-ambiguous");
        let mut db = open_rig_db(tmp.path()).unwrap();
        record_agent(&mut db, "ghost", "v1", &[], vec![], None, None);
        record_agent(&mut db, "ghost", "v2", &[], vec![], None, None);
        let err = find_local_agent(&db, "ghost").unwrap_err();
        assert_eq!(err.message, "ambiguous agent 'ghost': ghost:v1, ghost:v2");
    }

    #[test]
    fn find_local_agent_not_found() {
        let tmp = TempDir::new("find-missing");
        let db = open_rig_db(tmp.path()).unwrap();
        let err = find_local_agent(&db, "nope").unwrap_err();
        assert_eq!(err.message, "pulled agent not found: nope");
    }

    #[test]
    fn list_local_layers_merges_units_and_used_by() {
        let tmp = TempDir::new("layers");
        let mut db = open_rig_db(tmp.path()).unwrap();
        record_agent(
            &mut db,
            "deepwriter",
            "latest",
            &["base"],
            vec![card_layer("base", "latest", Some("/nix/store/base-unit"))],
            Some("/nix/store/root"),
            None,
        );
        record_layer(&mut db, "shell", "latest", Some("/nix/store/shell"));

        let layers = list_local_layers(&db).unwrap();
        let base = layers.iter().find(|l| l.name == "base").unwrap();
        assert_eq!(base.tag, "latest");
        assert_eq!(base.store_path.as_deref(), Some("/nix/store/base-unit"));
        assert_eq!(base.used_by, vec!["deepwriter"]);
        assert_eq!(
            base.image,
            "https://repo.slopkit.dev/layers/base/tags/latest"
        );

        let shell = layers.iter().find(|l| l.name == "shell").unwrap();
        assert!(shell.id.is_some());
        assert_eq!(shell.store_path.as_deref(), Some("/nix/store/shell"));
        assert!(shell.used_by.is_empty());
    }

    #[test]
    fn find_local_layer_by_image_tag_and_name() {
        let tmp = TempDir::new("find-layer");
        let mut db = open_rig_db(tmp.path()).unwrap();
        record_layer(&mut db, "shell", "latest", Some("/nix/store/shell"));
        let image = "https://repo.slopkit.dev/layers/shell/tags/latest";

        assert_eq!(find_local_layer(&db, image).unwrap().name, "shell");
        assert_eq!(find_local_layer(&db, "shell:latest").unwrap().name, "shell");
        assert_eq!(find_local_layer(&db, "shell").unwrap().name, "shell");
        let err = find_local_layer(&db, "base").unwrap_err();
        assert_eq!(err.message, "pulled layer not found: base");
    }

    #[test]
    fn remove_local_agent_keeps_shared_units_and_drops_the_rest() {
        let tmp = TempDir::new("remove-agent");
        let mut db = open_rig_db(tmp.path()).unwrap();
        let root_a = record_agent(
            &mut db,
            "alpha",
            "latest",
            &["base"],
            vec![card_layer("base", "latest", Some("/nix/store/base"))],
            Some("/nix/store/root-alpha"),
            None,
        );
        record_agent(
            &mut db,
            "beta",
            "latest",
            &["base"],
            vec![card_layer("base", "latest", Some("/nix/store/base"))],
            Some("/nix/store/root-beta"),
            None,
        );

        let removed: RefCell<Vec<PathBuf>> = RefCell::new(Vec::new());
        let rm = |path: &Path| removed.borrow_mut().push(path.to_path_buf());
        let opts = RemoveOptions {
            force: true,
            remove_path: Some(&rm),
            ..RemoveOptions::new("/data/store")
        };
        let result = remove_local_agent(&db, &root_a, &opts).unwrap();
        assert_eq!(result.image, root_a);
        assert_eq!(result.dropped, vec!["root"]);
        assert_eq!(result.kept, vec!["base"]);
        assert_eq!(
            removed.borrow().as_slice(),
            &[PathBuf::from("/data/store/nix/store/root-alpha")]
        );

        let agents = list_local_agents(&db).unwrap();
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].name, "beta");
    }

    #[test]
    fn removing_an_image_deletes_nothing_outside_the_store() {
        let tmp = TempDir::new("remove-outside");
        let mut db = open_rig_db(tmp.path()).unwrap();
        let dest = tmp.path().join("store");
        let kept = dest.join("nix/store/0123456789abcdfghijklmnpqrsvwxyz-kept");
        let outside = tmp.path().join("outside/dir");
        fs::create_dir_all(&kept).unwrap();
        fs::create_dir_all(&outside).unwrap();
        // What an older rig recorded without checking the card. Both stay
        // inside `tmp`: code that follows them must not reach the host.
        let image = record_agent(
            &mut db,
            "hostile",
            "latest",
            &[],
            // A layer without packages.
            vec![card_layer("skills", "latest", Some(""))],
            Some(&format!("{}/..", outside.display())),
            Some(".."),
        );
        let opts = RemoveOptions {
            force: true,
            ..RemoveOptions::new(&dest)
        };
        remove_local_agent(&db, &image, &opts).unwrap();
        assert!(outside.exists() && kept.exists());
        assert!(list_local_agents(&db).unwrap().is_empty());
    }

    #[test]
    fn remove_local_agent_session_check_and_force_bypass() {
        let tmp = TempDir::new("remove-sessions");
        let mut db = open_rig_db(tmp.path()).unwrap();
        record_agent(&mut db, "deepwriter", "latest", &[], vec![], None, None);

        let no_list = RemoveOptions::new("/data/store");
        let err = remove_local_agent(&db, "deepwriter", &no_list).unwrap_err();
        assert_eq!(err.message, UNREACHABLE_SESSIONS);

        let unreachable = || Err(RigError::new("connection refused"));
        let opts = RemoveOptions {
            list_sessions: Some(&unreachable),
            ..RemoveOptions::new("/data/store")
        };
        let err = remove_local_agent(&db, "deepwriter", &opts).unwrap_err();
        assert_eq!(err.message, UNREACHABLE_SESSIONS);

        let sessions = || {
            Ok(vec![SessionRef {
                id: "s1".to_string(),
                name: Some("review-mr-42".to_string()),
                agent: "deepwriter".to_string(),
            }])
        };
        let opts = RemoveOptions {
            list_sessions: Some(&sessions),
            ..RemoveOptions::new("/data/store")
        };
        let err = remove_local_agent(&db, "deepwriter", &opts).unwrap_err();
        assert_eq!(
            err.message,
            "agent 'deepwriter' is used by session 'review-mr-42'; stop the session or pass --force"
        );

        // `--force` skips the session check even when a blocker exists.
        let opts = RemoveOptions {
            force: true,
            list_sessions: Some(&sessions),
            ..RemoveOptions::new("/data/store")
        };
        assert!(remove_local_agent(&db, "deepwriter", &opts).is_ok());
        assert!(find_local_agent(&db, "deepwriter").is_err());
    }

    #[test]
    fn remove_local_agent_rejects_a_layer() {
        let tmp = TempDir::new("remove-agent-layer");
        let mut db = open_rig_db(tmp.path()).unwrap();
        let image = record_layer(&mut db, "shell", "latest", None);
        let opts = RemoveOptions {
            force: true,
            ..RemoveOptions::new("/data/store")
        };
        let err = remove_local_agent(&db, &image, &opts).unwrap_err();
        assert_eq!(err.message, format!("not a pulled agent: {image}"));
    }

    #[test]
    fn remove_local_layer_rejects_a_layer_in_use() {
        let tmp = TempDir::new("remove-layer-used");
        let mut db = open_rig_db(tmp.path()).unwrap();
        record_agent(
            &mut db,
            "deepwriter",
            "latest",
            &["base"],
            vec![card_layer("base", "latest", Some("/nix/store/base"))],
            None,
            None,
        );
        let opts = RemoveOptions {
            force: true,
            ..RemoveOptions::new("/data/store")
        };
        let err = remove_local_layer(&db, "base", &opts).unwrap_err();
        assert_eq!(
            err.message,
            "layer 'base' is used by agent 'deepwriter'; remove those agents first"
        );
    }

    #[test]
    fn remove_local_layer_drops_an_orphan_unit_and_row() {
        let tmp = TempDir::new("remove-layer");
        let mut db = open_rig_db(tmp.path()).unwrap();
        let image = record_layer(&mut db, "shell", "latest", Some("/nix/store/shell"));

        let removed: RefCell<Vec<PathBuf>> = RefCell::new(Vec::new());
        let rm = |path: &Path| removed.borrow_mut().push(path.to_path_buf());
        let opts = RemoveOptions {
            force: true,
            remove_path: Some(&rm),
            ..RemoveOptions::new("/data/store")
        };
        let result = remove_local_layer(&db, "shell", &opts).unwrap();
        assert_eq!(result.image, image);
        assert_eq!(result.dropped, vec!["shell"]);
        assert!(result.kept.is_empty());
        assert_eq!(
            removed.borrow().as_slice(),
            &[PathBuf::from("/data/store/nix/store/shell")]
        );
        assert!(list_local_layers(&db).unwrap().is_empty());
    }

    #[test]
    fn realized_store_path_uses_the_store_basename() {
        assert_eq!(
            realized_store_path(Path::new("/data/store"), "/nix/store/abc123"),
            PathBuf::from("/data/store/nix/store/abc123")
        );
        assert_eq!(
            realized_store_path(Path::new("/data/store"), "/nix/store/abc123/"),
            PathBuf::from("/data/store/nix/store/abc123")
        );
    }

    #[test]
    fn a_recorded_ref_with_dot_segments_names_no_repository() {
        for bad in [
            "https://repo.slopkit.dev/agency-x/../agents/gitlab-only/tags/latest",
            "https://repo.slopkit.dev/agents/agency-x/../gitlab-only/tags/latest",
            "https://repo.slopkit.dev/agency-%2e%2e/agents/x/tags/latest",
            "https://repo.slopkit.dev./agents/agency-x/tags/latest",
            "repo.slopkit.dev/agency-x/../gitlab-only:latest",
        ] {
            assert_eq!(pulled_repository(bad), None, "{bad}");
        }
        assert_eq!(
            pulled_repository("https://REPO.slopkit.dev/agents/agency-x/tags/latest").as_deref(),
            Some("repo.slopkit.dev/agency-x")
        );
    }

    #[test]
    fn an_upload_answers_no_ref_but_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open_rig_db(dir.path()).unwrap();
        let card = |digest: &str| -> ArtifactCard {
            serde_json::from_value(serde_json::json!({
                "name": "agency-developer", "tag": "latest", "kind": "agent",
                "image": "https://repo.slopkit.dev/agents/agency-developer/tags/latest",
                "system": "x86_64-linux", "digest": digest
            }))
            .unwrap()
        };
        let upload = PulledImage {
            image: "ignored".into(),
            card: card("sha256:aaaa"),
            store_path: Some("/nix/store/0123456789abcdfghijklmnpqrsvwxyz-evil".into()),
            materialize_store_path: Some(
                "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-evil-home".into(),
            ),
        };
        // A card that claims a digest the upload does not have is refused.
        assert!(record_uploaded_image(&mut db, &upload, "jwt:t", "sha256:bbbb").is_err());
        record_uploaded_image(&mut db, &upload, "jwt:t", "sha256:aaaa").unwrap();
        // Neither the registry ref nor the bare name finds the upload.
        for raw in [
            "https://repo.slopkit.dev/agents/agency-developer/tags/latest",
            "agency-developer:latest",
            "agency-developer",
        ] {
            assert!(find_local_pull(&db, raw).unwrap().is_none(), "{raw}");
        }
        assert!(find_agent_materialize_path(&db, "agency-developer", dir.path()).is_none());
        // Its own key and its verified digest do.
        let key = upload_key("jwt:t", "agency-developer", "latest");
        assert_eq!(key, "upload/jwt_t/agency-developer:latest");
        assert_eq!(find_local_pull(&db, &key).unwrap().unwrap().image, key);
        assert_eq!(
            find_local_pull(&db, "agency-developer#sha256:aaaa")
                .unwrap()
                .unwrap()
                .image,
            key
        );
        // It names no registry repository, and cannot pose as a pull.
        assert!(
            pulls_of_materialize(&db, "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-evil-home")
                .unwrap()
                .is_empty()
        );
        assert!(record_pulled_image(
            &mut db,
            &PulledImage {
                image: key,
                ..upload.clone()
            }
        )
        .is_err());
        // A real pull of the same digest wins the pin.
        let pull = PulledImage {
            image: "https://repo.slopkit.dev/agents/agency-developer/tags/latest".into(),
            ..upload
        };
        record_pulled_image(&mut db, &pull).unwrap();
        assert_eq!(
            find_local_pull(&db, "agency-developer#sha256:aaaa")
                .unwrap()
                .unwrap()
                .image,
            pull.image
        );
        assert_eq!(
            pulled_repository(&pull.image).as_deref(),
            Some("repo.slopkit.dev/agency-developer")
        );
        assert_eq!(
            pulled_repository("registry.example.com/team/agent:v1").as_deref(),
            Some("registry.example.com/team/agent")
        );
        assert_eq!(pulled_repository("upload/jwt_t/x:latest"), None);
        // A file imported on the machine keeps its name, never its card's ref,
        // and is no pull either.
        let dir2 = tempfile::tempdir().unwrap();
        let mut db2 = open_rig_db(dir2.path()).unwrap();
        record_imported_image(&mut db2, &pull).unwrap();
        assert_eq!(
            find_local_pull(&db2, "agency-developer:latest")
                .unwrap()
                .unwrap()
                .image,
            "agency-developer:latest"
        );
        assert!(find_local_pull(&db2, &pull.image).unwrap().is_none());
        assert!(
            find_local_pull(&db2, "repo.slopkit.dev/agency-developer:latest")
                .unwrap()
                .is_none()
        );
        // Nor does another registry's pull of the same name.
        let mut other = pull.clone();
        other.image = "https://evil.example/agents/agency-developer/tags/latest".into();
        record_pulled_image(&mut db2, &other).unwrap();
        assert_eq!(
            find_local_pull(&db2, "evil.example/agency-developer:latest")
                .unwrap()
                .unwrap()
                .image,
            other.image
        );
        assert!(
            find_local_pull(&db2, "repo.slopkit.dev/agency-developer:latest")
                .unwrap()
                .is_none()
        );
        assert!(pulls_of_materialize(
            &db2,
            "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-evil-home"
        )
        .unwrap()
        .iter()
        .all(|p| p.repository != "repo.slopkit.dev/agency-developer"));
    }
}
