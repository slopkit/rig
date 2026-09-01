export type AgentRef = {
  name: string;
  stack: string[];
};

export type ResolvedAgent = {
  name: string;
  /** Set when the input was a unique prefix or a unique layer name. */
  aliasedFrom?: string;
};

/** Resolve `--agent` against catalog names (exact, `name-…` prefix, or unique layer). */
export function resolveAgentName(raw: string, agents: AgentRef[]): ResolvedAgent {
  const input = raw.trim();
  if (!input) throw new Error("agent name is empty");

  const names = agents.map((a) => a.name).sort();
  const exact = agents.find((a) => a.name === input);
  if (exact) return { name: exact.name };

  const prefixes = agents.filter((a) => a.name.startsWith(`${input}-`));
  if (prefixes.length === 1) {
    return { name: prefixes[0].name, aliasedFrom: input };
  }
  if (prefixes.length > 1) {
    throw new Error(
      `ambiguous agent '${input}' (matches ${prefixes.map((a) => a.name).join(", ")}). known agents: ${names.join(", ")}`,
    );
  }

  const layerHits = agents.filter((a) => a.stack.includes(input));
  if (layerHits.length === 1) {
    return { name: layerHits[0].name, aliasedFrom: input };
  }
  if (layerHits.length > 1) {
    throw new Error(
      `'${input}' is a layer, not an agent. agents that include it: ${layerHits.map((a) => a.name).join(", ")}`,
    );
  }

  throw new Error(
    `unknown agent '${input}'. known agents: ${names.join(", ") || "(none)"}`,
  );
}
