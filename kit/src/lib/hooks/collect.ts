import { join } from "node:path";
import { parseHooksFromNix } from "../parse.ts";
import type { PortableHook } from "./opencode.ts";

/** Collect portable hooks from layer default.nix files in stack order. */
export async function collectPortableHooks(
  root: string,
  stack: string[],
): Promise<PortableHook[]> {
  const out: PortableHook[] = [];
  for (const layer of stack) {
    const nixPath = join(root, "layers", layer, "default.nix");
    const file = Bun.file(nixPath);
    if (!(await file.exists())) continue;
    for (const h of parseHooksFromNix(await file.text())) {
      out.push({ ...h, layer });
    }
  }
  return out;
}
