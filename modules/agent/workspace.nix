{ lib, ... }:
{
  self,
  rig,
  nixpkgs,
  ...
}@args:
let
  root = if builtins.isAttrs self && self ? outPath then self.outPath else self;
  moduleDir = dir: name: dir + "/${name}";
  readModules =
    dir:
    if builtins.pathExists dir then
      lib.mapAttrs (name: _: import (dir + "/${name}/default.nix")) (
        lib.filterAttrs (
          name: kind: kind == "directory" && builtins.pathExists (dir + "/${name}/default.nix")
        ) (builtins.readDir dir)
      )
    else
      { };
  # Give every assembled layer its own source directory. Layers never
  # enumerate siblings; the workspace injects the dir each module came from.
  # A module that already names its `source` keeps it: `base` comes from the rig
  # workspace, and this workspace has no `layers/base` to publish it from.
  withSource =
    dir: module:
    if builtins.isFunction module then
      {
        imports = [ module ];
        source = lib.mkDefault dir;
      }
    else if builtins.isAttrs module then
      { source = lib.mkDefault dir; } // module
    else
      throw "layer must be a Nix module (got ${builtins.typeOf module})";
  localLayers = readModules (root + "/layers");
  localLayerModules = lib.mapAttrs (name: module: withSource (root + "/layers/${name}") module) (
    builtins.removeAttrs localLayers [ "base" ]
  );
  localAgentDeclarations = readModules (root + "/agents");
  adaptAgent =
    module: moduleArgs:
    let
      declared = if builtins.isFunction module then module moduleArgs else module;
    in
    if declared ? agent then declared else { agent = declared; };
  localAgents = lib.mapAttrs (_: adaptAgent) localAgentDeclarations;
  inputNames = builtins.filter (name: name != "self" && name != "rig" && name != "nixpkgs") (
    builtins.attrNames args
  );
  inputLayers = lib.listToAttrs (
    builtins.concatMap (
      name:
      let
        input = args.${name};
      in
      if name == "base" then
        throw "flake input 'base' is reserved for rig.layers.base"
      else if input ? layer then
        [ (lib.nameValuePair name (withSource input.outPath input.layer)) ]
      else
        throw "flake input '${name}' has no 'layer' output"
    ) inputNames
  );
  validateModules =
    modules:
    lib.mapAttrs (
      name: module:
      if builtins.isFunction module || builtins.isAttrs module then
        module
      else
        throw "layer '${name}' must be a Nix module (got ${builtins.typeOf module})"
    ) modules;
  duplicateNames = lib.filter (name: localLayerModules ? ${name} && inputLayers ? ${name}) (
    lib.attrNames inputLayers
  );
  baseModule = withSource (root + "/layers/base") (
    if rig ? layers && rig.layers ? base then
      rig.layers.base
    else if localLayers ? base then
      localLayers.base
    else
      throw "rig.lib.workspace requires the bundled rig.layers.base module"
  );
  layerModules =
    if duplicateNames != [ ] then
      throw "layer '${lib.head duplicateNames}' is defined twice (layers/${lib.head duplicateNames} and flake input ${lib.head duplicateNames})"
    else
      validateModules ({ base = baseModule; } // localLayerModules // inputLayers);
  inputLayerDirs = lib.listToAttrs (
    map (
      name:
      let
        input = args.${name};
      in
      lib.nameValuePair name (if input ? outPath then toString input.outPath else "")
    ) inputNames
  );
  layerDirs = {
    base = if builtins.pathExists (root + "/layers/base") then toString (root + "/layers/base") else "";
  }
  // lib.mapAttrs (name: _: toString (moduleDir (root + "/layers") name)) localLayerModules
  // inputLayerDirs;
  engineFor =
    system:
    let
      systemPkgs = nixpkgs.legacyPackages.${system};
    in
    import ./lib.nix {
      pkgs = systemPkgs;
      lib = systemPkgs.lib;
    };
  systems = [
    "x86_64-linux"
    "aarch64-linux"
  ];
  mkAgentPackagesForPkgs =
    packagePkgs:
    let
      engine = import ./lib.nix {
        pkgs = packagePkgs;
        lib = packagePkgs.lib;
      };
      mk = name: module: {
        "agents-${name}" = engine.materializeAgent {
          inherit layerModules layerDirs;
          agentModule = module;
        };
        "agents-${name}-root" = engine.sessionRootAgent {
          inherit layerModules layerDirs;
          agentModule = module;
        };
      };
      layerRoots = lib.listToAttrs (
        map (name: {
          name = "layers-${name}-root";
          value = engine.sessionRootLayer {
            inherit layerModules;
            inherit name;
          };
        }) (lib.attrNames layerModules)
      );
    in
    lib.foldl' (acc: name: acc // mk name localAgents.${name}) { } (lib.attrNames localAgents)
    // layerRoots;
  mkAgentPackages = system: mkAgentPackagesForPkgs nixpkgs.legacyPackages.${system};
  crossTargets = [
    "x86_64-linux"
    "aarch64-linux"
    "aarch64-darwin"
    "x86_64-darwin"
  ];
  crossPackages =
    buildSystem: target:
    let
      names = {
        aarch64-linux = "aarch64-multiplatform";
        x86_64-linux = "gnu64";
        aarch64-darwin = "aarch64-darwin";
        x86_64-darwin = "x86_64-darwin";
      };
      packagePkgs = nixpkgs.legacyPackages.${buildSystem}.pkgsCross.${names.${target}};
    in
    mkAgentPackagesForPkgs packagePkgs;
  catalogLayers = lib.mapAttrs (
    name: _:
    (engineFor "x86_64-linux").eval {
      inherit layerModules layerDirs name;
      mode = "layer";
    }
  ) layerModules;
  catalogAgents = lib.mapAttrs (
    _name: module:
    (engineFor "x86_64-linux").eval {
      inherit layerModules layerDirs;
      agentModules = [ module ];
      mode = "agent";
    }
  ) localAgents;
  inspect =
    {
      path,
      kind ? "layer",
      name ? "local",
    }:
    let
      module = import path;
      engine = engineFor "x86_64-linux";
    in
    if kind == "agent" then
      engine.eval {
        inherit layerModules layerDirs;
        agentModules = [ (adaptAgent module) ];
        mode = "agent";
      }
    else
      engine.eval {
        layerModules = layerModules // {
          ${name} = module;
        };
        layerDirs = layerDirs // {
          ${name} = toString (builtins.dirOf path);
        };
        mode = "layer";
        inherit name;
      };
in
{
  layers = layerModules;
  rig.catalog = {
    layers = catalogLayers;
    agents = catalogAgents;
  };
  rig.layers = catalogLayers;
  rig.inspect = inspect;
  packages = lib.genAttrs systems mkAgentPackages;
  inherit crossTargets crossPackages;
}
