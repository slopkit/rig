# kit-eval.nix — compatibility shim.
# Prefer lib.evalKit from the kit engine flake (explicit modules, no root scan).
# Kept for transitional callers; new code must not pass `root`.
{ pkgs ? import <nixpkgs> { }
, lib ? pkgs.lib
, layerModules ? [ ]
, agentModules ? [ ]
, mode ? "agent"
, name ? ""
  # Deprecated — filesystem discovery. Prefer explicit layerModules.
, root ? null
, layersJson ? "{}"
}:
let
  engine = import ./lib.nix { inherit pkgs lib; };
  overrides = builtins.fromJSON layersJson;

  legacyModules =
    if root == null then { layerModules = layerModules; agentModules = agentModules; }
    else
      let
        rootPath = root;
        rootStr = toString root;
        discovered =
          lib.attrNames (
            lib.filterAttrs (_: t: t == "directory") (builtins.readDir (rootPath + "/layers"))
          );
        layerNames = lib.unique (lib.attrNames overrides ++ discovered);
        layerDir = n:
          if overrides ? ${n} then overrides.${n}
          else rootStr + "/layers/${n}";
        discoveredLayers = map (n: import (layerDir n)) layerNames;
        agents =
          if mode == "agent" && name != "" then
            [ (import (rootPath + "/agents/${name}")) ]
          else if mode == "catalog" then [ ]
          else agentModules;
      in
      {
        layerModules = layerModules ++ discoveredLayers;
        agentModules = agents;
      };

  mode' = if mode == "catalog" then "layers" else mode;
in
if mode == "catalog" && root != null then
  # Legacy catalog: layers + agents under root (umbrella flake replaces this).
  let
    layers = engine.evalKit {
      inherit (legacyModules) layerModules;
      mode = "layers";
    };
    agentNames = lib.attrNames (
      lib.filterAttrs (_: t: t == "directory") (builtins.readDir (root + "/agents"))
    );
    evalOne = aname:
      engine.evalKit {
        inherit (legacyModules) layerModules;
        agentModules = [ (import (root + "/agents/${aname}")) ];
        mode = "agent";
      };
  in
  {
    inherit layers;
    agents = lib.listToAttrs (
      map
        (n:
          let a = evalOne n;
          in lib.nameValuePair n {
            inherit (a) name description stackDeclared stack;
          }
        )
        agentNames
    );
  }
else
  engine.evalKit {
    inherit (legacyModules) layerModules agentModules;
    mode = mode';
    inherit name;
  }
