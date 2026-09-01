/**
 * Helpers for GitHub skill *refs* (owner/repo parsing).
 * Fetching and hashing are owned by Nix (`modules/agent/skill-src.nix` →
 * `pkgs.fetchFromGitHub` with required `rev` + SRI `hash`). Kit must not
 * download skills itself.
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
