export type AgentRef = {
  name: string;
  compose: string[];
};

export type ResolvedAgent = {
  name: string;
};

/** Resolve `--agent` against catalog names (exact match only). */
export function resolveAgentName(raw: string, agents: AgentRef[]): ResolvedAgent {
  const input = raw.trim();
  if (!input) throw new Error("agent name is empty");

  const exact = agents.find((a) => a.name === input);
  if (exact) return { name: exact.name };

  const names = agents.map((a) => a.name).sort();
  throw new Error(
    `unknown agent '${input}'. known agents: ${names.join(", ") || "(none)"}`,
  );
}

/**
 * Catalog attr keys are directory names (`scaffolder`); `kitAgent.name` may
 * differ (`agency-scaffolder`). `rig push host/agency-scaffolder:tag` must
 * find the record by `.name`, not only by the attr key.
 */
export function findCatalogAgent<T extends { name: string }>(
  agents: Record<string, T>,
  raw: string,
): T {
  const resolved = resolveAgentName(raw, Object.values(agents));
  const byKey = agents[resolved.name];
  if (byKey) return byKey;
  const byName = Object.values(agents).find((agent) => agent.name === resolved.name);
  if (byName) return byName;
  throw new Error(`unknown agent '${raw}'`);
}
