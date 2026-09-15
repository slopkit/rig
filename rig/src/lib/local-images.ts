/**
 * Local pulled-image index in `$RIG_DATA_DIR/rigdb.sqlite`.
 */
import { Database } from "bun:sqlite";
import { chmodSync, existsSync, lstatSync, mkdirSync, readdirSync, rmSync } from "node:fs";
import { basename, join } from "node:path";
import { parseImageRef } from "./image-ref.ts";
import type { PullResult } from "./pull-image.ts";

export function rigDbPath(dataDir: string): string {
  return join(dataDir, "rigdb.sqlite");
}

export function openRigDb(dataDir: string): Database {
  mkdirSync(dataDir, { recursive: true });
  const db = new Database(rigDbPath(dataDir));
  db.exec("PRAGMA foreign_keys = ON");
  db.exec(`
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
  `);
  return db;
}

export type LocalAgent = {
  id: number;
  name: string;
  tag: string;
  repo: string;
  image: string;
  storePath: string | null;
  compose: string[];
  sizeBytes: number;
  pulledAt: string;
};

export type LocalImage = {
  id: number;
  kind: string;
  name: string;
  tag: string;
  image: string;
  storePath: string | null;
};

export type LocalInspectImage = LocalImage & {
  card: string;
};

type ImageRow = {
  id: number;
  kind: string;
  name: string;
  tag: string;
  repo: string;
  image: string;
  card_json: string;
  store_path: string | null;
  size_bytes: number;
  pulled_at: string;
};

export function listLocalInspectImages(db: Database): LocalInspectImage[] {
  const rows = db
    .query("SELECT id, kind, name, tag, image, store_path, card_json FROM images ORDER BY name, tag")
    .all() as (ImageRow & { card_json: string })[];
  return rows.map((row) => ({
    id: row.id,
    kind: row.kind,
    name: row.name,
    tag: row.tag,
    image: row.image,
    storePath: row.store_path,
    card: row.card_json,
  }));
}

type UnitRow = { name: string; store_path: string };

function unitsFromPull(pulled: PullResult): { name: string; storePath: string }[] {
  const units: { name: string; storePath: string }[] = [];
  if ((pulled.card.kind ?? "agent") === "layer") {
    if (pulled.storePath) units.push({ name: pulled.card.name, storePath: pulled.storePath });
    return units;
  }
  for (const layer of pulled.card.layers ?? []) {
    if (layer.storePath) units.push({ name: layer.name, storePath: layer.storePath });
  }
  if (pulled.storePath) units.push({ name: "root", storePath: pulled.storePath });
  if (pulled.materializeStorePath) {
    units.push({ name: "home", storePath: pulled.materializeStorePath });
  }
  return units;
}

export function recordPulledImage(db: Database, pulled: PullResult): void {
  const card = pulled.card;
  const insert = db.transaction(() => {
    db.run(
      `INSERT INTO images (
         kind, name, tag, repo, image, card_json, store_path,
         materialize_store_path, size_bytes, pulled_at
       ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
       ON CONFLICT(image) DO UPDATE SET
         kind = excluded.kind,
         name = excluded.name,
         tag = excluded.tag,
         repo = excluded.repo,
         card_json = excluded.card_json,
         store_path = excluded.store_path,
         materialize_store_path = excluded.materialize_store_path,
         size_bytes = excluded.size_bytes,
         pulled_at = excluded.pulled_at`,
      [
        card.kind ?? "agent",
        card.name,
        card.tag ?? "latest",
        card.repo ?? "",
        pulled.image,
        JSON.stringify(card),
        pulled.storePath ?? null,
        pulled.materializeStorePath ?? null,
        card.sizeBytes ?? 0,
        new Date().toISOString(),
      ],
    );
    const row = db.query("SELECT id FROM images WHERE image = ?").get(pulled.image) as {
      id: number;
    };
    db.run("DELETE FROM units WHERE image_id = ?", [row.id]);
    const add = db.query(
      "INSERT INTO units (image_id, name, store_path) VALUES (?, ?, ?)",
    );
    for (const unit of unitsFromPull(pulled)) {
      add.run(row.id, unit.name, unit.storePath);
    }
  });
  insert();
}

export function listLocalAgents(db: Database): LocalAgent[] {
  const rows = db
    .query("SELECT * FROM images WHERE kind = 'agent' ORDER BY name, tag")
    .all() as ImageRow[];
  return rows.map((row) => {
    let compose: string[] = [];
    try {
      const card = JSON.parse(row.card_json) as { stack?: string[]; compose?: string[] };
      compose = card.compose ?? card.stack ?? [];
    } catch {
      /* card_json is ours */
    }
    return {
      id: row.id,
      name: row.name,
      tag: row.tag,
      repo: row.repo,
      image: row.image,
      storePath: row.store_path,
      compose,
      sizeBytes: row.size_bytes,
      pulledAt: row.pulled_at,
    };
  });
}

