# Harness registry — each module generates vendor config from native entities
# (skills, hooks, models). Materialize applies every supported harness.
{ lib }:
let
  # Write order is load-bearing: materialize applies these in order. Keep
  # `flue` last so a flue composition overwrites harness.json to service mode.
  names = [
    "claude"
    "flue"
  ];

  impl = {
    claude = import ./claude.nix { inherit lib; };
    flue = import ./flue.nix { inherit lib; };
  };

  # Relative symlink from $out/<dest> to $out/skills.
  skillLinkTarget =
    dest:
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
    {
      agent,
      skills,
      hooks,
      models,
    }:
    map (
      n:
      impl.${n} {
        inherit
          agent
          skills
          hooks
          models
          ;
      }
    ) names;
}
