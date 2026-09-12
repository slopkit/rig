# Harness registry — each module generates vendor config from native entities
# (skills, hooks, models). Materialize applies every supported harness.
{ lib }:
let
  # Write order is load-bearing: materialize applies these in order, so a stack
  # with both `flue` and a model layer materializes service-mode `harness.json`
  # (flue wins, written last) and never the OpenCode one-shot runner. Keep
  # `flue` last; the `flue-model-harness-order` flake check asserts it.
  names = [ "opencode" "claude" "flue" ];

  impl = {
    opencode = import ./opencode.nix { inherit lib; };
    claude = import ./claude.nix { inherit lib; };
    flue = import ./flue.nix { inherit lib; };
  };

  # Relative symlink from $out/<dest> to $out/skills.
  skillLinkTarget = dest:
    let
      parts = lib.splitString "/" dest;
      dirParts = lib.init parts;
      prefix = lib.concatStringsSep "/" (map (_: "..") dirParts);
    in
    "${prefix}/skills";
in
{
  inherit names skillLinkTarget;

  apply =
    { agent
    , skills
    , hooks
    , models
    }:
    map
      (n: impl.${n} { inherit agent skills hooks models; })
      names;
}
