import { join } from "node:path";
import { isSessionImageRef } from "../../rig/src/lib/image-ref.ts";
import { pullImage, type PullResult } from "../../rig/src/lib/pull-image.ts";
import {
  outputsFromUnpackedImage,
  realizePulledImage,
} from "../../rig/src/lib/realize-image.ts";
import { loadUserRepositories } from "../../rig/src/lib/registry.ts";
import { renderTransferLine } from "../../rig/src/lib/transfer.ts";
import { reportProgress, reportTransfer } from "./progress.ts";
import { runtimeLog } from "./log.ts";
import { kitDataDir } from "./session-fs.ts";

export { outputsFromUnpackedImage };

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
      storePath: string | string[],
    ) => Promise<string>;
  } = {},
): Promise<{ materialize: string; root: string; avatarUrl?: string }> {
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
  const realized = await realizePulledImage(pulled, storeRootDir(opts.storeRoot), {
    copyFromCache: opts.copyFromCache,
    onTransfer: (state) => {
      runtimeLog(renderTransferLine(state));
      reportTransfer(state);
    },
  });
  const { openRigDb, recordPulledImage } = await import("../../rig/src/lib/local-images.ts");
  const db = openRigDb(kitDataDir());
  try {
    recordPulledImage(db, pulled);
  } finally {
    db.close();
  }
  return { ...realized, avatarUrl: pulled.card.avatarUrl };
}
