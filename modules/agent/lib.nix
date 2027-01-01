# Engine library — explicit modules only (no workspace root scan).
# See docs/adr/2026-08-30-flake-architecture-adr.md
{ pkgs, lib }:
let
  optionsModule = import ./options.nix { inherit lib; };
  skillSrc = import ./skill-src.nix { inherit pkgs lib; };

  layerName =
    module:
    if builtins.isAttrs module && module ? name then
      module.name
    else
      throw "compose entry is not a named workspace layer module";

  resolveCompose =
    layers: declared:
    let
      visit =
        name: trail: visiting: done: out:
        if builtins.elem name done then
          { inherit visiting done out; }
        else if builtins.elem name visiting then
          throw "layer cycle: ${lib.concatStringsSep " → " (trail ++ [ name ])}"
        else if !(layers ? ${name}) then
          throw "layer '${name}' is not in this workspace"
        else
          let
            visiting' = visiting ++ [ name ];
            deps = map layerName layers.${name}.compose;
            folded = lib.foldl' (st: dep: visit dep (trail ++ [ name ]) st.visiting st.done st.out) {
              visiting = visiting';
              done = done;
              out = out;
            } deps;
          in
          {
            visiting = lib.filter (x: x != name) folded.visiting;
            done = folded.done ++ [ name ];
            out = folded.out ++ [ name ];
          };
      result = lib.foldl' (st: n: visit n [ ] st.visiting st.done st.out) {
        visiting = [ ];
        done = [ ];
        out = [ ];
      } (map layerName declared);
    in
    [ "base" ] ++ lib.filter (n: n != "base") result.out;

  exportSkill =
    s:
    {
      inherit (s)
        name
        repo
        skill
        rev
        hash
        ;
      path = if s.path == null then null else toString s.path;
    }
    // lib.optionalAttrs (s ? layer) { inherit (s) layer; };

  exportMcp = _: m: {
    inherit (m) command args description;
    secretsScope = m.secretsScope;
    env = m.env;
  };

  # Known context windows, keyed `<provider id>/<model id>` (see the file's
  # `_about`). A layer model without its own `contextWindow` takes the entry for
  # its key, so the Flue service can size the chat's meter and compact on time.
  modelWindows = builtins.removeAttrs (builtins.fromJSON (builtins.readFile ./model-windows.json)) [
    "_about"
  ];

  # A model's price, as the Flue service reads it: nulls (an unset peak, or a
  # peak price that keeps the base one) are left out.
  exportCost =
    c:
    lib.filterAttrs (_: v: v != null) (builtins.removeAttrs c [ "peak" ])
    // lib.optionalAttrs (c.peak != null) {
      peak = lib.filterAttrs (_: v: v != null) c.peak;
    };

  exportModels =
    m:
    {
      default = m.default;
      providers = lib.mapAttrs (providerId: p: {
        inherit (p)
          name
          kind
          baseURL
          apiKeyEnv
          ;
        models = lib.mapAttrs (
          modelId: md:
          let
            known = modelWindows."${providerId}/${modelId}".contextWindow or null;
            window = if md.contextWindow != null then md.contextWindow else known;
          in
          {
            inherit (md) name;
          }
          // lib.optionalAttrs (window != null) { contextWindow = window; }
          // lib.optionalAttrs (md.cost != null) { cost = exportCost md.cost; }
        ) p.models;
      }) m.providers;
    }
    // lib.filterAttrs (_: v: v != null) { inherit (m) effort cacheLifetime; };

  # Export a trigger provider without secret values. `auth.env` is the
  # secretspec key NAME only — never a value — so it is safe to ship.
  #
  # `match` is flattened to the keys the matcher consumes: header names stay
  # as-is, JSON paths are prefixed with `payload.`. A provider with neither
  # `auth.header` nor `auth.hmac` would be an open endpoint — throw here
  # because this export is forced by `lib.eval` (the submodule `_validated`
  # assertion only fires when someone reads that option).
  exportTriggerProvider =
    p:
    if p.auth.header == null && p.auth.hmac == null then
      throw "triggerProvider '${p.id}': auth needs at least one of header or hmac (an unverified webhook route is never allowed)."
    else
      {
        inherit (p) id;
        auth = {
          inherit (p.auth) env;
          header = p.auth.header;
          hmac =
            if p.auth.hmac == null then
              null
            else
              {
                inherit (p.auth.hmac)
                  header
                  algorithm
                  prefix
                  message
                  ;
              }
              // lib.optionalAttrs (p.auth.hmac.timestamp != null) {
                # An unsigned timestamp proves nothing: whoever replays the request
                # would write a fresh one.
                timestamp =
                  if lib.hasInfix "{{headers.${p.auth.hmac.timestamp.header}}}" p.auth.hmac.message then
                    { inherit (p.auth.hmac.timestamp) header toleranceSeconds; }
                  else
                    throw "triggerProvider '${p.id}': auth.hmac.message must contain {{headers.${p.auth.hmac.timestamp.header}}}, the timestamp header it checks.";
              };
        };
        routes = map (r: { inherit (r) path; }) p.routes;
        kinds = lib.mapAttrs (_: k: {
          match =
            (lib.mapAttrs' (name: v: lib.nameValuePair "payload.${name}" v) k.match.payload) // k.match.headers;
          dedup = {
            header = k.dedup.header;
            payload = k.dedup.payload;
          };
          respond =
            if k.respond == null then
              null
            else
              {
                inherit (k.respond) contentType body;
              };
        }) p.kinds;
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
    command = t.command;
    session = t.session;
  };

  exportTty = t: if t == null then null else { inherit (t) command service env; };

  exportHome =
    h:
    if h == null then
      null
    else
      {
        inherit (h) runtimeAccess workspace sessionView;
        service = if h.service == null then null else { inherit (h.service) command stopUnusedAfterMs; };
        artifacts = lib.mapAttrs (_: a: {
          inherit (a)
            archive
            checksums
            platforms
            executable
            files
            ;
        }) h.artifacts;
      };

  exportLayer = layerDirs: n: l: {
    name = n;
    inherit (l)
      description
      image
      contextEnv
      publish
      ;
    tty = exportTty l.tty;
    home = exportHome l.home;
    compose = map layerName l.compose;
    packages = map toString l.packages;
    inherit (l) lifecycle;
    scripts = lib.mapAttrs (_: s: { inherit (s) exec; }) l.scripts;
    skills = map exportSkill l.skills;
    models = exportModels l.models;
    mcp = lib.mapAttrs exportMcp l.mcp;
    services = lib.mapAttrs (_: s: {
      inherit (s) command env;
      ready = s.ready;
      work =
        if s.work == null then
          null
        else
          {
            inherit (s.work) kind url;
          }
          // lib.optionalAttrs (s.work.replay or false) { replay = true; };
      turns = s.turns;
    }) l.services;
    skillLinks = l.skillLinks;
    secrets = lib.mapAttrs (
      _: s:
      {
        inherit (s) description required secret;
        default = s.default;
      }
      // lib.optionalAttrs (s.file != null) {
        inherit (s) file mode;
      }
    ) l.secrets;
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
    tools = lib.mapAttrs (_: t: {
      inherit (t) description;
      source = t.source;
    }) l.tools;
    inherit (l) disableNativeTools conversation chatModules;
    triggerProvider =
      if l.triggerProvider == null then null else exportTriggerProvider l.triggerProvider;
    triggers = lib.mapAttrs exportTrigger l.triggers;
    dir = if l.source != null then toString l.source else layerDirs.${n} or "";
  };

  # Later compose entries win on the same skill name; first-seen order is kept.
  collectSkills =
    layersExport: compose:
    let
      ordered = lib.concatMap (n: map (s: s // { layer = n; }) layersExport.${n}.skills) compose;
      names = lib.unique (map (s: s.name) ordered);
      byName = lib.foldl' (acc: s: acc // { ${s.name} = s; }) { } ordered;
    in
    map (n: byName.${n}) names;

  inherit (import ./collect.nix { inherit lib; })
    collectHooks
    collectModels
    collectTools
    collectConversation
    collectDisableNativeTools
    ;

  # Session-context→env mappings across the compose then the agent overlay.
  # Later compose entries win on the same env name; the agent overlay wins last.
  collectContextEnv =
    layersExport: compose: agentContextEnv:
    (lib.foldl' (acc: n: acc // layersExport.${n}.contextEnv) { } compose) // agentContextEnv;

  # The terminal surface: the last compose entry that declares one, then the
  # agent overlay.
  collectTty =
    layersExport: compose: agentTty:
    let
      declared = lib.filter (t: t != null) (map (n: layersExport.${n}.tty) compose);
    in
    if agentTty != null then
      exportTty agentTty
    else if declared == [ ] then
      null
    else
      lib.last declared;

  # The personal-home declaration, chosen like the terminal surface.
  collectHome =
    layersExport: compose: agentHome:
    let
      declared = lib.filter (h: h != null) (map (n: layersExport.${n}.home) compose);
    in
    if agentHome != null then
      exportHome agentHome
    else if declared == [ ] then
      null
    else
      lib.last declared;

  # Collect trigger providers across the compose. Later compose entries win on
  # `id`. Fail if two enabled providers emit the same route path for one agent.
  collectTriggerProviders =
    layersExport: compose:
    let
      ordered = lib.concatMap (
        n:
        let
          p = layersExport.${n}.triggerProvider;
        in
        if p == null then [ ] else [ p ]
      ) compose;
      byId = lib.foldl' (acc: p: acc // { ${p.id} = p; }) { } ordered;
      all = lib.attrValues byId;
      allPaths = lib.concatMap (p: map (r: r.path) p.routes) all;
      uniquePaths = lib.unique allPaths;
    in
    if builtins.length uniquePaths != builtins.length allPaths then
      throw "triggerProvider: duplicate route paths across providers on the same agent: ${builtins.toJSON allPaths}"
    else
      byId;

  # Collect triggers across the compose then `agent.triggers`. Later entries
  # win on the same name (same rule as skills). Fail if a trigger's provider
  # or kind is missing from the collected providers. Validation is forced
  # eagerly so unknown provider/kind throws during `lib.eval` (not later when
  # a consumer reads the list).
  collectTriggers =
    layersExport: compose: agentTriggers: providers:
    let
      fromLayers = lib.concatMap (
        n: lib.mapAttrsToList (name: t: t // { inherit name; }) layersExport.${n}.triggers
      ) compose;
      fromAgent = lib.mapAttrsToList (name: t: t // { inherit name; }) agentTriggers;
      all = fromLayers ++ fromAgent;
      names = lib.unique (map (t: t.name) all);
      byName = lib.foldl' (acc: t: acc // { ${t.name} = t; }) { } all;
      collected = map (n: byName.${n}) names;
      validate =
        t:
        if !providers ? ${t.provider} then
          throw "trigger '${t.name}': unknown provider '${t.provider}'"
        else if !(providers.${t.provider}.kinds ? ${t.kind}) then
          throw "trigger '${t.name}': unknown kind '${t.kind}' on provider '${t.provider}'"
        else if (t.prompt != null) == (t.handler != null) then
          throw "trigger '${t.name}': exactly one of prompt or handler must be set"
        else
          t;
      validated = map validate collected;
      sessionOf = t: if (t.session or null) == null || t.session == "" then null else t.session;
      _sessionAgree = lib.foldl' (
        acc: t:
        let
          key = "${t.provider}:${t.kind}";
          s = sessionOf t;
          prev = acc.${key} or null;
        in
        if s == null then
          acc
        else if prev == null then
          acc // { ${key} = s; }
        else if prev != s then
          throw "trigger session templates disagree for ${key}: ${prev} vs ${s}"
        else
          acc
      ) { } validated;
    in
    builtins.deepSeq [ validated _sessionAgree ] validated;

  mergeService =
    prev: next:
    let
      pick = field: if next.${field} or null != null then next.${field} else prev.${field} or null;
    in
    {
      command = pick "command";
      env = (prev.env or { }) // (next.env or { });
      ready = pick "ready";
      work = pick "work";
      turns = pick "turns";
    };

  foldServices =
    acc: incoming:
    lib.foldl' (
      acc2: name:
      acc2
      // {
        ${name} = if acc2 ? ${name} then mergeService acc2.${name} incoming.${name} else incoming.${name};
      }
    ) acc (lib.attrNames incoming);

  collectServices =
    layersExport: compose: agentOverlay:
    let
      merged = lib.foldl' (acc: n: foldServices acc (layersExport.${n}.services or { })) { } compose;
      withAgent = foldServices merged agentOverlay;
      workOrder = lib.concatMap (
        n:
        lib.filter (
          name:
          let
            w = layersExport.${n}.services.${name}.work or null;
          in
          w != null
        ) (lib.attrNames layersExport.${n}.services)
      ) compose;
      overlayWork = lib.filter (name: (agentOverlay.${name}.work or null) != null) (
        lib.attrNames agentOverlay
      );
      lastWork =
        if overlayWork != [ ] then
          lib.last overlayWork
        else if workOrder == [ ] then
          null
        else
          lib.last workOrder;
      stripped = lib.mapAttrs (
        name: s: if lastWork != null && name != lastWork && s.work != null then s // { work = null; } else s
      ) withAgent;
    in
    lib.mapAttrs (
      name: s: if s.command == null then throw "service '${name}' has no command" else s
    ) stripped;

  harnessLib = import ../harness { inherit lib; };

  evalModules' =
    {
      layerModules ? { },
      agentModules ? [ ],
    }:
    let
      layerOptions =
        name:
        (import ./layer.nix { inherit lib; }) {
          inherit name;
          config = { };
        };
      layerConfigs = lib.mapAttrs (
        name: module:
        let
          evaluated = lib.evalModules {
            modules = [
              (layerOptions name)
              module
            ];
            specialArgs = {
              inherit pkgs;
              layers = layerConfigs;
            };
          };
        in
        evaluated.config // { inherit name; }
      ) layerModules;
    in
    {
      evaled = lib.evalModules {
        modules = [ optionsModule ] ++ agentModules;
        specialArgs = {
          inherit pkgs;
          layers = layerConfigs;
        };
      };
      layers = layerConfigs;
    };
in
rec {
  inherit optionsModule skillSrc;

  eval =
    {
      layerModules ? { },
      layerDirs ? { },
      agentModules ? [ ],
      mode ? "agent",
      name ? "",
    }:
    let
      evaluated = evalModules' { inherit layerModules agentModules; };
      evaled = evaluated.evaled;
      cfg = evaled.config.agent;
      layersExport = lib.mapAttrs (exportLayer layerDirs) evaluated.layers;
    in
    if mode == "layers" then
      builtins.deepSeq layersExport layersExport
    else if mode == "layer" then
      if name == "" then
        throw "eval: mode=layer requires name"
      else if !(layersExport ? ${name}) then
        throw "eval: unknown layer '${name}'"
      else
        layersExport.${name}
    else if mode == "agent" then
      let
        composeDeclared = map layerName cfg.compose;
        compose = resolveCompose evaluated.layers cfg.compose;
        triggerProviders = collectTriggerProviders layersExport compose;
        triggers = collectTriggers layersExport compose cfg.triggers triggerProviders;
        tools = collectTools layersExport compose;
        services = collectServices layersExport compose cfg.services;
        skills = collectSkills layersExport compose;
        hooks = collectHooks layersExport compose;
        models = collectModels layersExport compose (exportModels cfg.models);
        # Later layers win on the same server name, as in materialize.nix.
        mcp = lib.foldl' (acc: n: acc // layersExport.${n}.mcp) { } compose;
        disableNativeTools = collectDisableNativeTools layersExport compose cfg.disableNativeTools;
        conversation = collectConversation layersExport compose cfg.conversation;
        keepPaths = lib.unique (
          lib.concatMap (n: layersExport.${n}.lifecycle.keepPaths) compose ++ cfg.lifecycle.keepPaths
        );
        lifecycle = {
          inherit (cfg.lifecycle) idleTimeoutMs recycleAfterMs persistentHome;
          inherit keepPaths;
        }
        # Only when set, so an agent without a limit keeps its artifact as is.
        // lib.optionalAttrs (cfg.lifecycle.retentionMs != 0) {
          inherit (cfg.lifecycle) retentionMs;
        };
        generatedLayers = lib.genAttrs compose (
          n:
          let
            base = layersExport.${n};
            generator = evaluated.layers.${n}.materializeGenerator;
            generated =
              if generator == null then
                {
                  files = { };
                  sourceFiles = { };
                  skillLinks = [ ];
                  links = { };
                  copies = { };
                  initCapture = [ ];
                }
              else
                generator {
                  inherit
                    lib
                    hooks
                    models
                    tools
                    mcp
                    disableNativeTools
                    conversation
                    ;
                };
            textFiles = lib.mapAttrsToList (path: content: {
              inherit path;
              source = toString (pkgs.writeText (builtins.baseNameOf path) content);
              mergeable = false;
            }) (generated.files or { });
            sourceFiles = lib.mapAttrsToList (path: source: {
              inherit path;
              source = toString source;
              mergeable = false;
            }) (generated.sourceFiles or { });
          in
          base
          // {
            files = base.files ++ textFiles ++ sourceFiles;
            skillLinks = base.skillLinks ++ (generated.skillLinks or [ ]);
            links = generated.links or { };
            copies = generated.copies or { };
            initCapture = generated.initCapture or [ ];
          }
        );
        # Force validation eagerly so unknown provider/kind and duplicate
        # provider routes throw during `lib.eval` (catchable by `tryEval`),
        # not later when a consumer reads the lazy fields.
        _forceProviders = builtins.deepSeq triggerProviders true;
        _forceTriggers = builtins.deepSeq triggers true;
        _forceTools = builtins.deepSeq tools true;
        _forceServices = builtins.deepSeq services true;
        # `files."triggers/…"` collisions are owned by the triggers entity.
        filesUnderTriggers = lib.concatMap (
          n: lib.filter (f: lib.hasPrefix "triggers/" f.path) generatedLayers.${n}.files
        ) compose;
        filesOk =
          if filesUnderTriggers != [ ] then
            throw "files under triggers/ are owned by triggers: ${
              builtins.toJSON (map (f: f.path) filesUnderTriggers)
            }"
          else
            true;
      in
      assert _forceProviders && _forceTriggers && _forceTools && _forceServices && filesOk;
      {
        name = cfg.name;
        description = cfg.description;
        avatar = cfg.avatar;
        publish = cfg.publish;
        inherit lifecycle;
        inherit composeDeclared compose;
        layers = generatedLayers;
        inherit skills hooks models;
        inherit tools services;
        contextEnv = collectContextEnv layersExport compose cfg.contextEnv;
        tty = collectTty layersExport compose cfg.tty;
        home = collectHome layersExport compose cfg.home;
        inherit disableNativeTools;
        inherit triggerProviders triggers;
        harnesses = harnessLib.names;
        secretGuard =
          let
            sortUnique = xs: lib.sort (a: b: a < b) (lib.unique xs);
            protect = lib.concatMap (
              n: lib.attrNames (lib.filterAttrs (_: s: s.secret) layersExport.${n}.secrets)
            ) compose;
            priv = (evaluated.layers."secret-guard" or { privileged = [ ]; }).privileged or [ ];
          in
          {
            enabled = lib.elem "secret-guard" compose;
            protect = sortUnique protect;
            privileged = sortUnique priv;
          };
      }
    else
      throw "eval: unknown mode '${mode}' (layers|layer|agent)";

  /**
    Build materialized `.agent/` derivation from explicit modules.
  */
  materializeAgent =
    {
      layerModules,
      layerDirs ? { },
      agentModule,
      skipInit ? false,
      ...
    }:
    import ./materialize.nix {
      inherit
        pkgs
        lib
        skillSrc
        skipInit
        ;
      agent = eval {
        inherit layerModules layerDirs;
        agentModules = [ agentModule ];
        mode = "agent";
      };
    };

  /**
    Build session root store path (layer packages merged for bwrap bind).
  */
  sessionRootAgent =
    {
      layerModules,
      layerDirs ? { },
      agentModule,
    }:
    let
      agent = eval {
        inherit layerModules layerDirs;
        agentModules = [ agentModule ];
        mode = "agent";
      };
      evaled = evalModules' {
        inherit layerModules;
        agentModules = [ agentModule ];
      };
      composeLayers = map (n: evaled.layers.${n}) agent.compose;
      packages = lib.unique (
        lib.concatMap (l: l.packages) composeLayers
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

  /**
    Session root for one layer's packages (binary-cache publish unit).
  */
  sessionRootLayer =
    {
      layerModules,
      name,
    }:
    let
      evaled = evalModules' { inherit layerModules; };
      layer = evaled.layers.${name};
    in
    import ./session-root.nix {
      inherit pkgs;
      name = "kit-layer-${name}-root";
      packages = layer.packages;
    };
}
