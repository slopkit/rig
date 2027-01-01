{
  lib,
  hooks,
  models,
  tools,
  mcp,
  disableNativeTools,
  conversation,
}:
let
  toolNames = lib.attrNames tools;
  toolIdent = name: lib.replaceStrings [ "." "-" ] [ "_" "_" ] name;

  toolBefore = lib.filter (h: h.id == "tool.before") hooks;
  toolAfter = lib.filter (h: h.id == "tool.after") hooks;
  prompt = lib.filter (h: h.id == "prompt.submit") hooks;
  permission = lib.filter (h: h.id == "permission.ask") hooks;
  eventHooks = lib.filter (
    h:
    builtins.elem h.id [
      "session.start"
      "session.idle"
      "session.end"
    ]
  ) hooks;
  # OpenCode 2.x event types. A turn that ends (succeeded, failed or
  # interrupted) leaves the session idle; 2.x no longer emits `session.idle`.
  eventMatch = {
    "session.start" = "event.type === 'session.created'";
    "session.idle" =
      "['session.execution.succeeded', 'session.execution.failed', 'session.execution.interrupted'].includes(event.type)";
    "session.end" = "event.type === 'session.deleted'";
  };

  # Hooks get stdin from /dev/null: the server's stdin is its ownership lease
  # (`opencode acp` runs it as `serve --stdio`), never a hook payload.
  runHookFn = ''
    async function runHook(command, meta) {
      const { spawn } = await import('node:child_process');
      return new Promise((resolve, reject) => {
        const child = spawn(command, { shell: true, stdio: ['ignore', 'inherit', 'pipe'], env: { ...process.env, KIT_HOOK_META: encodeMeta(meta) } });
        let stderr = "";
        child.on('error', reject);
        child.stderr.on('data', (chunk) => {
          stderr += chunk.toString();
          process.stderr.write(chunk);
        });
        child.on('close', (code) => (code === 0 ? resolve() : reject(new Error(stderr.trim() || ('hook failed: ' + command)))));
      });
    }
  '';

  runAll =
    hookId: payload: hs:
    lib.concatMapStrings (
      h:
      "      await runHook(${builtins.toJSON h.command}, { hook: '${hookId}', layer: ${builtins.toJSON h.layer}, ${payload} });\n"
    ) hs;

  # The V1 payload shape hooks already parse: `input` names the call,
  # `output.args` holds the tool input (the shell command at
  # `.output.args.command`).
  toolBeforeBlock =
    if toolBefore == [ ] then
      ""
    else
      "    await ctx.tool.hook('execute.before', async (event) => {\n"
      + "      const input = { tool: event.tool, sessionID: event.sessionID, callID: event.id };\n"
      + "      const output = { args: event.input };\n"
      + runAll "tool.before" "input, output" toolBefore
      + "    });\n";
  toolAfterBlock =
    if toolAfter == [ ] then
      ""
    else
      "    await ctx.tool.hook('execute.after', async (event) => {\n"
      + "      const input = { tool: event.tool, sessionID: event.sessionID, callID: event.id };\n"
      + "      const output = event.status === 'completed'\n"
      + "        ? { args: event.input, status: event.status, result: event.result }\n"
      + "        : { args: event.input, status: event.status, error: event.error };\n"
      + runAll "tool.after" "input, output" toolAfter
      + "    });\n";
  promptBlock =
    if prompt == [ ] then
      ""
    else
      "    await ctx.session.hook('prompt', async (event) => {\n"
      + "      const input = { sessionID: event.sessionID, messageID: event.messageID, prompt: event.prompt };\n"
      + runAll "prompt.submit" "input" prompt
      + "    });\n";
  # Runs only when a rule asks; a failing hook turns the ask into a deny.
  permissionBlock =
    if permission == [ ] then
      ""
    else
      "    await ctx.permission.hook('evaluate', async (event) => {\n"
      + "      if (event.effect !== 'ask') return;\n"
      + "      const input = { sessionID: event.sessionID, action: event.action, resources: event.resources, metadata: event.metadata };\n"
      + "      try {\n"
      + runAll "permission.ask" "input" permission
      + "      } catch (error) {\n"
      + "        event.effect = 'deny';\n"
      + "        event.message = String(error?.message ?? error);\n"
      + "      }\n"
      + "    });\n";
  eventBlock =
    if eventHooks == [ ] then
      ""
    else
      "    const controller = new AbortController();\n"
      + "    void (async () => {\n"
      + "      for await (const event of ctx.event.subscribe({ signal: controller.signal })) {\n"
      + lib.concatMapStrings (
        h:
        "        if (${eventMatch.${h.id}}) {\n"
        + "          await runHook(${builtins.toJSON h.command}, { hook: ${builtins.toJSON h.id}, layer: ${builtins.toJSON h.layer}, event }).catch(() => {});\n"
        + "        }\n"
      ) eventHooks
      + "      }\n"
      + "    })().catch(() => {});\n"
      + "    return () => controller.abort();\n";

  # The `permissions` rules below hide the tools, but a workdir's own
  # `opencode.json` comes after them and can allow every tool again. This
  # holds whatever the workdir says.
  onlyLayerToolsBlock =
    if !disableNativeTools then
      ""
    else
      "    const layerTools = new Set(${builtins.toJSON toolNames});\n"
      + "    await ctx.session.hook('context', async (event) => {\n"
      + "      event.tools = Object.fromEntries(Object.entries(event.tools).filter(([name]) => layerTools.has(name)));\n"
      + "    });\n"
      + "    await ctx.tool.hook('execute.before', async (event) => {\n"
      + "      if (!layerTools.has(event.tool)) throw new Error('this agent has no tool ' + event.tool);\n"
      + "    });\n";
  # `system` holds OpenCode's own prompt, every AGENTS.md, the skill and MCP
  # guidance, the date and the paths. What changes in those later arrives as
  # a system message inside the conversation.
  systemPromptBlock =
    if conversation.systemPrompt == null then
      ""
    else
      let
        parts = lib.optional (conversation.systemPrompt != "") {
          type = "text";
          text = conversation.systemPrompt;
        };
      in
      "    await ctx.session.hook('context', async (event) => {\n"
      + "      event.system = ${builtins.toJSON parts};\n"
      + "      event.messages = event.messages.filter((message) => message.role !== 'system');\n"
      + "    });\n";

  # An OpenCode 2.x plugin (`{ id, setup(ctx) }`), found by OpenCode in
  # `.opencode/plugins/`. It imports nothing from npm.
  plugin = ''
    // Generated by rig OpenCode layer — portable layer hooks.
    import { encodeMeta } from "../../harness/opencode/hook-meta.mjs";

    ${runHookFn}

    export default {
      id: "rig.kit-hooks",
      async setup(ctx) {
    ${onlyLayerToolsBlock}${systemPromptBlock}${toolBeforeBlock}${toolAfterBlock}${promptBlock}${permissionBlock}${eventBlock}  },
    };
  '';

  kitToolsPlugin =
    if tools == { } then
      null
    else
      let
        imports = lib.concatMapStrings (
          name: "import ${toolIdent name} from ${builtins.toJSON "../tools/${name}.ts"};\n"
        ) toolNames;
        regs = lib.concatMapStrings (name: "  ${builtins.toJSON name}: ${toolIdent name},\n") toolNames;
      in
      ''
        // Generated by rig OpenCode layer — native layer tools.
        ${imports}
        const tools = {
        ${regs}};

        export default {
          id: "rig.kit-tools",
          async setup(ctx) {
            await ctx.tool.transform((editor) => {
              for (const [name, tool] of Object.entries(tools)) {
                editor.add({
                  ...tool,
                  name,
                  async execute(input, context) {
                    const result = await tool.execute(input, context);
                    return typeof result === "string" ? { content: result } : result;
                  },
                });
              }
            });
          },
        };
      '';

  # OpenCode counts a turn's cost from `cost`, and compacts from
  # `limit.context`. A model it does not know has neither: the turn then costs
  # 0, and nothing that limits spending sees it. OpenCode has one price per
  # model, so `peak` is left out and a call in the peak hours counts as the
  # base price.
  mapModel =
    kind: m:
    {
      inherit (m) name;
    }
    // lib.optionalAttrs (m ? cost) {
      cost = {
        inherit (m.cost) input output;
        cache = {
          read = m.cost.cacheRead;
          write = m.cost.cacheWrite;
        };
      };
    }
    // lib.optionalAttrs (kind != "anthropic" && m ? contextWindow) {
      limit.context = m.contextWindow;
    };

  # Native OpenCode 2.x provider config. The openai-compatible package is
  # built into OpenCode, so nothing is installed from npm at startup. An
  # `anthropic` provider names no package: OpenCode then takes its package,
  # limits, prices and effort levels from the catalog built into it.
  mapProvider =
    _: p:
    let
      kindConfig =
        {
          openai-compatible.package = "@opencode/ai/providers/openai-compatible";
          anthropic = { };
        }
        .${p.kind} or (throw "opencode layer: unsupported model kind '${p.kind}'");
      settings =
        lib.optionalAttrs (p.baseURL != null) { inherit (p) baseURL; }
        // lib.optionalAttrs (p.kind == "anthropic" && models ? cacheLifetime) {
          cache.ttl = models.cacheLifetime;
        };
    in
    kindConfig
    // {
      inherit (p) name;
      models = lib.mapAttrs (_: mapModel p.kind) p.models;
    }
    // lib.optionalAttrs (p.apiKeyEnv != null) { env = [ p.apiKeyEnv ]; }
    // lib.optionalAttrs (settings != { }) { inherit settings; };

  # `build` is OpenCode's default agent. The effort goes on its model because
  # OpenCode drops a `#effort` from the top-level `model`.
  agents =
    lib.optionalAttrs (models ? effort) {
      build.model =
        if models.default == null then
          throw "opencode layer: models.effort needs models.default"
        else
          "${models.default}#${models.effort}";
    }
    // lib.optionalAttrs (!conversation.generateTitle) { title.disabled = true; };

  # Ordered rules, last match wins: deny every action (built-in tools, MCP
  # tools, Code Mode), then allow each collected layer tool by name.
  permissions =
    if !disableNativeTools then
      [ ]
    else
      [
        {
          action = "*";
          resource = "*";
          effect = "deny";
        }
      ]
      ++ map (name: {
        action = name;
        resource = "*";
        effect = "allow";
      }) toolNames;

  opencodeJson = builtins.toJSON (
    {
      "$schema" = "https://opencode.ai/config.json";
      skills = [ "~/skills" ];
    }
    // lib.optionalAttrs (models.default != null) { model = models.default; }
    // lib.optionalAttrs (models.providers != { }) {
      providers = lib.mapAttrs mapProvider models.providers;
    }
    // lib.optionalAttrs (permissions != [ ]) { inherit permissions; }
    // lib.optionalAttrs (agents != { }) { inherit agents; }
    // lib.optionalAttrs (!conversation.autoCompact) { compaction.auto = false; }
  );

  # The terminal's own config layer (`tty.sh` passes it on). The
  # ACP service gets the same servers from the runtime in `session/new`; listed
  # in `opencode.json` too, each would start twice there.
  ttyConfig = builtins.toJSON {
    mcp.servers = lib.mapAttrs (_: m: {
      type = "local";
      command = [ m.command ] ++ m.args;
      environment = m.env;
    }) mcp;
  };
in
{
  files = {
    "opencode.json" = opencodeJson + "\n";
    # OpenCode's background service stays off: every `opencode` command in the
    # session runs a private server instead. A background service sweeps the
    # session store at startup and resumes every turn whose claim is still
    # held, which includes the turns the ACP service is running.
    ".config/opencode/service.json" = builtins.toJSON { disabled = true; } + "\n";
    ".opencode/plugins/kit-hooks.js" = plugin;
    # Shared KIT_HOOK_META encoding from the harness package, imported by the
    # generated plugin. The Flue service installs the same file alongside it.
    "harness/opencode/hook-meta.mjs" = builtins.readFile ../../modules/harness/hook-meta.mjs;
  }
  // lib.optionalAttrs (kitToolsPlugin != null) {
    ".opencode/plugins/kit-tools.ts" = kitToolsPlugin;
  }
  // lib.optionalAttrs (mcp != { }) {
    "harness/opencode/tty.json" = ttyConfig + "\n";
  };
  sourceFiles = lib.mapAttrs' (name: tool: {
    name = ".opencode/tools/${name}.ts";
    value = tool.source;
  }) tools;
  skillLinks = [
    ".config/opencode/skills"
    ".agents/skills"
  ];
}
