/**
 * Non-Nix text helpers only.
 *
 * Layer/agent Nix declarations are evaluated exclusively via
 * `kit/src/lib/nix-eval.ts` → flake `.#kitCatalog` / `lib.evalKit`.
 * Do not add regex parsers for default.nix here.
 */

/** Extract YAML frontmatter `description:` from a SKILL.md. */
export function parseSkillDescription(text: string): string {
  const match = text.match(/^description:\s*(.+)$/m);
  return match?.[1]?.trim() ?? "";
}

/** Secret declaration / scope headers from secretspec.toml. */
export function highlightSecrets(text: string): string[] {
  return text
    .split("\n")
    .map((line, i) => ({ line, n: i + 1 }))
    .filter(({ line }) => /^[A-Z][A-Z0-9_]*\s*=/.test(line) || /^\[scopes/.test(line))
    .map(({ line, n }) => `${n}:${line}`);
}
