# Layer: the `jetlag` CLI, which shifts the clock that running processes see.
# Fetched from its GitLab repo at a pinned revision; bump jetlagRev when jetlag
# changes. Jetlag builds against the slopkit/epochd fork, an internal GitLab
# project that its package fetches by tag and commit.
{ lib, pkgs, ... }:
let
  # The head of jetlag's stack/packaging branch for now; the coordinator
  # re-pins it to the merged main commit.
  jetlagRev = "f22a3f65e0996d0fe1a7ad7bb7015973113881c0";

  jetlagSrc = builtins.fetchGit {
    url = "https://gitlab.techtailors.net/slopkit/jetlag.git";
    rev = jetlagRev;
    ref = "refs/heads/stack/packaging";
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
