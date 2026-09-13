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

  # Export a trigger provider without secret values. `auth.env` is the
  # secretspec key NAME only — never a value — so it is safe to ship.
  #
  # `match` is flattened to the keys the matcher consumes: header names stay
  # as-is, JSON paths are prefixed with `payload.`. A provider with neither
  # `auth.header` nor `auth.hmac` would be an open endpoint — throw here
  # because this export is forced by `evalKit` (the submodule `_validated`
  # assertion only fires when someone reads that option).
  exportTriggerProvider = p:
    if p.auth.header == null && p.auth.hmac == null then
      throw "triggerProvider '${p.id}': auth needs at least one of header or hmac (an unverified webhook route is never allowed)."
    else {
      inherit (p) id;
      auth = {
        inherit (p.auth) env;
        header = p.auth.header;
        hmac = if p.auth.hmac == null then null else {
          inherit (p.auth.hmac) header algorithm prefix message;
        };
      };
      routes = map (r: { inherit (r) path; }) p.routes;
      kinds = lib.mapAttrs
        (_: k: {
          match =
            (lib.mapAttrs' (name: v: lib.nameValuePair "payload.${name}" v) k.match.payload)
            // k.match.headers;
          dedup = {
            header = k.dedup.header;
            payload = k.dedup.payload;
          };
          respond = if k.respond == null then null else {
            inherit (k.respond) contentType body;
          };
        })
        p.kinds;
    };

  # Export a trigger. prompt/handler stay as path values (or null) so the
  # materialize derivation picks them up as store inputs when interpolated.
  # `toString` on flake-internal paths drops the store-path context, which
  # makes `cp -a "${t.handler}"` fail in the sandbox — keep paths as paths.
  exportTrigger = n: t: {
    name = n;
    inherit (t) provider kind;
    prompt = t.prompt;
    handler = t.handler;
    session = t.session;
  };

  exportLayer = n: l: {
    name = n;
    inherit (l) description depends enable image;
    packages = map toString l.packages;
    scripts = lib.mapAttrs (_: s: { inherit (s) exec; }) l.scripts;
    skills = map exportSkill l.skills;
    models = exportModels l.models;
    mcp = lib.mapAttrs exportMcp l.mcp;
    services = lib.mapAttrs (_: s: {
      inherit (s) command env;
      ready = s.ready;
      work = if s.work == null then null else {
        inherit (s.work) kind url;
      };
    }) l.services;
    skillLinks = l.skillLinks;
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
    # Keep `source` as a path (same lesson as trigger handlers): `toString`
    # drops store-path context and `cp -a` then fails in the sandbox.
    tools = lib.mapAttrs
      (_: t: { inherit (t) description; source = t.source; })
      l.tools;
    inherit (l) disableNativeTools;
    triggerProvider =
      if l.triggerProvider == null then null
      else exportTriggerProvider l.triggerProvider;
    triggers = lib.mapAttrs exportTrigger l.triggers;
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

  # Collect trigger providers across the stack. Later stack entries win on
  # `id`. Fail if two enabled providers emit the same route path for one agent.
  collectTriggerProviders = layersExport: stack:
    let
      ordered = lib.concatMap
        (n:
          let p = layersExport.${n}.triggerProvider;
          in if p == null then [ ] else [ p ]
        )
        stack;
      byId = lib.foldl' (acc: p: acc // { ${p.id} = p; }) { } ordered;
      all = lib.attrValues byId;
      allPaths = lib.concatMap (p: map (r: r.path) p.routes) all;
      uniquePaths = lib.unique allPaths;
    in
    if builtins.length uniquePaths != builtins.length allPaths then
      throw "triggerProvider: duplicate route paths across providers on the same agent: ${builtins.toJSON allPaths}"
    else byId;

  # Collect triggers across the stack then `agent.triggers`. Later entries
  # win on the same name (same rule as skills). Fail if a trigger's provider
  # or kind is missing from the collected providers. Validation is forced
  # eagerly so unknown provider/kind throws during `evalKit` (not later when
  # a consumer reads the list).
  collectTriggers = layersExport: stack: agentTriggers: providers:
    let
      fromLayers = lib.concatMap
        (n: lib.mapAttrsToList (name: t: t // { inherit name; }) layersExport.${n}.triggers)
        stack;
      fromAgent = lib.mapAttrsToList (name: t: t // { inherit name; }) agentTriggers;
      all = fromLayers ++ fromAgent;
      names = lib.unique (map (t: t.name) all);
      byName = lib.foldl' (acc: t: acc // { ${t.name} = t; }) { } all;
      collected = map (n: byName.${n}) names;
      validate = t:
        if !providers ? ${t.provider} then
          throw "trigger '${t.name}': unknown provider '${t.provider}'"
        else if !(providers.${t.provider}.kinds ? ${t.kind}) then
          throw "trigger '${t.name}': unknown kind '${t.kind}' on provider '${t.provider}'"
        else if (t.prompt != null) == (t.handler != null) then
          throw "trigger '${t.name}': exactly one of prompt or handler must be set"
        else t;
      validated = map validate collected;
      sessionOf = t:
        if (t.session or null) == null || t.session == "" then null else t.session;
      _sessionAgree = lib.foldl'
        (acc: t:
          let
            key = "${t.provider}:${t.kind}";
            s = sessionOf t;
            prev = acc.${key} or null;
          in
          if s == null then acc
          else if prev == null then acc // { ${key} = s; }
          else if prev != s then
            throw "trigger session templates disagree for ${key}: ${prev} vs ${s}"
          else acc
        )
        { }
        validated;
    in
    builtins.deepSeq [ validated _sessionAgree ] validated;

  # Later stack entries win on the same tool name (same rule as skills).
  # Names must be OpenAI/DeepSeek function names: letters, digits, `_`, `-`.
  collectTools = layersExport: stack:
    let
      tools = lib.foldl' (acc: n: acc // layersExport.${n}.tools) { } stack;
      invalid = lib.filter
        (n: builtins.match "[a-zA-Z0-9_-]+" n == null)
        (lib.attrNames tools);
    in
    if invalid != [ ] then
      throw "tool name(s) must match [a-zA-Z0-9_-]+ (OpenAI/DeepSeek function names): ${builtins.toJSON invalid}"
    else tools;

  collectServices = layersExport: stack:
    let
      merged = lib.foldl' (acc: n: acc // layersExport.${n}.services) { } stack;
      workOrder = lib.concatMap
        (n:
          lib.filter
            (name:
              let w = layersExport.${n}.services.${name}.work or null;
              in w != null
            )
            (lib.attrNames layersExport.${n}.services)
        )
        stack;
      lastWork = if workOrder == [ ] then null else lib.last workOrder;
    in
    lib.mapAttrs
      (name: s:
        if lastWork != null && name != lastWork && s.work != null
        then s // { work = null; }
        else s
      )
      merged;

  collectDisableNativeTools = layersExport: stack: agentDisable:
    agentDisable || lib.any (n: layersExport.${n}.disableNativeTools) stack;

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
        triggerProviders = collectTriggerProviders layersExport stack;
        triggers = collectTriggers layersExport stack cfg.triggers triggerProviders;
        tools = collectTools layersExport stack;
        services = collectServices layersExport stack;
        # Force validation eagerly so unknown provider/kind and duplicate
        # provider routes throw during `evalKit` (catchable by `tryEval`),
        # not later when a consumer reads the lazy fields.
        _forceProviders = builtins.deepSeq triggerProviders true;
        _forceTriggers = builtins.deepSeq triggers true;
        _forceTools = builtins.deepSeq tools true;
        _forceServices = builtins.deepSeq services true;
        # `files."triggers/…"` collisions are owned by the triggers entity.
        filesUnderTriggers = lib.concatMap
          (n: lib.filter (f: lib.hasPrefix "triggers/" f.path) layersExport.${n}.files)
          stack;
        filesOk =
          if filesUnderTriggers != [ ] then
            throw "files under triggers/ are owned by triggers: ${builtins.toJSON (map (f: f.path) filesUnderTriggers)}"
          else true;
      in
      assert _forceProviders && _forceTriggers && _forceTools && _forceServices && filesOk;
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
        inherit tools services;
        disableNativeTools = collectDisableNativeTools layersExport stack cfg.disableNativeTools;
        inherit triggerProviders triggers;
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
            priv = (cfg.layers.secretGuard or { privileged = [ ]; }).privileged or [ ];
          in
          {
            enabled = lib.elem "secretGuard" stack;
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
