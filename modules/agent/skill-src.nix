# Resolve a layer skill to a Nix store path.
# Local `path` skills copy as-is; GitHub `repo` skills use fetchFromGitHub
# with required `rev` + SRI `hash` (content-addressed — wrong/changed tree fails the build).
{ pkgs, lib }:
rec {
  parseGithubRepo =
    input:
    let
      trimmed = lib.removeSuffix ".git" (lib.trim input);
      https = builtins.match "https?://github.com/([^/]+)/([^/]+)/?" trimmed;
      short = builtins.match "([^/]+)/([^/]+)" trimmed;
    in
    if https != null then
      {
        owner = builtins.elemAt https 0;
        repo = builtins.elemAt https 1;
      }
    else if short != null then
      {
        owner = builtins.elemAt short 0;
        repo = builtins.elemAt short 1;
      }
    else
      throw "invalid GitHub skill repo '${input}' (want owner/repo or https://github.com/owner/repo)";

  # Copy the skill subdirectory out of a fetched repo (skills.sh layout first).
  selectSkillDir =
    fetched: skillName: name:
    if skillName == null || skillName == "" then
      fetched
    else
      pkgs.runCommand "skill-${name}"
        {
          preferLocalBuild = true;
          allowSubstitutes = false;
        }
        ''
          set -euo pipefail
          mkdir -p "$out"
          if [ -d "${fetched}/skills/${skillName}" ]; then
            cp -R "${fetched}/skills/${skillName}/." "$out/"
          elif [ -d "${fetched}/${skillName}" ]; then
            cp -R "${fetched}/${skillName}/." "$out/"
          else
            echo "skill '${skillName}' not found under fetched repo (tried skills/${skillName} and ${skillName})" >&2
            find "${fetched}" -maxdepth 2 -type d >&2 || true
            exit 1
          fi
        '';

  resolveSkillSrc =
    s:
    if s.path != null then
      s.path
    else if s.repo != null then
      let
        gh = parseGithubRepo s.repo;
        rev = s.rev or null;
        hash = s.hash or null;
      in
      if rev == null || rev == "" then
        throw "skill '${s.name}': GitHub repo requires rev (commit SHA or tag)"
      else if hash == null || hash == "" then
        throw "skill '${s.name}': GitHub repo requires hash (SRI sha256-… via fetchFromGitHub)"
      else
        selectSkillDir (pkgs.fetchFromGitHub {
          inherit (gh) owner repo;
          inherit rev hash;
        }) (s.skill or null) s.name
    else
      throw "skill '${s.name}': need path or repo (+ rev + hash)";
}
