# Layer: the `hunt` CLI, its Step Host runtime (node, bun), a browser, and the
# hunt skill. Hunt and the skill are fetched from their GitLab repos at pinned
# revisions on main; bump both revs when either changes. The `decoy` and
# `jetlag` CLIs are separate layers.
{ lib, layers, pkgs, ... }:
let
  huntRev = "9328ae5787654247fd7e9310dfa71916d4ae7953"; # hunt 0.1.0
  skillsRev = "a1e74ccd2c4469b7ff588e17aecd4db328d5e2d7";

  huntSrc = builtins.fetchGit {
    url = "https://gitlab.techtailors.net/slopkit/hunt.git";
    rev = huntRev;
    ref = "refs/heads/main";
  };
  skillsSrc = builtins.fetchGit {
    url = "https://gitlab.techtailors.net/slopkit/skills.git";
    rev = skillsRev;
    ref = "refs/heads/main";
  };

  built = pkgs.callPackage "${huntSrc}/nix/package.nix" { };
  hunt = built.hunt;
  # @slopkit/hunt for products that do not install it from npm: link it with
  # `ln -s "$HUNT_SDK" node_modules/@slopkit/hunt`.
  huntSdk = "${built.hunt-sdk}/lib/node_modules/@slopkit/hunt";
in
{
  description = "SlopKit Hunt: the `hunt` CLI for Gherkin end-to-end tests, node and bun for Step definitions, agent-browser, and the hunt skill.";

  # node supplies node and bun (the Step Host runtimes); agent-browser the
  # browser (and chromium, which it composes).
  compose = [ layers.node layers."agent-browser" ];

  packages = [ hunt ];

  skills = [
    {
      name = "hunt";
      path = "${skillsSrc}/skills/hunt";
    }
  ];

  secrets = {
    HUNT_SDK = {
      description = "The @slopkit/hunt Step SDK: link it into node_modules when the product does not install it";
      required = false;
      default = huntSdk;
    };
    HUNT_TOKEN = {
      description = "Hosted Hunt service token (upload runs, fetch Baseline images)";
      required = false;
    };
    DECOY_URL = {
      description = "Decoy control API of the Controlled Environment, for Stubs";
      required = false;
    };
    HUNT_JETLAG_URLS = {
      description = "Comma-separated Jetlag API URLs, for Clock Shifts";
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
