import { nixCopyFromBinaryCache } from "./nix-cache.ts";
import type { CopyProgress } from "./nix-copy-progress.ts";
import {
  remainingIncremental,
  walkRemoteClosure,
  type NarinfoEntry,
} from "./narinfo.ts";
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
  storePath: string,
  onProgress?: (progress: CopyProgress) => void,
) => Promise<string>;

/** Realize card store paths into a shared store. Layer copies run in parallel. */
export async function realizePulledImage(
  pulled: PullResult,
  destStore: string,
  opts: {
    copyFromCache?: CopyFromCache;
    onTransfer?: (state: TransferState) => void;
    walkClosure?: (cacheUrl: string, storePath: string) => Promise<NarinfoEntry[]>;
    destExists?: (path: string) => boolean;
  } = {},
): Promise<{ materialize: string; root: string }> {
  const copy: CopyFromCache =
    opts.copyFromCache ??
    ((substituter, dest, storePath, onProgress) =>
      nixCopyFromBinaryCache(substituter, dest, storePath, () => {}, { onProgress }));
  const layers = (pulled.card.layers ?? []).filter((layer) => layer.storePath);
  const names = [
    ...layers.map((layer) => layer.name),
    ...(pulled.storePath ? ["root"] : []),
    ...(pulled.materializeStorePath ? ["home"] : []),
  ];
  let state = createTransfer("pull", pulled.card.name || pulled.image, names);
  for (const layer of layers) {
    if (layer.sizeBytes) state = setUnit(state, layer.name, { sizeBytes: layer.sizeBytes });
  }
  if (pulled.storePath && pulled.card.sizeBytes) {
    state = setUnit(state, "root", { sizeBytes: pulled.card.sizeBytes });
  }
  const apply = (name: string, patch: Parameters<typeof setUnit>[2]) => {
    state = setUnit(state, name, patch);
    opts.onTransfer?.(state);
  };
  opts.onTransfer?.(state);

  const destExists = opts.destExists ?? existsSync;
  const realizedOf = (storePath: string) =>
    join(destStore, "nix", "store", basename(storePath));
  const pending = [
    ...layers.map((layer) => ({ name: layer.name, storePath: layer.storePath! })),
    ...(pulled.storePath ? [{ name: "root", storePath: pulled.storePath }] : []),
    ...(pulled.materializeStorePath
      ? [{ name: "home", storePath: pulled.materializeStorePath }]
      : []),
  ];
  const allPresent = pending.every((unit) => destExists(realizedOf(unit.storePath)));

  const walk = opts.walkClosure ?? ((url, path) => walkRemoteClosure(url, path));
  const refineSizes = allPresent
    ? Promise.resolve()
    : (async () => {
        const walked = await Promise.all([
          ...layers.map(async (layer) => ({
            name: layer.name,
            entries: await walk(pulled.cacheUrl, layer.storePath!),
          })),
          ...(pulled.storePath
            ? [
                walk(pulled.cacheUrl, pulled.storePath).then((entries) => ({
                  name: "root",
                  entries,
                })),
              ]
            : []),
        ]);
        if (!walked.some((unit) => unit.entries.length > 0)) return;
        for (const unit of remainingIncremental(walked, destStore, destExists)) {
          apply(unit.name, { sizeBytes: unit.sizeBytes });
        }
      })();

  const copyOne = async (name: string, storePath: string): Promise<string> => {
    const dest = realizedOf(storePath);
    if (destExists(dest)) {
      apply(name, { status: "skipped" });
      return dest;
    }
    apply(name, { status: "pushing" });
    const realized = await copy(pulled.cacheUrl, destStore, storePath, (progress) => {
      const cap = state.units.find((unit) => unit.name === name)?.sizeBytes;
      apply(name, {
        status: "pushing",
        doneBytes: cap ? Math.min(progress.doneBytes, cap) : progress.doneBytes,
        expectedBytes: progress.expectedBytes,
      });
    });
    apply(name, { status: "done" });
    return realized;
  };

  await Promise.all([
    refineSizes,
    Promise.all(layers.map((layer) => copyOne(layer.name, layer.storePath!))),
  ]);

  if (!pulled.storePath) {
    return { root: destStore, materialize: destStore };
  }

  const root = await copyOne("root", pulled.storePath);
  if (pulled.materializeStorePath) {
    const materialize = await copyOne("home", pulled.materializeStorePath);
    return { root, materialize };
  }
  return outputsFromUnpackedImage(root);
}
