/** Nix `system` triples we can cross-build. Running a foreign ELF is not supported. */

export const NIX_SYSTEMS = [
  "x86_64-linux",
  "aarch64-linux",
  "aarch64-darwin",
  "x86_64-darwin",
] as const;

export type NixSystem = (typeof NIX_SYSTEMS)[number];

export type CardSystemLayer = {
  storePath?: string;
  sizeBytes?: number;
};

export type CardSystemClosure = {
  storePath?: string;
  materializeStorePath?: string;
  sizeBytes?: number;
  homeSizeBytes?: number;
  layers?: Record<string, CardSystemLayer>;
};

export type CardSystems = Partial<Record<NixSystem, CardSystemClosure>>;

export type SystemCard = {
  kind?: string;
  system?: string;
  storePath?: string;
  materializeStorePath?: string;
  sizeBytes?: number;
  sizeMiB?: number;
  homeSizeBytes?: number;
  layers?: Array<{ name: string; storePath?: string; sizeBytes?: number }>;
  systems?: CardSystems;
};

const NAMES = new Set<string>(NIX_SYSTEMS);

export function isNixSystem(value: string): value is NixSystem {
  return NAMES.has(value);
}

export function parseNixSystem(raw: string): NixSystem {
  if (!isNixSystem(raw)) {
    throw new Error(
      `unknown Nix system '${raw}' (supported: ${NIX_SYSTEMS.join(", ")})`,
    );
  }
  return raw;
}

/** Host flake/output system. Darwin from Linux is cross, not this function. */
export function hostNixSystem(
  platform = process.platform,
  arch = process.arch,
): NixSystem {
  if (platform === "linux") {
    if (arch === "arm64") return "aarch64-linux";
    if (arch === "x64") return "x86_64-linux";
  }
  if (platform === "darwin") {
    if (arch === "arm64") return "aarch64-darwin";
    if (arch === "x64") return "x86_64-darwin";
  }
  throw new Error(`unsupported host ${platform}/${arch}`);
}

export function cardSystem(card: { system?: string }): NixSystem | undefined {
  return card.system ? parseNixSystem(card.system) : undefined;
}

function layersFromCard(card: SystemCard): Record<string, CardSystemLayer> | undefined {
  if (!card.layers?.length) return undefined;
  const out: Record<string, CardSystemLayer> = {};
  for (const layer of card.layers) {
    if (layer.storePath) out[layer.name] = { storePath: layer.storePath, sizeBytes: layer.sizeBytes };
  }
  return Object.keys(out).length > 0 ? out : undefined;
}

export function tryClosureForSystem(card: SystemCard, want: NixSystem): CardSystemClosure | undefined {
  const mapped = card.systems?.[want];
  if (mapped?.storePath) return mapped;
  if (cardSystem(card) === want && card.storePath) {
    return {
      storePath: card.storePath,
      materializeStorePath: card.materializeStorePath,
      sizeBytes: card.sizeBytes,
      homeSizeBytes: card.homeSizeBytes,
      layers: layersFromCard(card),
    };
  }
  return undefined;
}

export function closureForSystem(card: SystemCard, want: NixSystem): CardSystemClosure {
  const found = tryClosureForSystem(card, want);
  if (found?.storePath) return found;
  const have = [
    card.system,
    ...Object.keys(card.systems ?? {}),
  ].filter((name, i, all): name is string => Boolean(name) && all.indexOf(name) === i);
  throw new Error(
    `no ${want} closure in this image (have ${have.join(", ") || "none"}). Cross-build and publish with --system ${want}.`,
  );
}

/** Merge a newly published closure into the card's per-system map. */
export function mergeCardSystems(
  previous: CardSystems | undefined,
  system: NixSystem,
  closure: CardSystemClosure,
): CardSystems {
  return { ...previous, [system]: closure };
}

/** Seed `systems` from a card that already names its architecture. */
export function seedSystems(card: SystemCard | null | undefined): CardSystems | undefined {
  if (!card) return undefined;
  if (card.systems) return { ...card.systems };
  if (!card.storePath) return undefined;
  const system = cardSystem(card);
  if (!system) return undefined;
  return {
    [system]: {
      storePath: card.storePath,
      materializeStorePath: card.materializeStorePath,
      sizeBytes: card.sizeBytes,
      homeSizeBytes: card.homeSizeBytes,
      layers: layersFromCard(card),
    },
  };
}

/**
 * Write `systems[system]` onto the card. Keep the previous top-level closure
 * when publishing a different architecture so x86 pullers still see x86 paths.
 */
export function stampPublishedCard<T extends SystemCard>(
  card: T,
  system: NixSystem,
  closure: CardSystemClosure,
  previous?: SystemCard | null,
): T {
  const systems = mergeCardSystems(seedSystems(previous), system, closure);
  const previousSystem = previous ? cardSystem(previous) : undefined;
  const keepTop = previous && previousSystem && previousSystem !== system && previous.storePath;
  if (keepTop) {
    return {
      ...card,
      system: previousSystem,
      storePath: previous.storePath,
      materializeStorePath: previous.materializeStorePath,
      sizeBytes: previous.sizeBytes ?? card.sizeBytes,
      sizeMiB: previous.sizeMiB ?? card.sizeMiB,
      homeSizeBytes: previous.homeSizeBytes ?? card.homeSizeBytes,
      layers: previous.layers ?? card.layers,
      systems,
    };
  }
  return { ...card, system, systems };
}

/** Rewrite top-level store paths to the host's closure. Throws if missing. */
export function applyHostClosure<T extends SystemCard>(card: T, want: NixSystem): T {
  if (card.kind === "layer" && !tryClosureForSystem(card, want)?.storePath) {
    return card;
  }
  const closure = closureForSystem(card, want);
  const sizeBytes = closure.sizeBytes ?? card.sizeBytes;
  return {
    ...card,
    system: want,
    storePath: closure.storePath,
    materializeStorePath: closure.materializeStorePath ?? card.materializeStorePath,
    sizeBytes,
    sizeMiB: sizeBytes != null ? Math.round((sizeBytes / (1024 * 1024)) * 10) / 10 : card.sizeMiB,
    homeSizeBytes: closure.homeSizeBytes ?? card.homeSizeBytes,
    layers: (card.layers ?? []).map((layer) => ({
      ...layer,
      ...(closure.layers?.[layer.name] ?? {}),
    })),
  };
}

/**
 * Flake installable for a package attr. Native: `.#agents-foo-root`.
 * Cross from this host: `.#cross.<system>.agents-foo-root` (pkgsCross, not qemu-user).
 */
export function flakeInstallable(
  root: string,
  attr: string,
  target: NixSystem,
  buildHost: NixSystem = hostNixSystem(),
): string {
  if (target === buildHost) return `${root}#${attr}`;
  return `${root}#cross.${target}.${attr}`;
}
