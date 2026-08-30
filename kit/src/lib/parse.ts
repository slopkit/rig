/** Extract YAML frontmatter `description:` from a SKILL.md. */
export function parseSkillDescription(text: string): string {
  const match = text.match(/^description:\s*(.+)$/m);
  return match?.[1]?.trim() ?? "";
}

/** Parse `stack = [ "a" "b" ];` from an agent default.nix. */
export function parseStackFromNix(text: string): string[] {
  const match = text.match(/stack\s*=\s*\[\s*([^\]]*)\]/);
  if (!match) return [];
  const inner = match[1];
  return [...inner.matchAll(/"([^"]+)"/g)].map((m) => m[1]);
}

/** Parse `depends = [ "a" "b" ];` from a layer default.nix. */
export function parseDependsFromNix(text: string): string[] {
  const match = text.match(/depends\s*=\s*\[\s*([^\]]*)\]/);
  if (!match) return [];
  return [...match[1].matchAll(/"([^"]+)"/g)].map((m) => m[1]);
}

/**
 * Parse portable hooks from a layer default.nix.
 * Expects attrs like:
 *   hooks = [
 *     { id = "tool.before"; command = "echo hi"; }
 *   ];
 */
export function parseHooksFromNix(text: string): { id: string; command: string }[] {
  const block = text.match(/hooks\s*=\s*\[([\s\S]*?)\];/);
  if (!block) return [];
  const hooks: { id: string; command: string }[] = [];
  const re =
    /\{\s*id\s*=\s*"([^"]+)"\s*;\s*command\s*=\s*"([^"]*)"\s*;\s*\}/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(block[1])) !== null) {
    hooks.push({ id: m[1], command: m[2] });
  }
  return hooks;
}

/** Lines matching MCP / skills / secretspec knobs in a layer default.nix. */
export function highlightLayerNix(text: string): string[] {
  return text
    .split("\n")
    .map((line, i) => ({ line, n: i + 1 }))
    .filter(({ line }) => /mcp\.|skills\s*=|secretspec\s*=|description\s*=/.test(line))
    .map(({ line, n }) => `${n}:${line}`);
}

/** Secret declaration / scope headers from secretspec.toml. */
export function highlightSecrets(text: string): string[] {
  return text
    .split("\n")
    .map((line, i) => ({ line, n: i + 1 }))
    .filter(({ line }) => /^[A-Z][A-Z0-9_]*\s*=/.test(line) || /^\[scopes/.test(line))
    .map(({ line, n }) => `${n}:${line}`);
}
