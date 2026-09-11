import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import {
  bytesToMiB,
  fakePulls,
  type ArtifactCard,
  type CardHook,
  type CardLayerRef,
  type CardMcp,
  type CardModels,
  type CardRunCommand,
  type CardSecret,
  type CardSkill,
  type CardVersion,
} from "./card.ts";
import { formatImageRef, objectPrefix, publicObjectUrl, websiteUrl, type ImageRef } from "./image-ref.ts";
import { avatarFile } from "./avatar.ts";
import type { NixAgent, NixCatalog, NixLayer, NixSandbox, NixSkill } from "./nix-eval.ts";

/** Spec `agent.avatar` wins when it is an absolute http(s) URL. */
export function specAvatarUrl(avatar: string | undefined): string | null {
  const value = (avatar ?? "").trim();
  if (/^https?:\/\//i.test(value)) return value;
  return null;
}

export function parseSecretspecSecrets(text: string): CardSecret[] {
  const section = text.match(/\[profiles\.default\]([\s\S]*?)(?=\n\[|$)/);
  const body = section ? section[1] : text;
  const out: CardSecret[] = [];
  for (const line of body.split("\n")) {
    const m = line.match(/^\s*([A-Z][A-Z0-9_]*)\s*=\s*\{([^}]*)\}/);
    if (!m) continue;
    const fields = m[2];
    const desc = fields.match(/description\s*=\s*"([^"]*)"/);
    const req = !/required\s*=\s*false/.test(fields);
    out.push({ name: m[1], required: req, description: desc?.[1] });
  }
  return out;
}

export function layerSecrets(root: string, layer: NixLayer): CardSecret[] {
  const candidates = [
    layer.secretspec,
    join(root, "layers", layer.name, "secretspec.toml"),
  ].filter((p): p is string => Boolean(p));
  for (const path of candidates) {
    if (!existsSync(path)) continue;
    return parseSecretspecSecrets(readFileSync(path, "utf8"));
  }
  return [];
}

/** Last path segment of a Nix store path, without the hash prefix. `…/hash-gh-2.67.0` → `gh-2.67.0`. */
export function packageLabel(storePath: string): string {
  const base = storePath.split("/").filter(Boolean).pop() ?? storePath;
  const hashed = base.match(/^[0-9a-z]{32}-(.+)$/);
  return hashed ? hashed[1] : base;
}

export function skillSourceUrl(repo: string | null | undefined, rev: string | null | undefined): string | null {
  if (!repo) return null;
  const trimmed = repo.replace(/\/$/, "");
  if (/^https?:\/\//i.test(trimmed)) {
    return rev ? `${trimmed}/tree/${rev}` : trimmed;
  }
  if (/^[^/]+\/[^/]+$/.test(trimmed)) {
    const base = `https://github.com/${trimmed}`;
    return rev ? `${base}/tree/${rev}` : base;
  }
  return null;
}

export function sandboxRuleLabel(rule: { domain?: string; ip?: string; cidr?: string }): string {
  return rule.domain ?? rule.ip ?? rule.cidr ?? "allow";
}

function cardSkill(skill: NixSkill): CardSkill {
  return {
    name: skill.name,
    repo: skill.repo,
    skill: skill.skill,
    rev: skill.rev,
    hash: skill.hash,
    url: skillSourceUrl(skill.repo, skill.rev),
  };
}

function cardModels(models: NixLayer["models"]): CardModels {
  return {
    default: models.default,
    providers: Object.values(models.providers).map((p) => ({
      name: p.name,
      kind: p.kind,
      models: Object.values(p.models).map((m) => m.name),
    })),
  };
}

function cardMcp(mcp: NixLayer["mcp"]): CardMcp[] {
  return Object.entries(mcp).map(([name, server]) => ({
    name,
    description: server.description,
    command: [server.command, ...server.args].join(" "),
  }));
}

function sandboxLists(sandbox: NixSandbox): { networkAllow: string[]; writeAllow: string[] } {
  return {
    networkAllow: sandbox.networkAllow.map(sandboxRuleLabel),
    writeAllow: sandbox.fsWriteAllow,
  };
}

