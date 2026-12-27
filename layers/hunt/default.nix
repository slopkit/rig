# Layer: the `hunt` CLI, its Step Host runtime (node, bun), a browser, and the
# hunt skill. Hunt and the skill are fetched from their GitLab repos at pinned
# revisions on main; bump both revs when either changes. The `decoy` and
# `jetlag` CLIs are separate layers.
{ layers, pkgs, ... }:
let
  huntRev = "841010e021760f564932135418f2aa51eb70bc63"; # hunt 0.5.1
  skillsRev = "6a81b334db18a0faf96ba0776a1613ad245260aa";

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
  compose = [
    layers.node
    layers."agent-browser"
  ];

  # agent-browser records through ffmpeg: Hunt's Scenario Videos (`hunt run`
  # with a hosted service) and `agent-browser record`. The headless build has
  # libx264 and libvpx at a third of the full package's closure.
  packages = [
    hunt
    pkgs.ffmpeg-headless
  ];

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
      description = "Hosted Hunt service token (upload runs and Scenario Videos, fetch Baseline images)";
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
    fs.writeAllow = [
      "/workspace"
      "/home/agent"
    ];
  };

  files."AGENTS.md" = {
    source = ./AGENTS.md;
    mergeable = true;
  };
}
