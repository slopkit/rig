import { evalAgent, evalLayer, type NixHook } from "../nix-eval.ts";
import type { PortableHook } from "./opencode.ts";

/** Collect portable hooks from Nix-evaluated layers in stack order. */
export async function collectPortableHooks(
  root: string,
  stack: string[],
  layerDirs?: Record<string, string>,
): Promise<PortableHook[]> {
  const out: PortableHook[] = [];
  for (const layer of stack) {
    const data = await evalLayer(root, layer, layerDirs);
    for (const h of data.hooks as NixHook[]) {
      out.push({ id: h.id, command: h.command, layer });
    }
  }
  return out;
}

/** Collect hooks for a named agent (stack from Nix). */
export async function collectPortableHooksForAgent(
  root: string,
  agentName: string,
  layerDirs?: Record<string, string>,
): Promise<PortableHook[]> {
  const agent = await evalAgent(root, agentName, layerDirs);
  return collectPortableHooks(root, agent.stack, layerDirs);
}
