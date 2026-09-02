import { existsSync, mkdirSync } from "node:fs";
import { join } from "node:path";
import { isSessionImageRef } from "../../rig/src/lib/image-ref.ts";
import { nixCopyFromBinaryCache } from "../../rig/src/lib/nix-cache.ts";
import { pullImage, type PullResult } from "../../rig/src/lib/pull-image.ts";
import { loadUserRepositories } from "../../rig/src/lib/registry.ts";
import { runtimeLog } from "./log.ts";
import { reportProgress } from "./progress.ts";
import { kitDataDir } from "./session-fs.ts";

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

export function storeRootDir(override?: string): string {
  return override ?? join(kitDataDir(), "store");
}

export async function resolveImageOutputs(
  raw: string,
  opts: {
    storeRoot?: string;
    pull?: (raw: string) => Promise<PullResult>;
    copyFromCache?: (
      substituter: string,
      destStoreRoot: string,
      storePath: string,
    ) => Promise<string>;
  } = {},
): Promise<{ materialize: string; root: string }> {
  if (!isSessionImageRef(raw)) {
    throw new Error(`not an image ref: ${raw}`);
  }
  const progress = (message: string) => {
    runtimeLog(message);
    reportProgress(message);
  };
  const pull =
    opts.pull ??
    ((name: string) =>
      pullImage(name, { registries: {}, repositories: loadUserRepositories() }, {
        kind: "agent",
        onProgress: progress,
      }));
  progress(`pulling ${raw}`);
  const pulled = await pull(raw);
  if (!pulled.storePath) {
    throw new Error(`card for ${pulled.image} has no storePath`);
  }
  const destStore = storeRootDir(opts.storeRoot);
  const copy = opts.copyFromCache ?? nixCopyFromBinaryCache;
  progress(`realizing ${pulled.storePath} from ${pulled.cacheUrl}`);
  const root = await copy(pulled.cacheUrl, destStore, pulled.storePath);
  if (pulled.materializeStorePath) {
    progress(`realizing materialize ${pulled.materializeStorePath}`);
    const materialize = await copy(pulled.cacheUrl, destStore, pulled.materializeStorePath);
    return { root, materialize };
  }
  return outputsFromUnpackedImage(root);
}