export function findLocalAgent(db: Database, raw: string): LocalImage {
  const trimmed = raw.trim();
  const byImage = db
    .query("SELECT id, kind, name, tag, image, store_path FROM images WHERE image = ?")
    .get(trimmed) as (LocalImage & { store_path: string | null }) | null;
  if (byImage) return rowToLocal(byImage);

  const at = trimmed.lastIndexOf("@");
  if (at > 0 && !trimmed.slice(at).includes("/")) {
    const name = trimmed.slice(0, at);
    const tag = trimmed.slice(at + 1);
    const tagged = db
      .query(
        `SELECT id, kind, name, tag, image, store_path FROM images
         WHERE kind = 'agent' AND name = ? AND tag = ?`,
      )
      .get(name, tag) as (LocalImage & { store_path: string | null }) | null;
    if (tagged) return rowToLocal(tagged);
  }

  try {
    const ref = parseImageRef(trimmed, undefined, "agent");
    const hit = db
      .query(
        `SELECT id, kind, name, tag, image, store_path FROM images
         WHERE kind = 'agent' AND name = ? AND tag = ?`,
      )
      .get(ref.name, ref.tag) as (LocalImage & { store_path: string | null }) | null;
    if (hit) return rowToLocal(hit);
  } catch {
    /* bare name or missing repo */
  }

  const matches = db
    .query(
      `SELECT id, kind, name, tag, image, store_path FROM images
       WHERE kind = 'agent' AND name = ? ORDER BY tag`,
    )
    .all(trimmed) as (LocalImage & { store_path: string | null })[];
  if (matches.length === 1) return rowToLocal(matches[0]!);
  if (matches.length > 1) {
    const latest = matches.find((m) => m.tag === "latest");
    if (latest) return rowToLocal(latest);
    const tags = matches.map((m) => `${m.name}@${m.tag}`).join(", ");
    throw new Error(`ambiguous agent '${trimmed}': ${tags}`);
  }
  throw new Error(`pulled agent not found: ${trimmed}`);
}

function rowToLocal(row: LocalImage & { store_path?: string | null }): LocalImage {
  return {
    id: row.id,
    kind: row.kind,
    name: row.name,
    tag: row.tag,
    image: row.image,
    storePath: row.storePath ?? row.store_path ?? null,
  };
}

export function sessionUsesImage(
  session: { agent: string },
  image: { name: string; tag: string; image: string },
): boolean {
  const agent = session.agent.trim();
  if (
    agent === image.image ||
    agent === image.name ||
    agent === `${image.name}@${image.tag}`
  ) {
    return true;
  }
  try {
    const ref = parseImageRef(agent, undefined, "agent");
    return ref.kind === "agent" && ref.name === image.name && ref.tag === image.tag;
  } catch {
    return false;
  }
}

export function realizedStorePath(destStore: string, storePath: string): string {
  return join(destStore, "nix", "store", basename(storePath));
}

/**
 * Resolve the realized materialize home path for a pulled agent, or null when
 * the agent is not pulled / has no materialize store path. Used by the runtime
 * webhook ingress to locate `trigger-providers.json` / `triggers.json` without
 * auto-pulling (404 until `rig pull`). `destStore` is the runtime store root.
 */
export function findAgentMaterializePath(
  db: Database,
  raw: string,
  destStore: string,
): string | null {
  try {
    const agent = findLocalAgent(db, raw);
    if (agent.kind !== "agent") return null;
    const row = db
      .query("SELECT materialize_store_path FROM images WHERE id = ?")
      .get(agent.id) as { materialize_store_path: string | null } | null;
    const mat = row?.materialize_store_path;
    if (!mat) return null;
    return realizedStorePath(destStore, mat);
  } catch {
    return null;
  }
}

/** Nix dest-store paths are 0555; chmod then rm so `rig agent remove --force` can GC. */
export function removeStorePath(path: string): void {
  if (!existsSync(path)) return;
  chmodTreeWritable(path);
  rmSync(path, { recursive: true, force: true });
}

function chmodTreeWritable(path: string): void {
  try {
    chmodSync(path, 0o755);
  } catch {
    return;
  }
  try {
    if (!lstatSync(path).isDirectory()) return;
  } catch {
    return;
  }
  for (const name of readdirSync(path)) {
    chmodTreeWritable(join(path, name));
  }
}

export type RemoveLocalAgentOpts = {
  destStore: string;
  force?: boolean;
  listSessions?: () => Promise<Array<{ id: string; name?: string; agent: string }>>;
  removePath?: (path: string) => void;
};

