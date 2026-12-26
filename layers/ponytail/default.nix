# Ponytail layer: the upstream ponytail skills and their OpenCode commands.
{ layers, pkgs, ... }:
let
  # One pinned tree serves the skills and the commands. Bump rev and hash
  # together.
  pin = {
    repo = "DietrichGebert/ponytail";
    rev = "c01848810e995f356b91dfcf5d1d24fa8c5dda67";
    hash = "sha256-HEOaEVuNmyjMYNSpZwHJxjfgYRbBqvaqqzYOs4zl7g8=";
  };
  src = pkgs.fetchFromGitHub {
    owner = "DietrichGebert";
    repo = "ponytail";
    inherit (pin) rev hash;
  };
  names = [
    "ponytail"
    "ponytail-review"
    "ponytail-audit"
    "ponytail-debt"
  ];
in
{
  description = "Ponytail: the smallest complete change, and diff or repo reviews against a fixed checklist. Pinned upstream skills plus their OpenCode commands.";

  # ponytail-review and ponytail-debt run git diff, git grep and git blame.
  compose = [ layers.git ];

  skills = map (
    name:
    pin
    // {
      inherit name;
      skill = name;
    }
  ) names;

  files."AGENTS.md" = {
    source = ./AGENTS.md;
    mergeable = true;
  };

  # OpenCode 2.5.1 loads `{command,commands}/**/*.md` from `.opencode` and
  # follows symlinks. Store links rather than `files`, which read their source
  # during evaluation and would make the fetch an import-from-derivation.
  materializeGenerator = _: {
    links = builtins.listToAttrs (
      map (name: {
        name = ".opencode/command/${name}.md";
        value = "${src}/.opencode/command/${name}.md";
      }) names
    );
  };
}
