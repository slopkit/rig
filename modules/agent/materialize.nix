# materialize.nix — build `.agent/` as a Nix derivation.
# Called via lib.materializeAgent (flake); do not invoke with --argstr root.
#
#   lib.materializeAgent { inherit pkgs; layerModules = […]; agentModule = …; }
#
{
  pkgs,
  lib,
  skillSrc,
  agent, # from lib.eval mode=agent
  skipInit ? false,
}:
let
  name = agent.name;
  composeLayers = map (n: agent.layers.${n} // { name = n; }) agent.compose;
  harnessLib = import ../harness { inherit lib; };
  appliedHarnesses = harnessLib.apply {
    inherit agent;
    inherit (agent) skills hooks models;
  };

  netKey =
    n:
    if n ? domain then
      "domain:${n.domain}"
    else if n ? ip then
      "ip:${n.ip}"
    else if n ? cidr then
      "cidr:${n.cidr}"
    else
      builtins.toJSON n;

  # Validate selectors (fail the build on malformed entries).
  validateNet =
    kind: n:
    let
      keys = lib.filter (k: n ? ${k} && n.${k} != null && n.${k} != "") [
        "domain"
        "ip"
        "cidr"
      ];
    in
    if builtins.length keys != 1 then
      throw "malformed sandbox network.${kind}: need exactly one of domain, ip, cidr (${builtins.toJSON n})"
    else if n ? domain && (n.domain == "" || builtins.match ".*[[:space:]].*" n.domain != null) then
      throw "malformed sandbox network.${kind} domain: '${n.domain}'"
    else if n ? cidr && !(lib.hasInfix "/" n.cidr) then
      throw "malformed sandbox network.${kind} cidr (expected prefix/len): '${n.cidr}'"
    else
      n;

  validateFs = kind: p: if p == "" then throw "malformed sandbox fs.${kind}: empty path" else p;

  mergeSandbox =
    layers:
    let
      step =
        acc: layer:
        let
          s = layer.sandbox;
          allowNet = map (validateNet "allow") s.networkAllow;
          denyNet = map (validateNet "deny") s.networkDeny;
          allowFs = map (validateFs "writeAllow") s.fsWriteAllow;
          denyFs = map (validateFs "writeDeny") s.fsWriteDeny;
          addAllow =
            fold: item:
            let
              k = netKey item;
            in
            fold
            // {
              allow = (lib.filterAttrs (kk: _: kk != k) fold.allow) // {
                ${k} = item;
              };
              deny = lib.filterAttrs (kk: _: kk != k) fold.deny;
            };
          addDeny =
            fold: item:
            let
              k = netKey item;
            in
            fold
            // {
              deny = fold.deny // {
                ${k} = item;
              };
              allow = lib.filterAttrs (kk: _: kk != k) fold.allow;
            };
          afterNet = lib.foldl' addDeny (lib.foldl' addAllow {
            allow = acc.allow;
            deny = acc.deny;
          } allowNet) denyNet;
          afterFsAllow =
            lib.foldl'
              (fs: p: {
                allow = (lib.filter (x: x != p) fs.allow) ++ [ p ];
                deny = lib.filter (x: x != p) fs.deny;
              })
              {
                allow = acc.fsAllow;
                deny = acc.fsDeny;
              }
              allowFs;
          afterFs = lib.foldl' (fs: p: {
            allow = lib.filter (x: x != p) fs.allow;
            deny = (lib.filter (x: x != p) fs.deny) ++ [ p ];
          }) afterFsAllow denyFs;
        in
        {
          allow = afterNet.allow;
          deny = afterNet.deny;
          fsAllow = afterFs.allow;
          fsDeny = afterFs.deny;
        };
      merged = lib.foldl' step {
        allow = { };
        deny = { };
        fsAllow = [ ];
        fsDeny = [ ];
      } layers;
    in
    {
      networkAllow = lib.attrValues merged.allow;
      networkDeny = lib.attrValues merged.deny;
      fsWriteAllow = lib.unique merged.fsAllow;
      fsWriteDeny = lib.unique merged.fsDeny;
    };

  sandbox = mergeSandbox composeLayers;

  # Union of layer packages (compose order, unique) → env for attach PATH.
  allPackages = lib.unique (lib.concatMap (l: l.packages) composeLayers);
  packagesEnv =
    if allPackages == [ ] then
      null
    else
      pkgs.buildEnv {
        name = "kit-agent-${name}-packages";
        paths = allPackages;
        pathsToLink = [ "/bin" ];
      };

  # Same package set as sessionRootAgent. Init bwrap-binds this at / so
  # /lib/node_modules and /bin match a running session.
  initSessionRoot = import ./session-root.nix {
    inherit pkgs;
    name = "kit-agent-${name}-init-root";
    packages = lib.unique (
      allPackages
      ++ [
        pkgs.bashInteractive
        pkgs.coreutils
        pkgs.bubblewrap
        pkgs.util-linux
      ]
    );
  };

  # Harness modules (always applied, e.g. Claude) contribute their own runtime
  # state dirs on top of the composed layers + agent.
  harnessKeepPaths = lib.unique (
    lib.concatMap (h: (h.lifecycle or { }).keepPaths or [ ]) appliedHarnesses
  );

  runtimeJson = builtins.toJSON (
    { }
    // lib.optionalAttrs (packagesEnv != null) {
      path = "${packagesEnv}/bin";
    }
    // {
      lifecycle = agent.lifecycle // {
        keepPaths = lib.unique (agent.lifecycle.keepPaths ++ harnessKeepPaths);
      };
    }
    // {
      contextEnv = agent.contextEnv;
    }
    // lib.optionalAttrs ((agent.tty or null) != null) {
      inherit (agent) tty;
    }
    // lib.optionalAttrs ((agent.home or null) != null) {
      inherit (agent) home;
    }
  );

  # Collect file contributions in compose order.
  contributions = lib.concatMap (
    layer:
    map (f: {
      inherit (f) path source mergeable;
      layer = layer.name;
      content = builtins.readFile f.source;
    }) layer.files
  ) composeLayers;

  mergeablePaths = lib.unique (
    [ "AGENTS.md" ] ++ map (c: c.path) (lib.filter (c: c.mergeable) contributions)
  );

  isMergeable = path: lib.elem path mergeablePaths || lib.elem (baseNameOf path) mergeablePaths;

  # Group by path preserving order.
  byPath = lib.foldl' (
    acc: c: acc // { ${c.path} = (acc.${c.path} or [ ]) ++ [ c ]; }
  ) { } contributions;

  mergeOne =
    path: items:
    if isMergeable path then
      lib.concatMapStrings (
        c: "<!-- rig:layer:${c.layer} -->\n${lib.removeSuffix "\n" c.content}\n\n"
      ) items
    else
      let
        first = builtins.head items;
        conflict = lib.findFirst (c: c.content != first.content) null (builtins.tail items);
      in
      if conflict != null then
        throw "conflict: ${path} differs between layers '${first.layer}' and '${conflict.layer}'"
      else
        first.content;

  mergedFiles = lib.mapAttrs mergeOne byPath;

  # MCP: later layers win on same server name.
  mcpMerged = lib.foldl' (acc: layer: acc // layer.mcp) { } composeLayers;

  mcpJson = builtins.toJSON {
    mcpServers = lib.mapAttrs (_: m: {
      inherit (m) command args;
      env = m.env;
      secretsScope = m.secretsScope;
    }) mcpMerged;
  };

  servicesJson =
    builtins.toJSON {
      services = lib.mapAttrs (
        name: s:
        {
          inherit (s) command env;
          privileged = lib.elem "service:${name}" (agent.secretGuard.privileged or [ ]);
        }
        // lib.optionalAttrs (s.ready != null) { ready = s.ready; }
        // lib.optionalAttrs ((s.turns or null) != null) { inherit (s) turns; }
        // lib.optionalAttrs (s.work != null) {
          work =
            if s.work.kind == "http" then
              {
                kind = "http";
                url = s.work.url;
              }
              // lib.optionalAttrs (s.work.replay or false) { replay = true; }
            else
              { kind = "acp"; };
        }
      ) agent.services;
    }
    + "\n";

  hasWork = lib.any (s: s.work != null) (lib.attrValues agent.services);
  harnessJson = builtins.toJSON { mode = "service"; } + "\n";

  sandboxJson = builtins.toJSON sandbox;
  enforceJson = builtins.toJSON {
    mode = "default-deny";
    backend = "nix";
    note = "Best-effort host controls; Firecracker enforces via guest net/LSM when VMM is wired.";
    policy = sandbox;
  };
  composeJson = builtins.toJSON {
    inherit (agent) name description avatar;
    compose = agent.compose;
    composeDeclared = agent.composeDeclared;
    skills = map (s: s.name) agent.skills;
    skillEntities = map (s: {
      inherit (s)
        name
        layer
        repo
        skill
        ;
    }) agent.skills;
    harnesses = agent.harnesses;
    mcpServers = lib.attrNames mcpMerged;
    materializedBy = "modules/agent/materialize.nix";
  };

  # Trigger catalogs. `trigger-providers.json` carries no secret values
  # (auth.env is the secretspec key name only). `triggers.json` lists each
  # trigger with prompt/handler as paths relative to the agent root.
  triggerProvidersJson = builtins.toJSON {
    providers = agent.triggerProviders;
  };
  triggersJson = builtins.toJSON {
    triggers = map (t: {
      inherit (t) name provider kind;
      prompt = if t.prompt == null then null else "triggers/prompts/${t.name}.md";
      # Handler is an argv command run inside the session sandbox (Q28(2)).
      handler =
        if t.command != null then
          t.command
        else if t.handler != null then
          [
            "qjs"
            "./triggers/handlers/${t.name}.js"
          ]
        else
          null;
      session = t.session;
    }) agent.triggers;
  };

  # Prompt files are copied raw (Mustache is rendered by the runtime, not here).
  # Handler files are copied as `.js` (run by QuickJS per the trigger layer).
  triggerPromptCopies = lib.concatMapStrings (
    t:
    lib.optionalString (t.prompt != null) ''
      mkdir -p "$out/triggers/prompts"
      cp -a "${t.prompt}" "$out/triggers/prompts/${t.name}.md"
    ''
  ) agent.triggers;

  triggerHandlerCopies = lib.concatMapStrings (
    t:
    lib.optionalString (t.handler != null) ''
      mkdir -p "$out/triggers/handlers"
      cp -a "${t.handler}" "$out/triggers/handlers/${t.name}.js"
    ''
  ) agent.triggers;

  # Compiled here, so the runtime serves what the image holds and nothing else
  # builds. `chat-modules/` exists only in an image that has some.
  chatModuleBuilds = lib.concatStrings (
    lib.imap0
      (i: m: ''
        mkdir -p "$out/chat-modules"
        ${pkgs.esbuild}/bin/esbuild --loader=tsx --format=esm --target=es2022 --minify \
          --jsx=transform --jsx-factory=createElement --jsx-fragment=Fragment \
          < "${m.source}" > "$out/chat-modules/${lib.fixedWidthNumber 2 i}-${m.layer}.js"
      '')
      (
        lib.concatMap (
          layer:
          map (source: {
            inherit source;
            layer = layer.name;
          }) (layer.chatModules or [ ])
        ) composeLayers
      )
  );

  escapeToml = s: lib.replaceStrings [ "\\" "\"" ] [ "\\\\" "\\\"" ] s;

  tomlSecretLine =
    name: s:
    let
      def = lib.optionalString (s.default != null) ", default = \"${escapeToml s.default}\"";
    in
    "${name} = { description = \"${escapeToml s.description}\", required = ${
      if s.required then "true" else "false"
    }${def} }\n";

  tomlSecretDevLine =
    name: s:
    let
      def = if s.default != null then s.default else "";
      defPart = lib.optionalString (def != "") ", default = \"${escapeToml def}\"";
    in
    "${name} = { description = \"${escapeToml s.description}\", required = false${defPart} }\n";

  layerSecretspecToml =
    layer:
    let
      names = lib.attrNames layer.secrets;
    in
    if names == [ ] then
      null
    else
      "[project]\nname = \"layer-${layer.name}\"\nrevision = \"1.0\"\n\n[profiles.default]\n"
      + lib.concatStrings (lib.mapAttrsToList tomlSecretLine layer.secrets)
      + "\n[profiles.development]\n"
      + lib.concatStrings (lib.mapAttrsToList tomlSecretDevLine layer.secrets)
      + "\n[scopes.${layer.name}]\nsecrets = [${lib.concatMapStringsSep ", " (n: "\"${n}\"") names}]\n";

  secretspecExtends = lib.concatMap (
    layer:
    let
      toml = layerSecretspecToml layer;
    in
    if toml == null then
      [ ]
    else
      [
        {
          layer = layer.name;
          toml = toml;
        }
      ]
  ) composeLayers;

  # `extends` belongs to `[project]`, and secretspec rejects a manifest with no
  # `profiles` table at all — an empty `[profiles.development]` is enough, the
  # declarations come from the extended layer manifests. The runtime loads
  # this file with the secretspec SDK (webhook auth + handler env), so it has to
  # be a manifest the SDK accepts, not a note about the extends chain.
  secretspecToml =
    if secretspecExtends == [ ] then
      null
    else
      "# Generated by rig materialize (Nix)\n"
      + "[project]\nname = \"agent-${escapeToml agent.name}\"\nrevision = \"1.0\"\n"
      + "extends = [${
        lib.concatStringsSep ", " (map (e: ''"./secrets/${e.layer}.secretspec.toml"'') secretspecExtends)
      }]\n"
      + "\n[profiles.default]\n\n[profiles.development]\n";

  # File secrets (`secrets.X = { file = …; mode = …; }`): name → { file, mode }
  # for the runtime, which writes the value into the session home instead of
  # exporting it. The first layer in compose order that declares a name wins,
  # as for the secretspec manifest.
  secretFiles = lib.foldl' (
    acc: layer:
    let
      files = lib.mapAttrs (_: s: { inherit (s) file mode; }) (
        lib.filterAttrs (_: s: (s.file or null) != null) layer.secrets
      );
      checked = lib.mapAttrs (
        n: f:
        if lib.hasPrefix "/" f.file || lib.elem ".." (lib.splitString "/" f.file) then
          throw "secret ${n}: file must be a relative path inside the home, got ${f.file}"
        else
          f
      ) files;
    in
    checked // acc
  ) { } composeLayers;

  secretGuardJson = builtins.toJSON {
    enabled = agent.secretGuard.enabled or false;
    protect = agent.secretGuard.protect or [ ];
    privileged = agent.secretGuard.privileged or [ ];
  };

  # Native skills — local path or fetchFromGitHub (rev + sha256).
  skillCopies = map (
    s:
    let
      dest = "skills/${s.name}";
      resolved = skillSrc.resolveSkillSrc s;
      src =
        if builtins.isString resolved || builtins.isPath resolved then
          builtins.path {
            path = resolved;
            name = "skill-${s.layer}-${s.name}";
          }
        else
          resolved;
      refJson = builtins.toJSON {
        inherit (s)
          repo
          skill
          rev
          hash
          layer
          ;
        resolve = "pkgs.fetchFromGitHub";
        fetched = s.repo != null;
      };
    in
    ''
      mkdir -p "$out/${dest}"
      if [ -d "${src}" ]; then
        cp -a "${src}"/. "$out/${dest}"/
      else
        cp -a "${src}" "$out/${dest}/SKILL.md"
      fi
      chmod -R u+w "$out/${dest}"
      ${lib.optionalString (s.repo != null) ''
        printf '%s\n' ${lib.escapeShellArg refJson} > "$out/${dest}/skill-ref.json"
      ''}
    ''
  ) agent.skills;

  secretCopies = lib.concatMapStrings (e: ''
    mkdir -p "$out/secrets"
    printf '%s' ${lib.escapeShellArg e.toml} > "$out/secrets/${e.layer}.secretspec.toml"
  '') secretspecExtends;

  fileWrites = lib.concatStrings (
    lib.mapAttrsToList (path: content: ''
      mkdir -p "$out/$(dirname ${lib.escapeShellArg path})"
      printf '%s' ${lib.escapeShellArg content} > "$out/"${lib.escapeShellArg path}
    '') mergedFiles
  );

  harnessFileWrites = lib.concatMapStrings (
    h:
    lib.concatStrings (
      lib.mapAttrsToList (path: content: ''
        mkdir -p "$out/$(dirname ${lib.escapeShellArg path})"
        printf '%s' ${lib.escapeShellArg content} > "$out/"${lib.escapeShellArg path}
      '') h.files
    )
  ) appliedHarnesses;

  harnessSkillLinks = lib.concatMapStrings (
    h:
    lib.concatMapStrings (dest: ''
      mkdir -p "$out/$(dirname ${lib.escapeShellArg dest})"
      ln -sfn ${lib.escapeShellArg (harnessLib.skillLinkTarget dest)} "$out/"${lib.escapeShellArg dest}
    '') h.skillLinks
  ) appliedHarnesses;

  layerSkillLinks = lib.concatMapStrings (
    layer:
    lib.concatMapStrings (dest: ''
      mkdir -p "$out/$(dirname ${lib.escapeShellArg dest})"
      ln -sfn ${lib.escapeShellArg (harnessLib.skillLinkTarget dest)} "$out/"${lib.escapeShellArg dest}
    '') layer.skillLinks
  ) composeLayers;

  layerStoreLinks = lib.concatMapStrings (
    layer:
    lib.concatStrings (
      lib.mapAttrsToList (dest: target: ''
        mkdir -p "$out/$(dirname ${lib.escapeShellArg dest})"
        ln -sfn ${lib.escapeShellArg target} "$out/"${lib.escapeShellArg dest}
      '') (layer.links or { })
    )
  ) composeLayers;

  # Dest → store path. The tree stays a symlink here so the NAR stays
  # small; session create reflink-copies it into a writable $HOME.
  copiedTrees = lib.foldl' (acc: layer: acc // (layer.copies or { })) { } composeLayers;
  initCapture = lib.unique (lib.concatMap (layer: layer.initCapture or [ ]) composeLayers);
  initServices = lib.filterAttrs (_: s: s.ready != null && s.ready.tcp != null) agent.services;
  needInit = !skipInit && initServices != { };
  copiesJson = builtins.toJSON (lib.mapAttrs (_: t: toString t) copiedTrees);

  layerStoreCopies =
    lib.optionalString (copiedTrees != { }) ''
      printf '%s\n' ${lib.escapeShellArg copiesJson} > "$out/copies.json"
    ''
    + lib.concatStrings (
      lib.mapAttrsToList (dest: target: ''
        mkdir -p "$out/$(dirname ${lib.escapeShellArg dest})"
        ln -sfn ${lib.escapeShellArg (toString target)} "$out/"${lib.escapeShellArg dest}
      '') copiedTrees
    );

  writeAgent =
    pkgs.runCommand "kit-agent-${name}${lib.optionalString needInit "-pre"}"
      {
        preferLocalBuild = true;
        allowSubstitutes = false;
      }
      ''
        set -euo pipefail
        mkdir -p "$out/skills" "$out/secrets"

        ${lib.concatStringsSep "\n" skillCopies}
        ${secretCopies}
        ${fileWrites}
        ${lib.optionalString (agent.services != { }) ''
          printf '%s\n' ${lib.escapeShellArg servicesJson} > "$out/services.json"
        ''}
        ${lib.optionalString hasWork ''
          printf '%s\n' ${lib.escapeShellArg harnessJson} > "$out/harness.json"
        ''}
        ${harnessFileWrites}
        ${harnessSkillLinks}
        ${layerSkillLinks}
        ${layerStoreLinks}
        ${layerStoreCopies}
        ${triggerPromptCopies}
        ${triggerHandlerCopies}
        ${chatModuleBuilds}

        printf '%s\n' ${lib.escapeShellArg mcpJson} > "$out/mcp.json"
        printf '%s\n' ${lib.escapeShellArg sandboxJson} > "$out/sandbox.json"
        printf '%s\n' ${lib.escapeShellArg enforceJson} > "$out/sandbox.enforce.json"
        printf '%s\n' ${lib.escapeShellArg composeJson} > "$out/compose.json"
        printf '%s\n' ${lib.escapeShellArg triggerProvidersJson} > "$out/trigger-providers.json"
        printf '%s\n' ${lib.escapeShellArg triggersJson} > "$out/triggers.json"
        ${lib.optionalString (secretspecToml != null) ''
          printf '%s\n' ${lib.escapeShellArg secretspecToml} > "$out/secretspec.toml"
        ''}
        ${lib.optionalString (agent.secretGuard.enabled or false) ''
          printf '%s\n' ${lib.escapeShellArg secretGuardJson} > "$out/secretGuard.json"
        ''}
        ${lib.optionalString (secretFiles != { }) ''
          printf '%s\n' ${lib.escapeShellArg (builtins.toJSON secretFiles)} > "$out/secretFiles.json"
        ''}

        printf '%s\n' ${
          lib.escapeShellArg (
            builtins.toJSON {
              agent = agent.name;
              compose = agent.compose;
              harnesses = agent.harnesses;
            }
          )
        } > "$out/agent.json"

        printf '%s\n' ${lib.escapeShellArg runtimeJson} > "$out/runtime.json"
        ${lib.optionalString (packagesEnv != null) ''
          ln -s ${packagesEnv} "$out/packages"
        ''}
      '';

  applyDeclaredCopies = lib.concatStrings (
    lib.mapAttrsToList (dest: target: ''
      destPath="$staging/"${lib.escapeShellArg dest}
      rm -rf "$destPath"
      mkdir -p "$(dirname "$destPath")"
      cp -a ${lib.escapeShellArg (toString target)} "$destPath"
      chmod -R u+w "$destPath"
    '') copiedTrees
  );

  splitHostPort =
    tcp:
    let
      parts = lib.splitString ":" tcp;
    in
    {
      host = lib.concatStringsSep ":" (lib.init parts);
      port = lib.last parts;
    };

  runInitServices = lib.concatMapStrings (
    svcName:
    let
      s = initServices.${svcName};
      hp = splitHostPort s.ready.tcp;
      timeoutSec = (s.ready.timeoutMs or 60000) / 1000;
      envExports = lib.concatStringsSep "\n" (
        lib.mapAttrsToList (k: v: "export ${k}=${lib.escapeShellArg v}") (s.env or { })
      );
      argv = lib.concatMapStringsSep " " lib.escapeShellArg s.command;
    in
    ''
      echo "init service ${svcName} listen=${s.ready.tcp}"
      ${envExports}
      (
        # Session root at /, staging home at /home/agent. Paths like
        # /lib/node_modules/... resolve, and writes under HOME stay in staging.
        ${pkgs.bubblewrap}/bin/bwrap \
          --die-with-parent \
          --ro-bind ${initSessionRoot} / \
          --ro-bind /nix/store /nix/store \
          --tmpfs /tmp \
          --dev /dev \
          --proc /proc \
          --bind "$staging" /home/agent \
          --chdir /home/agent \
          --setenv HOME /home/agent \
          --setenv PATH /bin:/usr/bin \
          --setenv XDG_CACHE_HOME /home/agent/.cache \
          --setenv XDG_CONFIG_HOME /home/agent/.config \
          --setenv TMPDIR /tmp \
          ${argv}
      ) &
      init_pid=$!
      ready=0
      for i in $(seq 1 ${toString (timeoutSec * 10)}); do
        if ${pkgs.netcat}/bin/nc -z ${lib.escapeShellArg hp.host} ${lib.escapeShellArg hp.port} 2>/dev/null; then
          ready=1
          break
        fi
        if ! kill -0 "$init_pid" 2>/dev/null; then
          echo "init service ${svcName} exited before listen"
          wait "$init_pid" || true
          exit 1
        fi
        sleep 0.1
      done
      if [ "$ready" != 1 ]; then
        echo "init service ${svcName} ready timeout waiting for ${s.ready.tcp}"
        kill "$init_pid" 2>/dev/null || true
        wait "$init_pid" 2>/dev/null || true
        exit 1
      fi
      kill "$init_pid" 2>/dev/null || true
      wait "$init_pid" 2>/dev/null || true
    ''
  ) (lib.attrNames initServices);

  copyInitCapture = lib.concatMapStrings (dest: ''
    if [ ! -e "$staging/"${lib.escapeShellArg dest} ]; then
      echo "init did not write ${dest}"
      exit 1
    fi
    mkdir -p "$out/$(dirname ${lib.escapeShellArg dest})"
    cp -a "$staging/"${lib.escapeShellArg dest} "$out/"${lib.escapeShellArg dest}
  '') initCapture;

  initHome =
    if !needInit then
      null
    else
      pkgs.runCommand "kit-agent-${name}-init-home"
        {
          preferLocalBuild = true;
          allowSubstitutes = false;
          nativeBuildInputs = [
            pkgs.netcat
            pkgs.procps
            pkgs.cacert
          ];
          SSL_CERT_FILE = "${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt";
          NIX_SSL_CERT_FILE = "${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt";
        }
        ''
          set -euo pipefail
          staging=$(mktemp -d)
          cp -a ${writeAgent}/. "$staging/"
          chmod -R u+w "$staging"
          ${applyDeclaredCopies}
          export HOME="$staging"
          export XDG_CACHE_HOME="$staging/.cache"
          export XDG_CONFIG_HOME="$staging/.config"
          export SSL_CERT_FILE="$SSL_CERT_FILE"
          export NIX_SSL_CERT_FILE="$NIX_SSL_CERT_FILE"
          export PATH="${lib.optionalString (packagesEnv != null) "${packagesEnv}/bin:"}$PATH"
          mkdir -p "$staging/workdir" "$staging/.cache/opencode"
          ${runInitServices}
          mkdir -p "$out"
          ${
            if initCapture == [ ] then
              ''
                cp -a "$staging"/. "$out/"
              ''
            else
              copyInitCapture
          }
        '';

  copiedTreesFinal =
    let
      underCapture = dest: lib.any (cap: dest == cap || lib.hasPrefix (cap + "/") dest) initCapture;
      kept = lib.filterAttrs (dest: _: !needInit || !underCapture dest) copiedTrees;
    in
    kept
    // lib.optionalAttrs needInit (
      lib.listToAttrs (
        map (dest: {
          name = dest;
          value = "${initHome}/${dest}";
        }) initCapture
      )
    );

  finalCopiesJson = builtins.toJSON (lib.mapAttrs (_: t: toString t) copiedTreesFinal);

  final =
    pkgs.runCommand "kit-agent-${name}"
      {
        preferLocalBuild = true;
        allowSubstitutes = false;
      }
      ''
        set -euo pipefail
        cp -a ${writeAgent}/. "$out/"
        chmod -R u+w "$out"
        ${lib.optionalString (copiedTreesFinal != { }) ''
          printf '%s\n' ${lib.escapeShellArg finalCopiesJson} > "$out/copies.json"
        ''}
        ${lib.concatMapStrings (
          dest:
          let
            target = copiedTreesFinal.${dest};
          in
          ''
            mkdir -p "$out/$(dirname ${lib.escapeShellArg dest})"
            destPath="$out/"${lib.escapeShellArg dest}
            if [ -L "$destPath" ]; then
              rm -f "$destPath"
            else
              rm -rf "$destPath"
            fi
            ln -sfn ${lib.escapeShellArg (toString target)} "$destPath"
          ''
        ) (lib.sort (a: b: lib.stringLength a > lib.stringLength b) (lib.attrNames copiedTreesFinal))}
      '';
in
if needInit then (if initCapture == [ ] then initHome else final) else writeAgent
