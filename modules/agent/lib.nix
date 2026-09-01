# kit engine library — explicit modules only (no workspace root scan).
# See docs/adr/2026-08-30-flake-architecture-adr.md
{ pkgs, lib }:
let
  optionsModule = import ./options.nix { inherit lib; };
  skillSrc = import ./skill-src.nix { inherit pkgs lib; };

  resolveDepends = layers: stack:
    let
      visit = name: trail: visiting: done: out:
        if builtins.elem name done then { inherit visiting done out; }
        else if builtins.elem name visiting then
          throw "cycle in layer depends: ${lib.concatStringsSep " → " (trail ++ [ name ])}"
        else if !(layers ? ${name}) then
          throw "unknown layer '${name}' (not in provided layer modules)"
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

  exportSkill = s: {
    inherit (s) name repo skill rev hash;
    path = if s.path == null then null else toString s.path;
  };

  exportMcp = _: m: {
    inherit (m) command args description;
    secretsScope = m.secretsScope;
    env = m.env;
  };

  exportLayer = n: l: {
    name = n;
    inherit (l) description depends enable image;
    packages = map toString l.packages;
    scripts = lib.mapAttrs (_: s: { inherit (s) exec; }) l.scripts;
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
    dir = "kitLayers.${n}";
  };

  evalModules' = { layerModules, agentModules ? [ ] }:
    lib.evalModules {
      modules = [ optionsModule ] ++ layerModules ++ agentModules;
      specialArgs = { inherit pkgs; };
    };
in
rec {
  inherit optionsModule skillSrc;

  /**
    Evaluate kit modules.

    layerModules — list of Nix modules (typically flake `kitLayers.*` values)
    agentModules — optional list (typically one agent flake module)
    mode — "layers" | "layer" | "agent"
    name — required for mode "layer"
  */
  evalKit =
    { layerModules
    , agentModules ? [ ]
    , mode ? "agent"
    , name ? ""
    }:
    let
      evaled = evalModules' { inherit layerModules agentModules; };
      cfg = evaled.config.agent;
      layersExport = lib.mapAttrs exportLayer cfg.layers;
    in
    if mode == "layers" then layersExport
    else if mode == "layer" then
      if name == "" then throw "evalKit: mode=layer requires name"
      else if !(layersExport ? ${name}) then throw "evalKit: unknown layer '${name}'"
      else layersExport.${name}
    else if mode == "agent" then {
      name = cfg.name;
      description = cfg.description;
      stackDeclared = cfg.stack;
      stack = resolveDepends layersExport (
        if layersExport ? base then lib.unique ([ "base" ] ++ cfg.stack) else cfg.stack
      );
      layers = layersExport;
    }
    else throw "evalKit: unknown mode '${mode}' (layers|layer|agent)";

  /** Build materialized `.agent/` derivation from explicit modules. */
  materializeAgent =
    { layerModules
    , agentModule
    , harness ? "" # "" | "opencode"
    }:
    import ./materialize.nix {
      inherit pkgs lib skillSrc;
      agent = evalKit {
        inherit layerModules;
        agentModules = [ agentModule ];
        mode = "agent";
      };
      inherit harness;
    };

  /** Build session root store path (layer packages merged for bwrap bind). */
  sessionRootAgent =
    { layerModules
    , agentModule
    }:
    import ./session-root.nix {
      inherit pkgs lib;
      agent = evalKit {
        inherit layerModules;
        agentModules = [ agentModule ];
        mode = "agent";
      };
    };
}
