/**
 * GitHub skill refs — same model as `npx skills add <repo> [--skill name]`.
 * fetchGithubSkill runs that CLI when available; helpers are pure for tests.
 */

export type GithubSkillRepo = {
  owner: string;
  repo: string;
  url: string;
};

export function parseGithubSkillRepo(input: string): GithubSkillRepo {
  const trimmed = input.trim().replace(/\.git$/, "");
  const https = trimmed.match(/^https?:\/\/github\.com\/([^/]+)\/([^/]+)\/?$/i);
  if (https) {
    return {
      owner: https[1],
      repo: https[2],
      url: `https://github.com/${https[1]}/${https[2]}`,
    };
  }
  const short = trimmed.match(/^([^/]+)\/([^/]+)$/);
  if (short) {
    return {
      owner: short[1],
      repo: short[2],
      url: `https://github.com/${short[1]}/${short[2]}`,
    };
  }
  throw new Error(`invalid GitHub skill repo: ${input}`);
}

/** Args after `npx` for skills add. */
export function githubSkillArgs(repo: string, skill?: string): string[] {
  const parsed = parseGithubSkillRepo(repo);
  const args = ["skills", "add", parsed.url];
  if (skill) {
    args.push("--skill", skill);
  }
  return args;
}

/**
 * Fetch a skill into dest via `npx skills add` (cwd = dest parent).
 * Documents the intended integration; requires network + npx in real use.
 */
export async function fetchGithubSkill(
  repo: string,
  skill: string | undefined,
  dest: string,
): Promise<void> {
  const { mkdirSync } = await import("node:fs");
  mkdirSync(dest, { recursive: true });
  const args = githubSkillArgs(repo, skill);
  const proc = Bun.spawn(["npx", "--yes", ...args], {
    cwd: dest,
    stdout: "inherit",
    stderr: "inherit",
  });
  const code = await proc.exited;
  if (code !== 0) {
    throw new Error(`npx skills add failed for ${repo} (exit ${code})`);
  }
}