export type RemoveLocalAgentResult = {
  image: string;
  dropped: string[];
  kept: string[];
};

export type LocalLayer = {
  id: number | null;
  name: string;
  tag: string;
  image: string;
  storePath: string | null;
  usedBy: string[];
};

type LayerCardBits = {
  layers?: { name: string; tag?: string; image?: string; storePath?: string }[];
};

function layerTagFromCard(cardJson: string, layerName: string): string | null {
  try {
    const card = JSON.parse(cardJson) as LayerCardBits;
    return card.layers?.find((l) => l.name === layerName)?.tag ?? null;
  } catch {
    return null;
  }
}

function layerImageFromCard(cardJson: string, layerName: string): string | null {
  try {
    const card = JSON.parse(cardJson) as LayerCardBits;
    return card.layers?.find((l) => l.name === layerName)?.image ?? null;
  } catch {
    return null;
  }
}

export function listLocalLayers(db: Database): LocalLayer[] {
  const byKey = new Map<string, LocalLayer>();
  const layerRows = db
    .query("SELECT * FROM images WHERE kind = 'layer' ORDER BY name, tag")
    .all() as ImageRow[];
  for (const row of layerRows) {
    const key = `${row.name}@${row.tag}`;
    byKey.set(key, {
      id: row.id,
      name: row.name,
      tag: row.tag,
      image: row.image,
      storePath: row.store_path,
      usedBy: [],
    });
  }

  const unitRows = db
    .query(
      `SELECT u.name AS unit_name, u.store_path, i.kind, i.name AS parent_name, i.card_json
       FROM units u
       JOIN images i ON i.id = u.image_id
       WHERE u.name NOT IN ('root', 'home')
       ORDER BY u.id`,
    )
    .all() as {
    unit_name: string;
    store_path: string;
    kind: string;
    parent_name: string;
    card_json: string;
  }[];

  for (const unit of unitRows) {
    const tag = layerTagFromCard(unit.card_json, unit.unit_name) ?? "latest";
    const key = `${unit.unit_name}@${tag}`;
    let entry = byKey.get(key);
    if (!entry) {
      entry = {
        id: null,
        name: unit.unit_name,
        tag,
        image: layerImageFromCard(unit.card_json, unit.unit_name) ?? `${unit.unit_name}@${tag}`,
        storePath: unit.store_path,
        usedBy: [],
      };
      byKey.set(key, entry);
    } else if (!entry.storePath) {
      entry.storePath = unit.store_path;
    }
    if (unit.kind === "agent" && !entry.usedBy.includes(unit.parent_name)) {
      entry.usedBy.push(unit.parent_name);
    }
  }

  const agentRows = db
    .query("SELECT name, card_json FROM images WHERE kind = 'agent'")
    .all() as { name: string; card_json: string }[];
  for (const row of agentRows) {
    let card: LayerCardBits;
    try {
      card = JSON.parse(row.card_json) as LayerCardBits;
    } catch {
      continue;
    }
    for (const layer of card.layers ?? []) {
      const tag = layer.tag ?? "latest";
      const key = `${layer.name}@${tag}`;
      let entry = byKey.get(key);
      if (!entry) {
        entry = {
          id: null,
          name: layer.name,
          tag,
          image: layer.image || `${layer.name}@${tag}`,
          storePath: layer.storePath || null,
          usedBy: [],
        };
        byKey.set(key, entry);
      }
      if (!entry.usedBy.includes(row.name)) entry.usedBy.push(row.name);
    }
  }

  return [...byKey.values()].sort((a, b) =>
    a.name === b.name ? a.tag.localeCompare(b.tag) : a.name.localeCompare(b.name),
  );
}

export function findLocalLayer(db: Database, raw: string): LocalLayer {
  const trimmed = raw.trim();
  const listed = listLocalLayers(db);
  const byImage = listed.find((l) => l.image === trimmed);
  if (byImage) return byImage;

  const at = trimmed.lastIndexOf("@");
  if (at > 0 && !trimmed.slice(at).includes("/")) {
    const name = trimmed.slice(0, at);
    const tag = trimmed.slice(at + 1);
    const tagged = listed.filter((l) => l.name === name && l.tag === tag);
    if (tagged.length === 1) return tagged[0]!;
    if (tagged.length > 1) {
      throw new Error(
        `ambiguous layer '${trimmed}': ${tagged.map((l) => `${l.name}@${l.tag}`).join(", ")}`,
      );
    }
  }

  try {
    const ref = parseImageRef(trimmed, undefined, "layer");
    const hit = listed.find((l) => l.name === ref.name && l.tag === ref.tag);
    if (hit) return hit;
  } catch {
    /* bare name */
  }

  const matches = listed.filter((l) => l.name === trimmed);
  if (matches.length === 1) return matches[0]!;
  if (matches.length > 1) {
    const tags = matches.map((m) => `${m.name}@${m.tag}`).join(", ");
    throw new Error(`ambiguous layer '${trimmed}': ${tags}`);
  }
  throw new Error(`pulled layer not found: ${trimmed}`);
}

