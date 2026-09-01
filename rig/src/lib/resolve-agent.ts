export type AgentRef = {
  name: string;
  stack: string[];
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
