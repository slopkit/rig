# materialize.nix — build `.agent/` as a Nix derivation.
# Called via lib.materializeAgent (flake); do not invoke with --argstr root.
#
#   kit.lib.materializeAgent { inherit pkgs; layerModules = […]; agentModule = …; }
#
{ pkgs
, lib
, skillSrc
, agent # from evalKit mode=agent
, harness ? "" # "" | "opencode"
}:
let
  name = agent.name;
  stackLayers = map (n: agent.layers.${n} // { name = n; }) agent.stack;

  netKey = n:
    if n ? domain then "domain:${n.domain}"
    else if n ? ip then "ip:${n.ip}"
    else if n ? cidr then "cidr:${n.cidr}"
    else builtins.toJSON n;

  # Validate selectors (fail the build on malformed entries).
  validateNet = kind: n:
    let
      keys = lib.filter (k: n ? ${k} && n.${k} != null && n.${k} != "") [ "domain" "ip" "cidr" ];
    in
    if builtins.length keys != 1 then
      throw "malformed sandbox network.${kind}: need exactly one of domain, ip, cidr (${builtins.toJSON n})"
    else if n ? domain && (n.domain == "" || builtins.match ".*[[:space:]].*" n.domain != null) then
      throw "malformed sandbox network.${kind} domain: '${n.domain}'"
    else if n ? cidr && !(lib.hasInfix "/" n.cidr) then
      throw "malformed sandbox network.${kind} cidr (expected prefix/len): '${n.cidr}'"
    else n;

  validateFs = kind: p:
    if p == "" then throw "malformed sandbox fs.${kind}: empty path"
    else p;

  mergeSandbox = layers:
    let
      step = acc: layer:
        let
          s = layer.sandbox;
          allowNet = map (validateNet "allow") s.networkAllow;
          denyNet = map (validateNet "deny") s.networkDeny;
          allowFs = map (validateFs "writeAllow") s.fsWriteAllow;
          denyFs = map (validateFs "writeDeny") s.fsWriteDeny;
          addAllow = fold: item:
            let k = netKey item;
            in fold // {
              allow = (lib.filterAttrs (kk: _: kk != k) fold.allow) // { ${k} = item; };
              deny = lib.filterAttrs (kk: _: kk != k) fold.deny;
            };
          addDeny = fold: item:
            let k = netKey item;
            in fold // {
              deny = fold.deny // { ${k} = item; };
              allow = lib.filterAttrs (kk: _: kk != k) fold.allow;
            };
          afterNet =
            lib.foldl' addDeny
              (lib.foldl' addAllow { allow = acc.allow; deny = acc.deny; } allowNet)
              denyNet;
          afterFsAllow = lib.foldl'
            (fs: p: {
              allow = (lib.filter (x: x != p) fs.allow) ++ [ p ];
              deny = lib.filter (x: x != p) fs.deny;
            })
            { allow = acc.fsAllow; deny = acc.fsDeny; }
            allowFs;
          afterFs = lib.foldl'
            (fs: p: {
              allow = lib.filter (x: x != p) fs.allow;
              deny = (lib.filter (x: x != p) fs.deny) ++ [ p ];
            })
            afterFsAllow
            denyFs;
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

  sandbox = mergeSandbox stackLayers;

  # Union of layer packages (stack order, unique) → env for attach PATH.
  allPackages = lib.unique (lib.concatMap (l: l.packages) stackLayers);
  packagesEnv =
    if allPackages == [ ] then null
    else
      pkgs.buildEnv {
        name = "kit-agent-${name}-packages";
        paths = allPackages;
        pathsToLink = [ "/bin" ];
      };

  runtimeJson = builtins.toJSON (
    { }
    // lib.optionalAttrs (packagesEnv != null) {
      path = "${packagesEnv}/bin";
    }
  );

  # Collect file contributions in stack order.
  contributions = lib.concatMap
    (layer:
      map
        (f: {
          inherit (f) path source mergeable;
          layer = layer.name;
          content = builtins.readFile f.source;
        })
        layer.files
    )
    stackLayers;

  mergeablePaths = lib.unique (
    [ "AGENTS.md" ]
    ++ map (c: c.path) (lib.filter (c: c.mergeable) contributions)
  );

  isMergeable = path: lib.elem path mergeablePaths || lib.elem (baseNameOf path) mergeablePaths;

  # Group by path preserving order.
  byPath = lib.foldl'
    (acc: c:
      acc // { ${c.path} = (acc.${c.path} or [ ]) ++ [ c ]; }
    )
    { }
    contributions;

  mergeOne = path: items:
    if isMergeable path then
      lib.concatMapStrings
        (c: "<!-- kit:layer:${c.layer} -->\n${lib.removeSuffix "\n" c.content}\n\n")
        items
    else
      let
        first = builtins.head items;
        conflict = lib.findFirst (c: c.content != first.content) null (builtins.tail items);
      in
      if conflict != null then
        throw "conflict: ${path} differs between layers '${first.layer}' and '${conflict.layer}'"
      else first.content;

  mergedFiles = lib.mapAttrs mergeOne byPath;

  # MCP: later layers win on same server name.
  mcpMerged = lib.foldl'
    (acc: layer: acc // layer.mcp)
    { }
    stackLayers;

  mcpJson = builtins.toJSON {
    mcpServers = lib.mapAttrs
      (_: m: {
        inherit (m) command args;
        env = m.env;
        secretsScope = m.secretsScope;
      })
      mcpMerged;
  };

  sandboxJson = builtins.toJSON sandbox;
  enforceJson = builtins.toJSON {
    mode = "default-deny";
    backend = "nix";
    note = "Best-effort host controls; Firecracker enforces via guest net/LSM when VMM is wired.";
    policy = sandbox;
  };

  stackJson = builtins.toJSON {
    inherit (agent) name description;
    stack = agent.stack;
    stackDeclared = agent.stackDeclared;
    skills = lib.concatMap (l: map (s: s.name) l.skills) stackLayers;
    mcpServers = lib.attrNames mcpMerged;
    materializedBy = "modules/agent/materialize.nix";
  };

  secretspecExtends = lib.concatMap
    (layer:
      if layer.secretspec == null then [ ]
      else [{ layer = layer.name; path = layer.secretspec; }]
    )
    stackLayers;

  secretspecToml =
    if secretspecExtends == [ ] then null
    else
      "# Generated by kit materialize (Nix)\n"
      + "extends = [${lib.concatStringsSep ", " (map (e: ''"./secrets/${e.layer}.secretspec.toml"'') secretspecExtends)}]\n";

  # Builder fragments for skills — local path or fetchFromGitHub (rev + sha256).
  skillCopies = lib.concatMap
    (layer:
      map
        (s:
          let
            dest = "skills/${s.name}";
            resolved = skillSrc.resolveSkillSrc s;
            src =
              if builtins.isString resolved || builtins.isPath resolved then
                builtins.path {
                  path = resolved;
                  name = "skill-${layer.name}-${s.name}";
                }
              else
                resolved; # derivation from fetchFromGitHub / runCommand
            refJson = builtins.toJSON {
              inherit (s) repo skill rev hash;
              layer = layer.name;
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
        )
        layer.skills
    )
    stackLayers;

  secretCopies = lib.concatMapStrings
    (e:
      let
        src = builtins.path {
          path = e.path;
          name = "secretspec-${e.layer}";
        };
      in
      ''
        mkdir -p "$out/secrets"
        cp -a "${src}" "$out/secrets/${e.layer}.secretspec.toml"
      ''
    )
    secretspecExtends;

  fileWrites = lib.concatStrings (
    lib.mapAttrsToList
      (path: content: ''
        mkdir -p "$out/$(dirname ${lib.escapeShellArg path})"
        printf '%s' ${lib.escapeShellArg content} > "$out/"${lib.escapeShellArg path}
      '')
      mergedFiles
  );

  allHooks = lib.concatMap
    (layer: map (h: h // { layer = layer.name; }) layer.hooks)
    stackLayers;

  # Minimal OpenCode plugin (same contract as former kit TS materializer).
  opencodePlugin =
    let
      toolBefore = lib.filter (h: h.id == "tool.before") allHooks;
      toolAfter = lib.filter (h: h.id == "tool.after") allHooks;
      prompt = lib.filter (h: h.id == "prompt.submit") allHooks;
      permission = lib.filter (h: h.id == "permission.ask") allHooks;
      eventHooks = lib.filter
        (h: builtins.elem h.id [ "session.start" "session.idle" "session.end" ])
        allHooks;
      eventTypes = {
        "session.start" = [ "session.created" "session.updated" ];
        "session.idle" = [ "session.idle" ];
        "session.end" = [ "session.deleted" ];
      };
      runHookFn = ''
        async function runHook(command, meta) {
          const { spawn } = await import('node:child_process');
          return new Promise((resolve, reject) => {
            const child = spawn(command, { shell: true, stdio: 'inherit', env: { ...process.env, KIT_HOOK_META: JSON.stringify(meta) } });
            child.on('exit', (code) => (code === 0 ? resolve() : reject(new Error('hook failed: ' + command))));
          });
        }
      '';
      toolBeforeBlock =
        if toolBefore == [ ] then "" else
        "  'tool.execute.before': async (input, output) => {\n"
        + lib.concatMapStrings
          (h: "    await runHook(${builtins.toJSON h.command}, { hook: 'tool.before', layer: ${builtins.toJSON h.layer}, input });\n")
          toolBefore
        + "  },\n";
      toolAfterBlock =
        if toolAfter == [ ] then "" else
        "  'tool.execute.after': async (input, output) => {\n"
        + lib.concatMapStrings
          (h: "    await runHook(${builtins.toJSON h.command}, { hook: 'tool.after', layer: ${builtins.toJSON h.layer}, input, output });\n")
          toolAfter
        + "  },\n";
      promptBlock =
        if prompt == [ ] then "" else
        "  'chat.message': async (input, output) => {\n"
        + lib.concatMapStrings
          (h: "    await runHook(${builtins.toJSON h.command}, { hook: 'prompt.submit', layer: ${builtins.toJSON h.layer}, input });\n")
          prompt
        + "  },\n";
      permissionBlock =
        if permission == [ ] then "" else
        "  'permission.ask': async (input, output) => {\n"
        + lib.concatMapStrings
          (h: "    await runHook(${builtins.toJSON h.command}, { hook: 'permission.ask', layer: ${builtins.toJSON h.layer}, input });\n")
          permission
        + "  },\n";
      eventBlock =
        if eventHooks == [ ] then "" else
        "  event: async ({ event }) => {\n"
        + lib.concatMapStrings
          (h:
            let types = eventTypes.${h.id} or [ ];
            in
            "    if (${builtins.toJSON types}.includes(event?.type)) {\n"
            + "      await runHook(${builtins.toJSON h.command}, { hook: ${builtins.toJSON h.id}, layer: ${builtins.toJSON h.layer}, event });\n"
            + "    }\n"
          )
          eventHooks
        + "  },\n";
    in
    ''
      // Generated by kit materialize (flake) — OpenCode plugin for portable layer hooks.

      ${runHookFn}

      export const hooks = {
      ${toolBeforeBlock}${toolAfterBlock}${promptBlock}${permissionBlock}${eventBlock}};

      export default { hooks };
    '';
in
pkgs.runCommand "kit-agent-${name}"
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

    ${lib.optionalString (skillCopies != [ ]) ''
      mkdir -p "$out/.config/opencode" "$out/.agents"
      ln -sfn ../../skills "$out/.config/opencode/skills"
      ln -sfn ../skills "$out/.agents/skills"
    ''}

    printf '%s\n' ${lib.escapeShellArg mcpJson} > "$out/mcp.json"
    printf '%s\n' ${lib.escapeShellArg sandboxJson} > "$out/sandbox.json"
    printf '%s\n' ${lib.escapeShellArg enforceJson} > "$out/sandbox.enforce.json"
    printf '%s\n' ${lib.escapeShellArg stackJson} > "$out/stack.json"
    ${lib.optionalString (secretspecToml != null) ''
      printf '%s\n' ${lib.escapeShellArg secretspecToml} > "$out/secretspec.toml"
    ''}

    printf '%s\n' ${lib.escapeShellArg (builtins.toJSON {
      agent = agent.name;
      stack = agent.stack;
      harness = harness;
    })} > "$out/agent.json"

    printf '%s\n' ${lib.escapeShellArg runtimeJson} > "$out/runtime.json"
    ${lib.optionalString (packagesEnv != null) ''
      ln -s ${packagesEnv} "$out/packages"
    ''}

    ${lib.optionalString (harness == "opencode") ''
      mkdir -p "$out/harness/opencode"
      printf '%s\n' ${lib.escapeShellArg opencodePlugin} > "$out/harness/opencode/opencode-kit-hooks.js"
    ''}
  ''
