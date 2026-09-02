import { existsSync, mkdirSync } from "node:fs";
import { join } from "node:path";
import { isSessionImageRef } from "../../rig/src/lib/image-ref.ts";
import { narHashToFileStem } from "../../rig/src/lib/nar-cache.ts";
import { unpackNar } from "../../rig/src/lib/nix-nar.ts";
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

export async function resolveImageOutputs(
  raw: string,
  opts: {
    destRoot?: string;
    pull?: (raw: string) => Promise<PullResult>;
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
      pullImage(
        name,
        { registries: {}, repositories: loadUserRepositories() },
        {
          kind: "agent",
          cacheDir: join(kitDataDir(), "nars"),
          onProgress: progress,
        },
      ));
  progress(`pulling ${raw}`);
  const pulled = await pull(raw);
  if (!pulled.card.narHash) {
    throw new Error(`card for ${pulled.image} has no narHash`);
  }
  const destRoot = opts.destRoot ?? join(kitDataDir(), "images");
  const dest = join(destRoot, narHashToFileStem(pulled.card.narHash));
  if (!existsSync(dest)) {
    progress(`unpacking session root ${pulled.card.narHash.slice(0, 24)}…`);
    await unpackNar(pulled.narPath, dest);
  } else {
    progress("session root already unpacked");
  }
  if (pulled.materializeNarPath && pulled.card.materializeNarHash) {
    const matDest = join(
      destRoot,
      `${narHashToFileStem(pulled.card.materializeNarHash)}-mat`,
    );
    if (!existsSync(matDest)) {
      progress("unpacking materialize NAR");
      await unpackNar(pulled.materializeNarPath, matDest);
    }
    return { root: dest, materialize: matDest };
  }
  return outputsFromUnpackedImage(dest);
}
