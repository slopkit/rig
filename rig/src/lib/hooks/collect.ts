import { evalAgent, evalLayer, type NixHook } from "../nix-eval.ts";

export type PortableHook = NixHook & { layer: string };

/** Collect portable hooks for an ordered compose via flake catalog eval. */
export async function collectPortableHooks(
  root: string,
  compose: string[],
): Promise<PortableHook[]> {
  const out: PortableHook[] = [];
  for (const layer of compose) {
    const data = await evalLayer(root, layer);
    for (const h of data.hooks) {
      out.push({ ...h, layer });
    }
  }
  return out;
}

export async function collectAgentHooks(
  root: string,
  agentName: string,
): Promise<PortableHook[]> {
  const agent = await evalAgent(root, agentName);
  return collectPortableHooks(root, agent.compose);
}
