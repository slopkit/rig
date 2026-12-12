# Layer: the `jetlag` CLI, which shifts the clock that running processes see.
# Fetched from its GitLab repo at a pinned revision; bump jetlagRev when jetlag
# changes. Jetlag builds against the slopkit/epochd fork, a public GitLab
# project that its package fetches by tag and commit.
{ lib, pkgs, ... }:
let
  # The jetlag 0.1.0 release (tag 0.1.0 on main).
  jetlagRev = "a176b8bbba72e8caa68a13c2089c9b0be9336c44";

  jetlagSrc = builtins.fetchGit {
    url = "https://gitlab.techtailors.net/slopkit/jetlag.git";
    rev = jetlagRev;
    ref = "refs/heads/main";
  };

  built = pkgs.callPackage "${jetlagSrc}/nix/package.nix" { };
in
{
  description = "SlopKit Jetlag: the `jetlag` CLI, which shifts the clock that running processes see without restarting them.";

  packages = [ built.jetlag ];

  secrets = {
    JETLAG_URL = {
      description = "Jetlag API of a Controlled Environment (jetlag --server URL); without it Jetlag acts in-process";
      required = false;
    };
    JETLAG_TOKEN = {
      description = "Token for a Jetlag API that is not loopback-only";
      required = false;
    };
  };

  sandbox = {
    fs.writeAllow = [ "/workspace" "/home/agent" ];
  };

  files."AGENTS.md" = {
    source = ./AGENTS.md;
    mergeable = true;
  };
}
