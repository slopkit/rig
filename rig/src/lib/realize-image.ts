import { nixCopyFromBinaryCache } from "./nix-cache.ts";
import type { CopyProgress } from "./nix-copy-progress.ts";
import type { PullResult } from "./pull-image.ts";
import {
  createTransfer,
  setUnit,
  type TransferState,
} from "./transfer.ts";
import { existsSync, mkdirSync } from "node:fs";
import { basename, join } from "node:path";

export function outputsFromUnpackedImage(unpacked: string): {
  materialize: string;
  root: string;
} {
  const home = join(unpacked, "home", "agent");
  if (existsSync(join(unpacked, "bin")) || existsSync(home)) {
    mkdirSync(home, { recursive: true });
    return { root: unpacked, materialize: home };
  }
  return { root: unpacked, materialize: unpacked };
}

export type CopyFromCache = (
  substituter: string,
  destStoreRoot: string,
  storePath: string | string[],
  onProgress?: (progress: CopyProgress) => void,
) => Promise<string>;

/** Realize card store paths into a shared store. Agent pulls copy root+home only. */
export async function realizePulledImage(
  pulled: PullResult,
  destStore: string,
  opts: {
    copyFromCache?: CopyFromCache;
    onTransfer?: (state: TransferState) => void;
    /** Unused. Kept so callers/tests can pass a hook; realize no longer walks narinfo. */
    walkClosure?: unknown;
    destExists?: (path: string) => boolean;
  } = {},
): Promise<{ materialize: string; root: string }> {
  const copy: CopyFromCache =
    opts.copyFromCache ??
    ((substituter, dest, storePath, onProgress) =>
      nixCopyFromBinaryCache(substituter, dest, storePath, () => {}, { onProgress }));
  const layers = (pulled.card.layers ?? []).filter((layer) => layer.storePath);
  const pending = pulled.storePath
    ? [
        { name: "root", storePath: pulled.storePath },
        ...(pulled.materializeStorePath
          ? [{ name: "home", storePath: pulled.materializeStorePath }]
          : []),
      ]
    : layers.map((layer) => ({ name: layer.name, storePath: layer.storePath! }));
  const names = pending.map((unit) => unit.name);
  let state = createTransfer("pull", pulled.card.name || pulled.image, names);
  if (pulled.storePath && pulled.card.sizeBytes) {
    const homeSize = pulled.card.homeSizeBytes ?? 0;
    state = setUnit(state, "root", { sizeBytes: pulled.card.sizeBytes - homeSize });
    if (pulled.materializeStorePath && homeSize) {
      state = setUnit(state, "home", { sizeBytes: homeSize });
    }
  }
  for (const layer of layers) {
    if (!pulled.storePath && layer.sizeBytes) {
      state = setUnit(state, layer.name, { sizeBytes: layer.sizeBytes });
    }
  }
  const apply = (name: string, patch: Parameters<typeof setUnit>[2]) => {
    state = setUnit(state, name, patch);
    opts.onTransfer?.(state);
  };
  opts.onTransfer?.(state);

  const destExists = opts.destExists ?? existsSync;
  const realizedOf = (storePath: string) =>
    join(destStore, "nix", "store", basename(storePath));

  for (const unit of pending) {
    if (destExists(realizedOf(unit.storePath))) {
      apply(unit.name, { status: "skipped" });
    }
  }
  const missing = pending.filter((unit) => !destExists(realizedOf(unit.storePath)));
  if (missing.length > 0) {
    const progressName = missing[0]!.name;
    for (const unit of missing) apply(unit.name, { status: "pushing" });
    await copy(
      pulled.cacheUrl,
      destStore,
      missing.map((unit) => unit.storePath),
      (progress) => {
        const cap = missing.reduce((n, pendingUnit) => {
          const size = state.units.find((unit) => unit.name === pendingUnit.name)?.sizeBytes;
          return n + (size ?? 0);
        }, 0);
        apply(progressName, {
          status: "pushing",
          doneBytes: cap ? Math.min(progress.doneBytes, cap) : progress.doneBytes,
          expectedBytes: progress.expectedBytes,
        });
      },
    );
    for (const unit of missing) apply(unit.name, { status: "done" });
  }

  if (!pulled.storePath) {
    return { root: destStore, materialize: destStore };
  }
  const root = realizedOf(pulled.storePath);
  if (pulled.materializeStorePath) {
    return { root, materialize: realizedOf(pulled.materializeStorePath) };
  }
  return outputsFromUnpackedImage(root);
}
