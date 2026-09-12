# Engine library — explicit modules only (no workspace root scan).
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
  } // lib.optionalAttrs (s ? layer) { inherit (s) layer; };

  exportMcp = _: m: {
    inherit (m) command args description;
    secretsScope = m.secretsScope;
    env = m.env;
  };

  exportModels = m: {
    default = m.default;
    providers = lib.mapAttrs
      (_: p: {
        inherit (p) name kind baseURL apiKeyEnv;
        models = lib.mapAttrs (_: md: { inherit (md) name; }) p.models;
      })
      m.providers;
  };

  exportLayer = n: l: {
    name = n;
    inherit (l) description depends enable image;
    packages = map toString l.packages;
    scripts = lib.mapAttrs (_: s: { inherit (s) exec; }) l.scripts;
    skills = map exportSkill l.skills;
    models = exportModels l.models;
    mcp = lib.mapAttrs exportMcp l.mcp;
    secrets = lib.mapAttrs
      (_: s: {
        inherit (s) description required secret;
        default = s.default;
      })
      l.secrets;
    privileged = l.privileged;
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

  # Later stack entries win on the same skill name; first-seen order is kept.
  collectSkills = layersExport: stack:
    let
      ordered = lib.concatMap
        (n: map (s: s // { layer = n; }) layersExport.${n}.skills)
        stack;
      names = lib.unique (map (s: s.name) ordered);
      byName = lib.foldl' (acc: s: acc // { ${s.name} = s; }) { } ordered;
    in
    map (n: byName.${n}) names;

  collectHooks = layersExport: stack:
    lib.concatMap
      (n: map (h: h // { layer = n; }) layersExport.${n}.hooks)
      stack;

  collectModels = layersExport: stack:
    lib.foldl'
      (acc: n:
        let m = layersExport.${n}.models;
        in {
          default = if m.default != null then m.default else acc.default;
          providers = acc.providers // m.providers;
        }
      )
      { default = null; providers = { }; }
      stack;

  harnessLib = import ../harness { inherit lib; };

  evalModules' = { layerModules, agentModules ? [ ] }:
    lib.evalModules {
      modules = [ optionsModule ] ++ layerModules ++ agentModules;
      specialArgs = { inherit pkgs; };
    };
in
rec {
  inherit optionsModule skillSrc;

  /**
    Evaluate layer and agent modules.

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
    else if mode == "agent" then
      let
        stack = resolveDepends layersExport (
          if layersExport ? base then lib.unique ([ "base" ] ++ cfg.stack) else cfg.stack
        );
      in
      {
        name = cfg.name;
        description = cfg.description;
        avatar = cfg.avatar;
        stackDeclared = cfg.stack;
        inherit stack;
        layers = layersExport;
        skills = collectSkills layersExport stack;
        hooks = collectHooks layersExport stack;
        models = collectModels layersExport stack;
        harnesses = harnessLib.names;
        secretGuard =
          let
            sortUnique = xs: lib.sort (a: b: a < b) (lib.unique xs);
            protect = lib.concatMap
              (n:
                lib.attrNames (
                  lib.filterAttrs (_: s: s.secret) layersExport.${n}.secrets
                )
              )
              stack;
            priv = (cfg.layers.secret-guard or { privileged = [ ]; }).privileged or [ ];
          in
          {
            enabled = lib.elem "secret-guard" stack;
            protect = sortUnique protect;
            privileged = sortUnique priv;
          };
      }
    else throw "evalKit: unknown mode '${mode}' (layers|layer|agent)";

  /** Build materialized `.agent/` derivation from explicit modules. */
  materializeAgent =
    { layerModules
    , agentModule
    , harness ? "" # ignored: every supported harness is always applied
    }:
    import ./materialize.nix {
      inherit pkgs lib skillSrc;
      agent = evalKit {
        inherit layerModules;
        agentModules = [ agentModule ];
        mode = "agent";
      };
    };

  /** Build session root store path (layer packages merged for bwrap bind). */
  sessionRootAgent =
    { layerModules
    , agentModule
    }:
    let
      agent = evalKit {
        inherit layerModules;
        agentModules = [ agentModule ];
        mode = "agent";
      };
      evaled = evalModules' { inherit layerModules; agentModules = [ agentModule ]; };
      stackLayers = map (n: evaled.config.agent.layers.${n}) agent.stack;
      packages = lib.unique (
        lib.concatMap (l: l.packages) stackLayers
        ++ [
          pkgs.bashInteractive
          pkgs.coreutils
          pkgs.bubblewrap
          pkgs.util-linux
        ]
      );
    in
    import ./session-root.nix {
      inherit pkgs packages;
      name = "kit-agent-${agent.name}-root";
    };

  /** Session root for one layer's packages (binary-cache publish unit). */
  sessionRootLayer =
    { layerModules
    , name
    }:
    let
      evaled = evalModules' { inherit layerModules; };
      layer = evaled.config.agent.layers.${name};
    in
    import ./session-root.nix {
      inherit pkgs;
      name = "kit-layer-${name}-root";
      packages = layer.packages;
    };
}
