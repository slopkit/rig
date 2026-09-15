{ lib, pkgs, ... }:
{ self, rig, nixpkgs, ... }@args:
let
  root = if builtins.isAttrs self && self ? outPath then self.outPath else self;
  readModules = dir:
    if builtins.pathExists dir then
      lib.mapAttrs
        (name: _:
          import (dir + "/${name}/default.nix"))
        (lib.filterAttrs
          (name: kind:
            kind == "directory" && builtins.pathExists (dir + "/${name}/default.nix"))
          (builtins.readDir dir))
    else
      { };
  localLayers = readModules (root + "/layers");
  localAgents = readModules (root + "/agents");
  inputNames = builtins.filter
    (name: name != "self" && name != "rig" && name != "nixpkgs")
    (builtins.attrNames args);
  inputLayers = lib.listToAttrs (builtins.concatMap
    (name:
      let input = args.${name};
      in
      if input ? layer
      then [ (lib.nameValuePair name input.layer) ]
      else if input ? layers
      then throw "flake input '${name}' has no 'layer' output"
      else [ ])
    inputNames);
  validateModules = modules:
    lib.mapAttrs
      (name: module:
        if builtins.isFunction module || builtins.isAttrs module then module
        else throw "layer '${name}' must be a Nix module (got ${builtins.typeOf module})")
      modules;
  duplicateNames = lib.filter (name: localLayers ? ${name} && inputLayers ? ${name})
    (lib.attrNames inputLayers);
  layerModules =
    if duplicateNames != [ ] then
      throw "layer '${lib.head duplicateNames}' is defined twice (layers/${lib.head duplicateNames} and flake input ${lib.head duplicateNames})"
    else validateModules (localLayers // inputLayers);
  engineFor = system:
    let
      systemPkgs = nixpkgs.legacyPackages.${system};
    in
    import ./lib.nix { pkgs = systemPkgs; lib = systemPkgs.lib; };
  systems = [ "x86_64-linux" "aarch64-linux" ];
  mkAgentPackages = system:
    let
      engine = engineFor system;
      mk = name: module: {
        "agents-${name}" = engine.materializeAgent {
          inherit layerModules;
          agentModule = module;
        };
        "agents-${name}-root" = engine.sessionRootAgent {
          inherit layerModules;
          agentModule = module;
        };
      };
    in
    lib.foldl' (acc: name: acc // mk name localAgents.${name}) { }
      (lib.attrNames localAgents);
  catalog = (engineFor "x86_64-linux").eval {
    inherit layerModules;
    mode = "layers";
  };
  catalogAgents = lib.mapAttrs
    (name: module:
      (engineFor "x86_64-linux").eval {
        inherit layerModules;
        agentModules = [ module ];
        mode = "agent";
      })
    localAgents;
in
{
  layers = layerModules;
  rig.catalog = {
    layers = catalog;
    agents = catalogAgents;
  };
  rig.layers = catalog;
  packages = lib.genAttrs systems mkAgentPackages;
}
