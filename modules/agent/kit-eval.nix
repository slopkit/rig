# kit-eval.nix — single Nix entrypoint for kit metadata extraction.
#
# Evaluates agent/layer modules with nixpkgs lib.evalModules and exports JSON.
# Invoked only via kit's TypeScript wrapper (`kit/src/lib/nix-eval.ts`).
#
# Examples:
#   nix eval --impure --json --expr \
#     '(import ./modules/agent/kit-eval.nix) { root = ./.; mode = "catalog"; }'
#   ... mode = "layer"; name = "gitlab";
#   ... mode = "agent"; name = "devops";
#   ... mode = "agent"; name = "devops"; layersJson = ''{"gitlab":"/cache/gitlab"}'';
#
{ root
, mode ? "catalog" # catalog | layer | agent
, name ? ""
, layersJson ? "{}" # optional JSON map layerName -> absolute dir (registry cache)
}:
let
  pkgs = import <nixpkgs> { };
  lib = pkgs.lib;
  rootPath = root;
  rootStr = toString root;
  overrides = builtins.fromJSON layersJson;

  optionsModule = import ./options.nix { inherit lib; };

  discovered =
    lib.attrNames (
      lib.filterAttrs (_: t: t == "directory") (builtins.readDir (rootPath + "/layers"))
    );

  # Prefer override keys, then discovered workspace layers.
  layerNames = lib.unique (lib.attrNames overrides ++ discovered);

  layerDir = n:
    if overrides ? ${n} then overrides.${n}
    else rootStr + "/layers/${n}";

  layerModules = map (n: import (layerDir n)) layerNames;

  agentModules =
    if mode == "agent" && name != "" then
      [ (import (rootPath + "/agents/${name}")) ]
    else
      [ ];

  evaled = lib.evalModules {
    modules = [ optionsModule ] ++ layerModules ++ agentModules;
    specialArgs = { inherit pkgs; };
  };

  cfg = evaled.config.agent;

  exportSkill = s: {
    inherit (s) name repo skill;
    path = if s.path == null then null else toString s.path;
  };

  exportMcp = _: m: {
    inherit (m) command args description;
    secretsScope = m.secretsScope;
    env = m.env;
  };

  exportLayer = n: l: {
    name = n;
    inherit (l) description depends enable;
    skills = map exportSkill l.skills;
    mcp = lib.mapAttrs exportMcp l.mcp;
    secretspec = if l.secretspec == null then null else toString l.secretspec;
    sandbox = {
      networkAllow = l.sandbox.network.allow;
      networkDeny = l.sandbox.network.deny;
      fsWriteAllow = l.sandbox.fs.writeAllow;
      fsWriteDeny = l.sandbox.fs.writeDeny;
    };
    files = lib.mapAttrsToList (path: f: {
      inherit path;
      source = toString f.source;
      mergeable = f.mergeable;
    }) l.files;
    hooks = map (h: { inherit (h) id command; }) l.hooks;
    dir = layerDir n;
  };

  layersExport = lib.mapAttrs exportLayer cfg.layers;

  # DFS depends expansion (same semantics as kit compose resolveDepends).
  resolveDepends = layers: stack:
    let
      visit = name: trail: visiting: done: out:
        if builtins.elem name done then { inherit visiting done out; }
        else if builtins.elem name visiting then
          throw "cycle in layer depends: ${lib.concatStringsSep " → " (trail ++ [ name ])}"
        else if !(layers ? ${name}) then
          throw "unknown layer '${name}'"
        else
          let
            visiting' = visiting ++ [ name ];
            deps = layers.${name}.depends;
            folded = lib.foldl'
              (st: dep: visit dep (trail ++ [ name ]) st.visiting st.done st.out)
              { visiting = visiting'; done = done; out = out; }
              deps;
          in
          {
            visiting = lib.filter (x: x != name) folded.visiting;
            done = folded.done ++ [ name ];
            out = folded.out ++ [ name ];
          };
      result = lib.foldl'
        (st: n: visit n [ ] st.visiting st.done st.out)
        { visiting = [ ]; done = [ ]; out = [ ]; }
        stack;
    in
    result.out;

  exportAgent = {
    name = cfg.name;
    description = cfg.description;
    stackDeclared = cfg.stack;
    stack = resolveDepends layersExport cfg.stack;
    layers = layersExport;
  };

  exportCatalog = {
    layers = layersExport;
    agents =
      let
        agentNames = lib.attrNames (
          lib.filterAttrs (_: t: t == "directory") (builtins.readDir (rootPath + "/agents"))
        );
        evalAgent = aname:
          let
            aeval = lib.evalModules {
              modules = [ optionsModule ] ++ layerModules ++ [
                (import (rootPath + "/agents/${aname}"))
              ];
              specialArgs = { inherit pkgs; };
            };
            acfg = aeval.config.agent;
            alayers = lib.mapAttrs exportLayer acfg.layers;
          in
          {
            name = acfg.name;
            description = acfg.description;
            stackDeclared = acfg.stack;
            stack = resolveDepends alayers acfg.stack;
          };
      in
      lib.listToAttrs (
        map (n: lib.nameValuePair n (evalAgent n)) agentNames
      );
  };

  result =
    if mode == "catalog" then exportCatalog
    else if mode == "layer" then
      if name == "" then throw "kit-eval: mode=layer requires name"
      else if !(layersExport ? ${name}) then throw "kit-eval: unknown layer '${name}'"
      else layersExport.${name}
    else if mode == "agent" then
      if name == "" then throw "kit-eval: mode=agent requires name"
      else exportAgent
    else throw "kit-eval: unknown mode '${mode}' (catalog|layer|agent)";
in
result