export function detailFromLayer(root: string, ref: CardLayerRef, layer: NixLayer | undefined): CardLayerRef {
  if (!layer) return ref;
  return {
    ...ref,
    description: layer.description,
    depends: layer.depends,
    packages: layer.packages.map(packageLabel),
    scripts: Object.keys(layer.scripts),
    skills: layer.skills.map(cardSkill),
    models: cardModels(layer.models),
    mcp: cardMcp(layer.mcp),
    secrets: layerSecrets(root, layer),
    hooks: layer.hooks.map((h) => ({ id: h.id, command: h.command })),
    files: layer.files.map((f) => f.path),
    sandbox: sandboxLists(layer.sandbox),
  };
}

export function runCommandsFor(kind: "agent" | "layer", name: string, image: string): CardRunCommand[] {
  if (kind === "layer") {
    return [
      { label: "Pull", command: `rig pull ${image}` },
      { label: "Inspect", command: `rig inspect ${name}` },
    ];
  }
  return [
    { label: "Pull", command: `rig pull ${image}` },
    { label: "Create a session", command: `rig session create --agent ${name} --workdir-host "$PWD"` },
    { label: "Open a shell", command: `rig shell ${name}` },
  ];
}

function uniqByName<T extends { name: string }>(items: T[]): T[] {
  const seen = new Set<string>();
  return items.filter((item) => (seen.has(item.name) ? false : (seen.add(item.name), true)));
}

function uniq(items: string[]): string[] {
  return [...new Set(items)];
}

export function buildLayerCard(opts: {
  root: string;
  repo: string;
  layer: NixLayer;
  tag: string;
  narHash?: string;
  storePath?: string;
  cacheUrl: string;
  sizeBytes: number;
  versions: CardVersion[];
}): ArtifactCard {
  const ref: ImageRef = { repo: opts.repo, kind: "layer", name: opts.layer.name, tag: opts.tag };
  const image = formatImageRef(ref);
  const prefix = objectPrefix(ref);
  const avatar = avatarFile(opts.root, opts.layer.name);
  const secrets = layerSecrets(opts.root, opts.layer);
  const skills = opts.layer.skills.map(cardSkill);
  const mcp = cardMcp(opts.layer.mcp);
  const hooks: CardHook[] = opts.layer.hooks.map((h) => ({ id: h.id, command: h.command }));
  const packages = opts.layer.packages.map(packageLabel);
  const sandbox = sandboxLists(opts.layer.sandbox);
  return {
    kind: "layer",
    name: opts.layer.name,
    tag: opts.tag,
    description: opts.layer.description,
    repo: opts.repo,
    image,
    avatarUrl: publicObjectUrl(opts.repo, `${prefix}/${avatar.file}`),
    stack: [],
    depends: opts.layer.depends,
    layers: opts.layer.depends.map((name) => layerRef(opts.repo, name, opts.tag, "")),
    secrets,
    skills: skills.map((s) => s.name),
    mcp: mcp.map((m) => m.name),
    sandbox: { networkAllow: sandbox.networkAllow.length, writeAllow: sandbox.writeAllow.length },
    packages,
    hooks,
    scripts: Object.keys(opts.layer.scripts),
    files: opts.layer.files.map((f) => f.path),
    skillDetails: skills,
    mcpServers: mcp,
    modelsInfo: cardModels(opts.layer.models),
    sandboxRules: sandbox,
    harnesses: [],
    defaultModel: opts.layer.models.default,
    runCommands: runCommandsFor("layer", opts.layer.name, image),
    storePath: opts.storePath || undefined,
    cacheUrl: opts.cacheUrl,
    narHash: opts.narHash,
    sizeBytes: opts.sizeBytes,
    sizeMiB: bytesToMiB(opts.sizeBytes),
    pulls: fakePulls(opts.layer.name, opts.tag),
    versions: opts.versions,
    publishedAt: new Date().toISOString(),
    pullCommand: `rig pull ${image}`,
  };
}