export type RemoveLocalLayerOpts = RemoveLocalAgentOpts;

export type RemoveLocalLayerResult = RemoveLocalAgentResult;

export async function removeLocalLayer(
  db: Database,
  raw: string,
  opts: RemoveLocalLayerOpts,
): Promise<RemoveLocalLayerResult> {
  const layer = findLocalLayer(db, raw);
  if (layer.usedBy.length > 0) {
    throw new Error(
      `layer '${layer.name}' is used by agent ${layer.usedBy.map((n) => `'${n}'`).join(", ")}; remove those agents first`,
    );
  }

  if (!opts.force) {
    if (!opts.listSessions) {
      throw new Error(
        "cannot list sessions (runtime unreachable); pass --force to remove anyway",
      );
    }
    let sessions: Array<{ id: string; name?: string; agent: string }>;
    try {
      sessions = await opts.listSessions();
    } catch {
      throw new Error(
        "cannot list sessions (runtime unreachable); pass --force to remove anyway",
      );
    }
    const blockers = sessions.filter((s) => sessionUsesImage(s, layer));
    if (blockers.length > 0) {
      const first = blockers[0]!;
      const label = first.name ?? first.id;
      throw new Error(
        `layer '${layer.name}' is used by session '${label}'; stop the session or pass --force`,
      );
    }
  }

  const rm = opts.removePath ?? removeStorePath;
  const dropped: string[] = [];
  const kept: string[] = [];

  if (layer.id != null) {
    const units = db
      .query("SELECT name, store_path FROM units WHERE image_id = ? ORDER BY id")
      .all(layer.id) as UnitRow[];
    for (const unit of units) {
      const others = db
        .query(
          "SELECT COUNT(*) AS n FROM units WHERE store_path = ? AND image_id != ?",
        )
        .get(unit.store_path, layer.id) as { n: number };
      if (others.n > 0) {
        kept.push(unit.name);
        continue;
      }
      dropped.push(unit.name);
      rm(realizedStorePath(opts.destStore, unit.store_path));
    }
    db.run("DELETE FROM images WHERE id = ?", [layer.id]);
  } else if (layer.storePath) {
    const others = db
      .query("SELECT COUNT(*) AS n FROM units WHERE store_path = ?")
      .get(layer.storePath) as { n: number };
    if (others.n > 0) {
      kept.push(layer.name);
    } else {
      dropped.push(layer.name);
      rm(realizedStorePath(opts.destStore, layer.storePath));
    }
  }

  return { image: layer.image, dropped, kept };
}

export async function removeLocalAgent(
  db: Database,
  raw: string,
  opts: RemoveLocalAgentOpts,
): Promise<RemoveLocalAgentResult> {
  const image = findLocalAgent(db, raw);
  if (image.kind !== "agent") {
    throw new Error(`not a pulled agent: ${raw}`);
  }

  if (!opts.force) {
    if (!opts.listSessions) {
      throw new Error(
        "cannot list sessions (runtime unreachable); pass --force to remove anyway",
      );
    }
    let sessions: Array<{ id: string; name?: string; agent: string }>;
    try {
      sessions = await opts.listSessions();
    } catch {
      throw new Error(
        "cannot list sessions (runtime unreachable); pass --force to remove anyway",
      );
    }
    const blockers = sessions.filter((s) => sessionUsesImage(s, image));
    if (blockers.length > 0) {
      const first = blockers[0]!;
      const label = first.name ?? first.id;
      throw new Error(
        `agent '${image.name}' is used by session '${label}'; stop the session or pass --force`,
      );
    }
  }

  const units = db
    .query("SELECT name, store_path FROM units WHERE image_id = ? ORDER BY id")
    .all(image.id) as UnitRow[];

  const dropped: string[] = [];
  const kept: string[] = [];
  const rm = opts.removePath ?? removeStorePath;

  for (const unit of units) {
    const others = db
      .query(
        "SELECT COUNT(*) AS n FROM units WHERE store_path = ? AND image_id != ?",
      )
      .get(unit.store_path, image.id) as { n: number };
    if (others.n > 0) {
      kept.push(unit.name);
      continue;
    }
    dropped.push(unit.name);
    rm(realizedStorePath(opts.destStore, unit.store_path));
  }

  db.run("DELETE FROM images WHERE id = ?", [image.id]);
  return { image: image.image, dropped, kept };
}