export function buildAgentCard(opts: {
  root: string;
  repo: string;
  agent: NixAgent;
  catalog: NixCatalog;
  tag: string;
  narHash?: string;
  storePath: string;
  materializeStorePath?: string;
  cacheUrl: string;
  sizeBytes: number;
  layerRefs: CardLayerRef[];
  versions: CardVersion[];
}): ArtifactCard {
  const ref: ImageRef = { repo: opts.repo, kind: "agent", name: opts.agent.name, tag: opts.tag };
  const image = formatImageRef(ref);
  const prefix = objectPrefix(ref);
  const specAvatar = specAvatarUrl(opts.agent.avatar);
  const avatar = specAvatar
    ? { file: "avatar.png" }
    : avatarFile(opts.root, opts.agent.name);
  const layers = opts.layerRefs.map((layerRefCard) => {
    const layer = opts.agent.layers[layerRefCard.name] ?? opts.catalog.layers[layerRefCard.name];
    return detailFromLayer(opts.root, layerRefCard, layer);
  });
  const secrets = uniqByName(layers.flatMap((l) => l.secrets ?? []));
  const skills = layers.flatMap((l) => (l.skills ?? []).map((s) => s.name));
  const mcp = layers.flatMap((l) => (l.mcp ?? []).map((m) => m.name));
  const packages = uniq(layers.flatMap((l) => l.packages ?? []));
  const hooks = layers.flatMap((l) => l.hooks ?? []);
  const scripts = uniq(layers.flatMap((l) => l.scripts ?? []));
  const files = uniq(layers.flatMap((l) => l.files ?? []));
  const defaultModel =
    layers.map((l) => l.models?.default).find((id) => id) ?? null;
  const networkAllow = layers.reduce((n, l) => n + (l.sandbox?.networkAllow.length ?? 0), 0);
  const writeAllow = layers.reduce((n, l) => n + (l.sandbox?.writeAllow.length ?? 0), 0);

  return {
    kind: "agent",
    name: opts.agent.name,
    tag: opts.tag,
    description: opts.agent.description,
    repo: opts.repo,
    image,
    avatarUrl: specAvatar ??
      publicObjectUrl(opts.repo, `${prefix}/${avatar.file}`),
    stack: opts.agent.stack,
    depends: [],
    layers,
    secrets,
    skills,
    mcp,
    sandbox: { networkAllow, writeAllow },
    packages,
    hooks,
    scripts,
    files,
    skillDetails: uniqByName(layers.flatMap((l) => l.skills ?? [])),
    mcpServers: uniqByName(layers.flatMap((l) => l.mcp ?? [])),
    modelsInfo: defaultModel
      ? { default: defaultModel, providers: layers.flatMap((l) => l.models?.providers ?? []) }
      : undefined,
    sandboxRules: {
      networkAllow: uniq(layers.flatMap((l) => l.sandbox?.networkAllow ?? [])),
      writeAllow: uniq(layers.flatMap((l) => l.sandbox?.writeAllow ?? [])),
    },
    harnesses: opts.agent.harnesses ?? [],
    defaultModel,
    runCommands: runCommandsFor("agent", opts.agent.name, image),
    storePath: opts.storePath,
    materializeStorePath: opts.materializeStorePath,
    cacheUrl: opts.cacheUrl,
    narHash: opts.narHash,
    sizeBytes: opts.sizeBytes,
    sizeMiB: bytesToMiB(opts.sizeBytes),
    pulls: fakePulls(opts.agent.name, opts.tag),
    versions: opts.versions,
    publishedAt: new Date().toISOString(),
    pullCommand: `rig pull ${image}`,
  };
}

export function layerRef(
  repo: string,
  name: string,
  tag: string,
  storePath = "",
  sizeBytes?: number,
): CardLayerRef {
  const image = formatImageRef({ repo, kind: "layer", name, tag });
  return {
    name,
    tag,
    image,
    cardUrl: websiteUrl({ repo, kind: "layer", name, tag }),
    storePath,
    ...(sizeBytes != null ? { sizeBytes } : {}),
  };
}
