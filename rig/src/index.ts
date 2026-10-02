#!/usr/bin/env bun
/**
 * rig — SlopKit Rig: layered agent compositions (Nix modules + secretspec + runtime)
 */
import { isAbsolute, join, relative, resolve } from "node:path";
import { isKitRoot, requireKitRoot, resolveRoot, resolveRootFrom } from "./lib/root.ts";
import { commandHelp, isHelpFlag, isVersionFlag } from "./lib/help.ts";
import { listAgents, listLayers } from "./lib/catalog.ts";
import { inspectTarget } from "./lib/inspect.ts";
import {
  defaultCacheDir,
  findKitConfig,
  loadKitConfig,
  parseLayerRef,
  pullLayer,
  pushLayer,
} from "./lib/registry.ts";
import {
  isLocalRuntimeUrl,
  runtimeFromEnv,
  type WorkdirSpec,
} from "./lib/runtime-client.ts";
import { envFirst } from "./lib/env.ts";
import { parseCli } from "./lib/cli-args.ts";
import { formatRigError, type ErrorContext } from "./lib/errors.ts";
import {
  loadAnalyticsInstallId,
  recordBuildEvent,
  recordPublishEvent,
  recordPullEvent,
  recordRuntimeEvent,
  withAnalyticsLifecycle,
} from "./lib/analytics-lifecycle.ts";
import { errorCategory } from "./lib/analytics-sanitize.ts";
import { sanitizeAgentRef } from "./lib/analytics-sanitize.ts";
import type { S3Credentials } from "./lib/s3-repo.ts";
import type { RepoRemoveTarget } from "./lib/repo-remove.ts";

const USAGE = `rig — SlopKit Rig: layered agent compositions (Nix modules + secretspec + runtime)

Usage:
  rig list-layers              List available layers
  rig list-agents              List agent compositions (local flake)
  rig agent list               List pulled agents
  rig agent remove <name|image> [--force] [--runtime URL]
                               Delete a pulled agent; unused layers go too.
                               Refuses if a session uses it, or if the
                               runtime is down, unless --force.
  rig layer list               List pulled layers
  rig layer remove <name|image> [--force] [--runtime URL]
                               Delete a pulled layer if no agent uses it.
                               Refuses if a session uses it, or if the
                               runtime is down, unless --force.
  rig inspect <name|path>      Show local or pulled layer/agent metadata
  rig pull <image|ref>         Pull NAR + card (https://…/agents/name@tag or s3://…/name@tag) or layer flake-ref;
                               bare name@tag tries https://repo.slopkit.dev, then ~/.config/rig/config.toml repositories
  rig add <layer|image>        Pull a published layer and add its flake input to the workspace
  rig publish <image> [--system SYSTEM]
                               Build NARs, push to S3 (Bun.S3Client + secretspec s3 scope)
  rig publish --all <repo> [--tag TAG]… [--system SYSTEM]
                               Publish every catalog layer, then every agent, once.
                               Extra --tag values are written only when that image's
                               storePath changes vs @latest (SHA pins = last change).
                               --system selects a pkgsCross output (aarch64-linux,
                               aarch64-darwin, x86_64-darwin) instead of running a
                               foreign ELF.
  rig repo remove <name|image> [--repo URL] [--dry-run]
                               Delete a published layer/agent card, flake
                               archive, and catalog entry from a registry.
                               Leaves shared NAR cache objects in place.
  rig card serve [--port N]    Preview repo / agent / layer business cards locally
  rig push <image> [path]      Publish to an image repo or filesystem registry.
                               Image: repo.slopkit.dev/deepthinker:latest
                               Path optional — cwd is searched for agent/layer config.
  rig build <agent> [--harness opencode|claude] [--system SYSTEM]
                               nix build .#agents-<agent>[-opencode] -o .agent
                               Cross: .#cross.<system>.agents-<agent> (pkgsCross)
  rig session create --agent <name|image> [--name <n>] [--backend nix|firecracker] [--prompt <text>]
                               name is a pulled agent (rig agent list) or a local flake catalog
                               agent; image is host/name:tag, https://…/agents/name@tag,
                               or name@tag (walks ~/.config/rig/config.toml repositories)
                               default --name is the image (exact --agent), then -alpha … -zulu, then -alpha-alpha
                      [--workdir-host <path> | --workdir-clone <url> |
                       --workdir-persistent <name>] [--workdir-ref <ref>]
                      [--runtime URL]
                               Auto-starts a local runtime unless --runtime (or RIG_RUNTIME_URL) is remote
  rig session list [--runtime URL]
  rig session get <name|id> [--runtime URL]
  rig session suspend|resume <name|id> [--runtime URL]
  rig attach <name|id> [--runtime URL]
                               Attach to the agent process (logs for HTTP harnesses)
  rig shell <name|id> [--script 'cmd;…'] [--runtime URL] [--raw-secrets]
                               Attach to the session shell; the runtime runs bwrap
  rig secrets <agent>          secretspec check for an agent manifest
  rig runtime start [--port N] [--foreground|-f]
                               Start local runtime in the background (TLS + token=dev);
                               --foreground keeps it attached to this terminal
  rig runtime restart          Stop background runtime (if any) and start a fresh one
  rig runtime stop             Stop background runtime
  rig runtime status           Show whether local runtime is up (+ version)
  rig runtime login <url> [--name <n>] [--token <t>]
                               Save a runtime and make it current (kept in runtimes.json)
  rig runtime switch [name]    Switch the current runtime; no name opens a TUI picker
  rig runtime list              List saved runtimes (* = current)
  rig new workspace [dir]     Create an empty rig workspace
  rig new layer <name>        Create a layer in the current workspace
  rig new agent <name>        Create an agent in the current workspace
  rig config analytics [on|off]
                               Show or change anonymous telemetry (on by default);
                               records sanitized command, pull, runtime, and
                               session aggregates only — never prompts,
                               responses, raw argv, URLs, tokens, paths, or
                               environment variables. Posted via
                               @slopkit/analytics to /v1/batch and /v1/metrics.
                               Dashboard: https://analytics.slopkit.dev
  rig update                   Download and run the latest install.sh
  rig version                  Print release version, build date, and commit
  rig --version | -V           Same as rig version
  rig <cmd> --help              Per-command help
  rig help                     Show this help

Runtime defaults (local): RIG_RUNTIME_URL=https://127.0.0.1:7443,
  RIG_RUNTIME_TOKEN=dev, insecure TLS on for localhost.
  Remote relay: rig runtime login https://rig-runtime.slopkit.dev
  or RIG_RUNTIME_URL / --runtime. Current runtime is remembered in
  $XDG_CONFIG_HOME/rig/runtimes.json.
  rig runtime start writes $XDG_CONFIG_HOME/rig/runtime.json for local clients.
  session create starts a local runtime in the background if the runtime is local.
`;

const analyticsAnonymousId = loadAnalyticsInstallId();

class CliExit extends Error {
  constructor(readonly code: number) {
    super(`rig exited with code ${code}`);
    this.name = "CliExit";
  }
}

function pad(name: string, width = 16): string {
  return name.length >= width ? name : name + " ".repeat(width - name.length);
}

function cliArgs<T extends Parameters<typeof parseCli>[1]>(
  args: string[],
  options: T,
) {
  try {
    return parseCli(args, options);
  } catch (e) {
    die(e);
  }
}

function applyRuntimeFlag(url: string | undefined): void {
  if (!url) return;
  process.env.RIG_RUNTIME_URL = url;
  process.env.KIT_RUNTIME_URL = url;
}

function die(e: unknown, context: ErrorContext = {}): never {
  console.error(`error: ${formatRigError(e, context)}`);
  process.exit(1);
}

async function printVersion(root: string): Promise<void> {
  const { formatVersion, resolveBuildInfo } = await import("./lib/release-version.ts");
  console.log(formatVersion(resolveBuildInfo(root)));
}

async function dieSecretSpec(e: unknown): Promise<never> {
  const { formatSecretSpecError } = await import("./lib/secretspec-s3.ts");
  console.error(`error: ${formatSecretSpecError(e)}`);
  process.exit(1);
}

async function main(): Promise<void> {
  const startCwd = process.cwd();
  const workspaceRoot = resolveRootFrom(startCwd);
  const root = resolveRoot();
  if (isKitRoot(root)) process.chdir(root);

  const [cmd = "help", ...args] = Bun.argv.slice(2);
  if (isVersionFlag(cmd)) {
    await printVersion(root);
    return;
  }
  if (isHelpFlag(cmd) || cmd === "help") {
    const topic = args.find((a) => !isHelpFlag(a));
    console.log((topic && commandHelp(topic)) || USAGE);
    return;
  }
  if (args.some(isHelpFlag)) {
    console.log(commandHelp(cmd) ?? USAGE);
    return;
  }

  const needKit = (command: string) => {
    try {
      requireKitRoot(workspaceRoot, command);
    } catch (e) {
      die(e, { command });
    }
  };

  switch (cmd) {
    case "add": {
      const { positionals } = cliArgs(args, {});
      const ref = positionals[0];
      if (!ref) {
        console.error("error: rig add requires a published layer ref");
        process.exit(1);
      }
      const configPath = findKitConfig(startCwd) ?? join(startCwd, "rig.toml");
      const cfg = loadKitConfig(configPath);
      try {
        const { addLayer } = await import("./lib/add-layer.ts");
        const added = await addLayer(startCwd, ref, cfg);
        console.log(`added layer ${added.name} → ${added.url}`);
      } catch (e) {
        die(e, { command: "rig add", target: `layer '${ref}'`, layer: ref });
      }
      break;
    }
    case "new": {
      const { positionals } = cliArgs(args, {});
      const [kind, nameOrDir] = positionals;
      if (positionals.length > 2) {
        die("too many positional arguments for rig new");
      }
      if (kind !== "workspace" && kind !== "layer" && kind !== "agent") {
        console.error("error: usage: rig new workspace [dir] | rig new layer|agent <name>");
        process.exit(1);
      }
      const { createArtifact, writeWorkspace } = await import("./lib/new.ts");
      try {
        if (kind === "workspace") {
          if (nameOrDir?.startsWith("-")) {
            throw new Error("destination must not start with '-'");
          }
          const dir = nameOrDir
            ? resolve(startCwd, nameOrDir)
            : join(startCwd, "rig-workspace");
          const rel = relative(startCwd, dir);
          if (
            rel === ".." ||
            rel.startsWith(`..${process.platform === "win32" ? "\\" : "/"}`) ||
            isAbsolute(rel)
          ) {
            throw new Error(`destination must stay within '${startCwd}'`);
          }
          writeWorkspace(dir);
          console.log(`created workspace → ${nameOrDir ?? "rig-workspace"}`);
        } else {
          if (!nameOrDir) {
            console.error(`error: rig new ${kind} requires a name`);
            process.exit(1);
          }
          const result = createArtifact(startCwd, kind, nameOrDir);
          console.log(`created ${kind} ${nameOrDir} → ${result.path}`);
        }
      } catch (e) {
        die(e);
      }
      break;
    }
    case "config": {
      const { runConfigCommand } = await import("./lib/analytics-config.ts");
      await runConfigCommand(args);
      break;
    }
    case "list-layers":
    case "layers": {
      cliArgs(args, {});
      needKit("rig list-layers");
      const layers = await listLayers(root);
      console.log("Layers:");
      for (const layer of layers) {
        console.log(`  ${pad(layer.name)} ${layer.description}`);
      }
      break;
    }
    case "list-agents":
    case "agents": {
      cliArgs(args, {});
      needKit("rig list-agents");
      const agents = await listAgents(root);
      console.log("Agents:");
      for (const agent of agents) {
        console.log(`  ${pad(agent.name)} compose: ${agent.compose.join(" ")}`);
      }
      break;
    }
    case "inspect": {
      const { positionals } = cliArgs(args, {});
      const name = positionals[0];
      if (!name) {
        console.error("error: inspect requires a layer or agent name");
        process.exit(1);
      }
      await inspectTarget(workspaceRoot, name, startCwd);
      break;
    }
    case "shell": {
      const { values, positionals } = cliArgs(args, {
        runtime: { type: "string" },
        script: { type: "string" },
        "raw-secrets": { type: "boolean", default: false },
      });
      applyRuntimeFlag(values.runtime);
      const scriptFlag = values.script;
      const id = positionals[0];
      if (!id || id.startsWith("--")) {
        console.error("error: rig shell requires a session name or id");
        process.exit(1);
      }
      const target = runtimeFromEnv().baseUrl;
      if (!values.runtime && isLocalRuntimeUrl(target)) {
        const { ensureRuntimeBackground } = await import("./lib/serve.ts");
        await ensureRuntimeBackground({ root });
      }
      const { attachSession } = await import("./lib/attach.ts");
      try {
        if (scriptFlag) {
          const lines = scriptFlag.split(";").map((s) => s.trim()).filter(Boolean);
          const { output } = await attachSession(id, {
            surface: "shell",
            scriptLines: [...lines, "exit"],
            timeoutMs: 15000,
            rawSecrets: Boolean(values["raw-secrets"]),
          });
          process.stdout.write(output);
        } else if (!process.stdin.isTTY) {
          const info = await runtimeFromEnv().shellInfo(id);
          console.log(JSON.stringify(info, null, 2));
          console.error("hint: run in a TTY to attach the session shell");
        } else {
          await attachSession(id, {
            surface: "shell",
            rawSecrets: Boolean(values["raw-secrets"]),
          });
        }
      } catch (e) {
        console.error(`error: ${e instanceof Error ? e.message : String(e)}`);
        process.exit(1);
      }
      break;
    }
    case "secrets": {
      const { positionals } = cliArgs(args, {});
      const agent = positionals[0];
      if (!agent) {
        console.error("error: secrets requires an agent name");
        process.exit(1);
      }
      needKit("rig secrets");
      const { evalAgent } = await import("./lib/nix-eval.ts");
      const { runSecretsCheck } = await import("./lib/devenv.ts");
      const resolved = await evalAgent(root, agent);
      await runSecretsCheck(root, resolved.name);
      break;
    }
    case "publish": {
      needKit("rig publish");
      const { formatPublishLine, parsePublishArgs, publishAll, publishImage } =
        await import("./lib/publish.ts");
      let parsed;
      try {
        parsed = parsePublishArgs(args);
      } catch (e) {
        console.error(`error: ${e instanceof Error ? e.message : String(e)}`);
        process.exit(1);
      }
      const { createLiveTransfer } = await import("./lib/transfer-live.ts");
      const publishStartedAt = Date.now();
      const recordPublish = async (
        image: string,
        result: "success" | "failure",
        err: unknown,
      ) => {
        const safeRef = sanitizeAgentRef(image);
        if (!safeRef) return;
        await recordPublishEvent({
          anonymousId: analyticsAnonymousId,
          name: safeRef.name,
          kind: image.includes("/layers/") ? "layer" : "agent",
          tag: safeRef.tag,
          result,
          errorCategory: result === "failure" ? errorCategory(err) : "none",
          durationMs: Math.max(1, Date.now() - publishStartedAt),
        });
      };
      try {
        if (parsed.mode === "all") {
          const results = await publishAll(root, parsed.repo, parsed.tags, {
            system: parsed.system,
          });
          for (const result of results) {
            console.log(formatPublishLine(result));
            await recordPublish(result.image, "success", undefined);
          }
          break;
        }
        const tui = createLiveTransfer();
        const result = await publishImage(root, parsed.image, undefined, undefined, {
          onTransfer: tui.update,
          system: parsed.system,
        });
        tui.finish(undefined);
        console.log(formatPublishLine(result));
        await recordPublish(result.image, "success", undefined);
      } catch (e) {
        if (parsed.mode === "one") await recordPublish(parsed.image, "failure", e);
        await dieSecretSpec(e);
      }
      break;
    }
    case "card": {
      const { values, positionals } = cliArgs(args, {
        port: { type: "string" },
      });
      if (positionals[0] !== "serve") {
        console.error("error: usage: rig card serve [--port N]");
        process.exit(1);
      }
      needKit("rig card serve");
      const port = Number(values.port ?? "43191");
      const { generateLocalCards } = await import("./lib/card-serve.ts");
      const outDir = join(root, ".rig", "cards");
      await generateLocalCards(root, outDir);
      const server = Bun.serve({
        port,
        hostname: "127.0.0.1",
        async fetch(req) {
          const url = new URL(req.url);
          let path = url.pathname === "/" ? "/index.html" : url.pathname;
          if (path.endsWith("/")) path = `${path}index.html`;
          const decoded = decodeURIComponent(path);
          let file = Bun.file(join(outDir, decoded));
          if (!(await file.exists())) file = Bun.file(join(outDir, decoded, "index.html"));
          if (await file.exists()) return new Response(file);
          return new Response("not found", { status: 404 });
        },
      });
      console.log(`card preview → http://127.0.0.1:${server.port}/`);
      await new Promise(() => {});
      break;
    }
    case "pull": {
      const { positionals } = cliArgs(args, {});
      const ref = positionals[0];
      if (!ref) {
        console.error("error: pull requires an image or layer ref");
        process.exit(1);
      }
      const configPath = findKitConfig(root) ?? join(root, "rig.toml");
      const cfg = loadKitConfig(configPath);
      const { isImagePullRef, pullImage } = await import("./lib/pull-image.ts");
      if (isImagePullRef(ref, cfg)) {
        const pullStartedAt = Date.now();
        try {
          const { realizePulledImage } = await import("./lib/realize-image.ts");
          const { createLiveTransfer } = await import("./lib/transfer-live.ts");
          const { kitDataDir } = await import("../../runtime/src/session-fs.ts");
          const tui = createLiveTransfer();
          const { resolveNix } = await import("./lib/nix-bin.ts");
          const log = (message: string) => {
            if (!process.stderr.isTTY) console.error(`rig: ${message}`);
          };
          log("ensuring nix");
          await resolveNix();
          const result = await pullImage(ref, cfg, {
            onProgress: log,
          });
          await realizePulledImage(result, join(kitDataDir(), "store"), {
            onTransfer: tui.update,
          });
          const { openRigDb, recordPulledImage } = await import("./lib/local-images.ts");
          const db = openRigDb(kitDataDir());
          try {
            recordPulledImage(db, result);
          } finally {
            db.close();
          }
          tui.finish();
          const safeRef = sanitizeAgentRef(result.image);
          if (safeRef) {
            await recordPullEvent({
              anonymousId: analyticsAnonymousId,
              name: safeRef.name,
              kind: result.card.kind,
              tag: safeRef.tag,
              result: "success",
              bytes: result.card.sizeBytes,
              errorCategory: "none",
              durationMs: Math.max(1, Date.now() - pullStartedAt),
            });
          }
          console.log(
            result.storePath
              ? `pulled ${result.image} storePath=${result.storePath} cache=${result.cacheUrl}`
              : `pulled ${result.image} (no session root) cache=${result.cacheUrl}`,
          );
        } catch (e) {
          const safeRef = sanitizeAgentRef(ref);
          if (safeRef) {
            await recordPullEvent({
              anonymousId: analyticsAnonymousId,
              name: safeRef.name,
              kind: "agent",
              tag: safeRef.tag,
              result: "failure",
              errorCategory: errorCategory(e),
              durationMs: Math.max(1, Date.now() - pullStartedAt),
            });
          }
          die(e);
        }
        break;
      }
      const cache = envFirst("RIG_CACHE_DIR", "KIT_CACHE_DIR") ?? defaultCacheDir();
      const pullStartedAt = Date.now();
      try {
        const dest = await pullLayer(ref, cfg, cache);
        const safeRef = sanitizeAgentRef(ref);
        if (safeRef) {
          await recordPullEvent({
            anonymousId: analyticsAnonymousId,
            name: safeRef.name,
            kind: "layer",
            tag: safeRef.tag,
            result: "success",
            errorCategory: "none",
            durationMs: Math.max(1, Date.now() - pullStartedAt),
          });
        }
        console.log(dest);
      } catch (e) {
        const safeRef = sanitizeAgentRef(ref);
        if (safeRef) {
          await recordPullEvent({
            anonymousId: analyticsAnonymousId,
            name: safeRef.name,
            kind: "layer",
            tag: safeRef.tag,
            result: "failure",
            errorCategory: errorCategory(e),
            durationMs: Math.max(1, Date.now() - pullStartedAt),
          });
        }
        throw e;
      }
      break;
    }
    case "push": {
      const { positionals } = cliArgs(args, {});
      const ref = positionals[0];
      const pathArg = positionals[1];
      if (!ref) {
        console.error("error: push requires <image> [path]");
        process.exit(1);
      }
      const configPath = findKitConfig(root) ?? join(root, "rig.toml");
      const cfg = loadKitConfig(configPath);
      const { formatImageRef, isImageRepoRef } = await import("./lib/image-ref.ts");
      const { findPushSource, resolvePushImage } = await import("./lib/push-source.ts");
      let namedRegistry = false;
      if (isImageRepoRef(ref)) {
        try {
          const parsed = parseLayerRef(ref);
          namedRegistry = Boolean(cfg.registries[parsed.registry]);
        } catch {
          namedRegistry = false;
        }
      }
      if (isImageRepoRef(ref) && !namedRegistry) {
        const imageRef = resolvePushImage({
          dest: ref,
          path: pathArg,
          cwd: startCwd,
          kitRoot: root,
        });
        const { formatPublishLine, publishImage } = await import("./lib/publish.ts");
        try {
          const result = await publishImage(root, formatImageRef(imageRef));
          console.log(formatPublishLine(result));
        } catch (e) {
          await dieSecretSpec(e);
        }
        break;
      }
      const parsed = parseLayerRef(ref);
      const source = findPushSource({
        cwd: startCwd,
        path: pathArg,
        imageName: parsed.name,
        kitRoot: root,
        kindHint: "layer",
      });
      const dest = await pushLayer(source.dir, ref, cfg);
      console.log(dest);
      break;
    }
    case "build": {
      const { values, positionals } = cliArgs(args, {
        harness: { type: "string" },
        system: { type: "string" },
      });
      const harness = values.harness;
      const agent = positionals[0];
      if (!agent) {
        console.error("error: build requires an agent name");
        process.exit(1);
      }
      needKit("rig build");
      if (harness && harness !== "opencode" && harness !== "claude") {
        console.error(`error: unknown harness '${harness}' (supported: opencode, claude)`);
        process.exit(1);
      }
      let system;
      try {
        const { parseNixSystem } = await import("./lib/nix-system.ts");
        system = values.system ? parseNixSystem(values.system) : undefined;
      } catch (e) {
        console.error(`error: ${e instanceof Error ? e.message : String(e)}`);
        process.exit(1);
      }
      const { evalAgent } = await import("./lib/nix-eval.ts");
      const buildStartedAt = Date.now();
      const recordBuild = async (
        name: string,
        result: "success" | "failure",
        err: unknown,
      ) => {
        const safeRef = sanitizeAgentRef(`${name}@latest`);
        if (!safeRef) return;
        await recordBuildEvent({
          anonymousId: analyticsAnonymousId,
          name: safeRef.name,
          tag: safeRef.tag,
          result,
          errorCategory: result === "failure" ? errorCategory(err) : "none",
          durationMs: Math.max(1, Date.now() - buildStartedAt),
        });
      };
      let evaluated;
      try {
        evaluated = await evalAgent(root, agent);
      } catch (e) {
        await recordBuild(agent, "failure", e);
        die(e, { command: "rig build", target: `agent '${agent}'`, agent });
      }
      const agentName = evaluated.name;
      console.log(`build ${agentName}: ${evaluated.compose.join(" → ")} (flake .#agents-${agentName})`);
      const { materializeAgent } = await import("./lib/materialize.ts");
      let mat;
      try {
        mat = await materializeAgent(root, agentName, join(root, ".agent"), {
          attr: "default",
          system,
        });
      } catch (e) {
        await recordBuild(agentName, "failure", e);
        die(e, { command: "rig build", target: `agent '${agentName}'`, agent: agentName });
      }
      if (mat.errors.length) {
        console.error("materialize errors:");
        for (const e of mat.errors) console.error(`  ${e}`);
        process.exit(1);
      }
      console.log(
        `  materialized → ${mat.outDir} → ${mat.storePath} (files=${mat.files.length} skills=${mat.skills.length} mcp=${mat.mcpServers.length}) via nix build`,
      );
      if (harness === "opencode") {
        const hookPath = join(root, ".agent", "harness", "opencode", "opencode-kit-hooks.js");
        const { existsSync } = await import("node:fs");
        if (!existsSync(hookPath)) {
          console.error(`error: expected OpenCode hooks at ${hookPath}`);
          process.exit(1);
        }
        console.log(`  OpenCode hooks → ${hookPath}`);
      }
      if (harness === "claude") {
        const settingsPath = join(root, ".agent", ".claude", "settings.json");
        const { existsSync } = await import("node:fs");
        if (!existsSync(settingsPath)) {
          console.error(`error: expected Claude settings at ${settingsPath}`);
          process.exit(1);
        }
        console.log(`  Claude settings → ${settingsPath}`);
      }
      await recordBuild(agentName, "success", undefined);
      break;
    }
    case "agent": {
      await handlePulled("agent", args);
      break;
    }
    case "layer": {
      await handlePulled("layer", args);
      break;
    }
    case "repo": {
      await handleRepo(root, args);
      break;
    }
    case "session": {
      await handleSessions(args);
      break;
    }
    case "attach": {
      const { values, positionals } = cliArgs(args, {
        runtime: { type: "string" },
      });
      applyRuntimeFlag(values.runtime);
      const target = positionals[0];
      if (!target || target.startsWith("--")) {
        console.error("error: attach requires a session name or id");
        process.exit(1);
      }
      const { attachSession } = await import("./lib/attach.ts");
      try {
        if (!process.stdin.isTTY) {
          const info = await runtimeFromEnv().attachInfo(target);
          console.log(JSON.stringify(info, null, 2));
          console.error("hint: run in a TTY for interactive attach");
        } else {
          await attachSession(target);
        }
      } catch (e) {
        console.error(`error: ${e instanceof Error ? e.message : String(e)}`);
        process.exit(1);
      }
      break;
    }
    case "runtime": {
      await handleRuntime(root, args);
      break;
    }
    case "nuke": {
      const { values } = cliArgs(args, {
        confirm: { type: "boolean" },
      });
      if (!values.confirm) {
        console.error("error: rig nuke requires --confirm");
        process.exit(1);
      }
      try {
        const { stopBackgroundRuntime } = await import("./lib/serve.ts");
        await stopBackgroundRuntime();
      } catch {
        /* runtime may already be down */
      }
      const { collectNukePaths, nukeLocal } = await import("./lib/nuke.ts");
      const removed = nukeLocal({
        confirm: true,
        paths: collectNukePaths(process.env),
      });
      if (removed.length === 0) {
        console.log("nothing to remove");
        break;
      }
      for (const path of removed) {
        console.log(`removed ${path}`);
      }
      break;
    }
    case "update": {
      cliArgs(args, {});
      const { runInstallerUpdate } = await import("./lib/update.ts");
      const code = await runInstallerUpdate();
      if (code !== 0) process.exit(code);
      break;
    }
    case "version": {
      cliArgs(args, {});
      await printVersion(root);
      break;
    }
    case "help":
    case "-h":
    case "--help":
      cliArgs(args, {});
      console.log(USAGE);
      break;
    default:
      console.error(`unknown command: ${cmd}`);
      console.log(USAGE);
      process.exit(1);
  }
}

const nativeExit = process.exit;
process.exit = ((code?: number): never => {
  const exitCode = code ?? 0;
  process.exitCode = exitCode;
  throw new CliExit(exitCode);
}) as typeof process.exit;

try {
  await withAnalyticsLifecycle(
    {
      anonymousId: analyticsAnonymousId,
      args: Bun.argv.slice(2),
      cliVersion: process.env.RIG_VERSION ?? "dev",
    },
    main,
  );
} catch (e) {
  if (e instanceof CliExit) {
    process.exitCode = e.code;
  } else {
    console.error(`error: ${e instanceof Error ? e.message : String(e)}`);
    process.exitCode = 1;
  }
} finally {
  process.exit = nativeExit;
}

async function handleRuntime(root: string, args: string[]): Promise<void> {
  const sub = args[0];
  if (sub === "login" || sub === "list" || sub === "switch") {
    await handleRuntimeBook(args);
    return;
  }
  const { values, positionals } = cliArgs(args, {
    port: { type: "string" },
    foreground: { type: "boolean", short: "f" },
  });
  const [cmd] = positionals;
  const port = values.port ? Number(values.port) : undefined;
  const {
    ensureRuntimeBackground,
    restartRuntimeBackground,
    stopBackgroundRuntime,
    serveRuntime,
    runtimePidPath,
    runtimeLogPath,
  } = await import("./lib/serve.ts");

  switch (cmd) {
    case "__listen": {
      const { listenRuntime } = await import("../../runtime/src/listen.ts");
      await listenRuntime();
      break;
    }
    case "start": {
      if (values.foreground) {
        await serveRuntime({
          root,
          port,
          replace: true,
        });
        break;
      }
      const r = await ensureRuntimeBackground({ root, port });
      if (r.started) {
        console.log(`runtime started (background) → ${r.url}`);
      } else {
        console.log(`runtime already up → ${r.url}`);
      }
      console.log(`  config ${r.connectPath}`);
      console.log(`  log ${runtimeLogPath()}`);
      break;
    }
    case "restart": {
      const r = await restartRuntimeBackground({
        root,
        port,
      });
      console.log(`runtime restarted → ${r.url}`);
      console.log(`  config ${r.connectPath}`);
      console.log(`  log ${runtimeLogPath()}`);
      break;
    }
    case "stop": {
      await stopBackgroundRuntime();
      console.log(`runtime stop requested (pid file ${runtimePidPath()})`);
      break;
    }
    case "status": {
      const client = runtimeFromEnv();
      try {
        const res = await fetch(`${client.baseUrl.replace(/\/$/, "")}/healthz`, {
          // @ts-expect-error Bun tls
          tls: client.insecureTls ? { rejectUnauthorized: false } : undefined,
        });
        if (!res.ok) {
          console.log(`runtime: down (${client.baseUrl} → HTTP ${res.status})`);
          process.exitCode = 1;
          break;
        }
        const body = (await res.json()) as {
          ok?: boolean;
          service?: string;
          version?: string;
        };
        console.log(`runtime: up ${client.baseUrl}`);
        console.log(`  service: ${body.service ?? "?"}`);
        console.log(`  version: ${body.version ?? "(none)"}`);
      } catch (e) {
        console.log(
          `runtime: down (${client.baseUrl}) — ${e instanceof Error ? e.message : String(e)}`,
        );
        process.exitCode = 1;
      }
      break;
    }
    default:
      console.error(
        "usage: rig runtime start|restart|stop|status|login|switch|list",
      );
      process.exit(1);
  }
}

async function handlePulled(kind: "agent" | "layer", args: string[]): Promise<void> {
  const { values, positionals } = cliArgs(args, {
    runtime: { type: "string" },
    force: { type: "boolean" },
  });
  applyRuntimeFlag(values.runtime);
  const force = Boolean(values.force);
  const [sub, ...more] = positionals;
  const { kitDataDir } = await import("../../runtime/src/session-fs.ts");
  const {
    openRigDb,
    listLocalAgents,
    listLocalLayers,
    removeLocalAgent,
    removeLocalLayer,
  } = await import("./lib/local-images.ts");

  switch (sub) {
    case "list": {
      const db = openRigDb(kitDataDir());
      try {
        if (kind === "agent") {
          const agents = listLocalAgents(db);
          if (agents.length === 0) {
            console.log("No pulled agents.");
            break;
          }
          console.log("Pulled agents:");
          for (const agent of agents) {
            const compose = agent.compose.length ? agent.compose.join(" ") : "(none)";
            console.log(`  ${pad(agent.name)} ${agent.tag}  compose: ${compose}`);
          }
          break;
        }
        const layers = listLocalLayers(db);
        if (layers.length === 0) {
          console.log("No pulled layers.");
          break;
        }
        console.log("Pulled layers:");
        for (const layer of layers) {
          const used = layer.usedBy.length ? layer.usedBy.join(" ") : "(none)";
          console.log(`  ${pad(layer.name)} ${layer.tag}  used by: ${used}`);
        }
      } finally {
        db.close();
      }
      break;
    }
    case "remove": {
      const target = more[0];
      if (!target || target.startsWith("--")) {
        console.error(`error: ${kind} remove requires a name, name@tag, or image URL`);
        process.exit(1);
      }
      const db = openRigDb(kitDataDir());
      try {
        const remove = kind === "agent" ? removeLocalAgent : removeLocalLayer;
        const result = await remove(db, target, {
          destStore: join(kitDataDir(), "store"),
          force,
          listSessions: force
            ? undefined
            : () => runtimeFromEnv().list(),
        });
        console.log(`removed ${result.image}`);
        for (const name of result.dropped) {
          console.log(`  dropped ${name}`);
        }
        for (const name of result.kept) {
          console.log(`  kept ${name} (used by other images)`);
        }
      } catch (e) {
        console.error(`error: ${e instanceof Error ? e.message : String(e)}`);
        process.exit(1);
      } finally {
        db.close();
      }
      break;
    }
    default:
      console.error(
        `usage: rig ${kind} list|remove <name|image> [--force] [--runtime URL]`,
      );
      process.exit(1);
  }
}

async function handleRepo(root: string, args: string[]): Promise<void> {
  const { values, positionals } = cliArgs(args, {
    repo: { type: "string" },
    "dry-run": { type: "boolean" },
  });
  const [sub, target] = positionals;
  if (sub !== "remove") {
    console.error("usage: rig repo remove <name|image> [--repo URL] [--dry-run]");
    process.exit(1);
  }
  if (!target || target.startsWith("--")) {
    console.error("error: rig repo remove requires a name or image");
    process.exit(1);
  }

  const defaultRepo = values.repo ?? "https://repo.slopkit.dev";
  const { loadS3Credentials } = await import("./lib/secretspec-s3.ts");
  const { s3ClientForRepo } = await import("./lib/s3-repo.ts");
  const { loadCatalog } = await import("./lib/publish.ts");
  const { removeRepoArtifact, resolveRepoRemoveTarget } = await import("./lib/repo-remove.ts");

  let creds: S3Credentials;
  try {
    creds = await loadS3Credentials(root);
  } catch (e) {
    await dieSecretSpec(e);
  }

  const defaultClient = s3ClientForRepo(defaultRepo, creds);
  const defaultCatalog = await loadCatalog(defaultClient, defaultRepo);
  let resolved: RepoRemoveTarget;
  try {
    resolved = resolveRepoRemoveTarget(target, defaultRepo, defaultCatalog);
  } catch (e) {
    die(e, { command: "rig repo remove", target });
  }

  const client = resolved.repo === defaultRepo ? defaultClient : s3ClientForRepo(resolved.repo, creds);
  const catalog = resolved.repo === defaultRepo ? defaultCatalog : await loadCatalog(client, resolved.repo);
  const result = await removeRepoArtifact({
    root,
    client,
    ...resolved,
    dryRun: Boolean(values["dry-run"]),
    catalog,
    log: (message) => console.error(`rig: ${message}`),
  });

  console.log(
    `${result.dryRun ? "would remove" : "removed"} ${result.kind} ${result.name} from ${result.repo}`,
  );
  if (!result.catalogEntryRemoved) {
    console.log("  (no catalog entry found — deleted card objects only)");
  }
}

async function handleSessions(args: string[]): Promise<void> {
  const { values, positionals } = cliArgs(args, {
    runtime: { type: "string" },
    agent: { type: "string" },
    name: { type: "string" },
    backend: { type: "string" },
    prompt: { type: "string" },
    "workdir-host": { type: "string" },
    "workdir-clone": { type: "string" },
    "workdir-persistent": { type: "string" },
    "workdir-ref": { type: "string" },
  });
  applyRuntimeFlag(values.runtime);
  const [sub, ...rest] = positionals;
  const root = resolveRoot();
  const sessionAnalyticsStartedAt = Date.now();
  const sessionAnalyticsRef =
    sub === "create" && values.agent ? sanitizeAgentRef(values.agent) : null;

  let createAgentName: string | undefined;
  if (sub === "create") {
    if (!values.agent) {
      console.error("error: session create requires --agent");
      process.exit(1);
    }
    try {
      const { kitDataDir } = await import("../../runtime/src/session-fs.ts");
      const { resolveSessionAgent } = await import("./lib/session-agent.ts");
      const resolved = await resolveSessionAgent(values.agent, {
        root,
        dataDir: kitDataDir(),
      });
      createAgentName = resolved.agent;
      if (resolved.source === "catalog") {
        const { assertRequiredSecrets, loadAgentSecretsSync } = await import(
          "./lib/session-secrets.ts"
        );
        assertRequiredSecrets(loadAgentSecretsSync(root, resolved.agent));
      }
    } catch (e) {
      console.error(`error: ${e instanceof Error ? e.message : String(e)}`);
      process.exit(1);
    }
  }

  // session create (and other session cmds) auto-start a local runtime only.
  // --runtime / a remote RIG_RUNTIME_URL is the relay; do not spawn localhost.
  if (sub === "create" || sub === "list" || sub === "get" || sub === "suspend" || sub === "resume") {
    const target = runtimeFromEnv().baseUrl;
    if (!values.runtime && isLocalRuntimeUrl(target)) {
      const { ensureRuntimeBackground } = await import("./lib/serve.ts");
      try {
        await ensureRuntimeBackground({ root });
      } catch (e) {
        console.error(`error: ${e instanceof Error ? e.message : String(e)}`);
        process.exit(1);
      }
    }
  }

  const client = runtimeFromEnv();
  const withRuntime = async <T>(
    fn: () => Promise<T>,
    phase: "create" | "run" = "run",
  ): Promise<T> => {
    try {
      return await fn();
    } catch (e) {
      if (sub === "create" && sessionAnalyticsRef && phase === "create") {
        await recordRuntimeEvent({
          anonymousId: analyticsAnonymousId,
          runtimeCategory: client.baseUrl,
          runtimeUrl: client.baseUrl,
          runtimeVersion: "unknown",
          backend: values.backend ?? "nix",
          durationMs: Math.max(1, Date.now() - sessionAnalyticsStartedAt),
        });
      }
      const msg = e instanceof Error ? e.message : String(e);
      const hint =
        /SELF_SIGNED|self.?signed|CERT|certificate/i.test(msg)
          ? "\nhint: pull latest rig — localhost self-signed certs are accepted automatically"
          : /fetch|ECONNREFUSED|connection|Failed to connect|Unable to connect|Network/i.test(msg)
            ? "\nhint: run `rig runtime start` or retry session create (auto-starts runtime)"
            : "";
      console.error(`error: ${msg}${hint}`);
      process.exit(1);
    }
  };
  switch (sub) {
    case "list": {
      const sessions = await withRuntime(() => client.list());
      if (sessions.length === 0) {
        console.log("(no sessions)");
        return;
      }
      const { formatSessionRows } = await import("./lib/runtimes.ts");
      console.log(formatSessionRows(sessions));
      break;
    }
    case "get": {
      const id = rest[0];
      if (!id) {
        console.error("error: session get requires name or id");
        process.exit(1);
      }
      console.log(JSON.stringify(await withRuntime(() => client.get(id)), null, 2));
      break;
    }
    case "suspend":
    case "resume": {
      const id = rest[0];
      if (!id) {
        console.error(`error: session ${sub} requires name or id`);
        process.exit(1);
      }
      const session =
        sub === "suspend"
          ? await withRuntime(() => client.suspend(id))
          : await withRuntime(() => client.resume(id));
      console.log(JSON.stringify(session, null, 2));
      break;
    }
    case "create": {
      if (!values.agent) {
        console.error("error: session create requires --agent");
        process.exit(1);
      }
      const host = values["workdir-host"];
      const clone = values["workdir-clone"];
      const persistent = values["workdir-persistent"];
      const ref = values["workdir-ref"];
      const agentName = createAgentName ?? values.agent;
      const workdirKinds = [host, clone, persistent].filter(
        (value): value is string => value !== undefined,
      );
      if (workdirKinds.length > 1) {
        console.error(
          "error: session create accepts exactly one of --workdir-host, --workdir-clone, or --workdir-persistent",
        );
        process.exit(1);
      }
      if (ref && !clone) {
        console.error("error: --workdir-ref requires --workdir-clone");
        process.exit(1);
      }
      let workdir: WorkdirSpec | undefined;
      if (host) workdir = { kind: "host", path: host };
      else if (clone) {
        workdir = {
          kind: "clone",
          url: clone,
          ...(ref ? { ref } : {}),
        };
      } else if (persistent) {
        workdir = { kind: "persistent", name: persistent };
      }
      const runtimeRequestStartedAt = Date.now();
      const created = await withRuntime(() =>
        client.createSession({
          agent: agentName,
          image: values.agent,
          name: values.name,
          backend: (values.backend as "nix" | "firecracker" | undefined) ?? "nix",
          work: values.prompt ? { prompt: values.prompt } : undefined,
          workdir,
        }),
        "create",
      );
      const safeRef = sessionAnalyticsRef;
      if (safeRef) {
        await recordRuntimeEvent({
          anonymousId: analyticsAnonymousId,
          runtimeCategory: client.baseUrl,
          runtimeUrl: client.baseUrl,
          runtimeVersion: "unknown",
          backend: values.backend ?? "nix",
          durationMs: Math.max(1, Date.now() - runtimeRequestStartedAt),
        });
      }
      const { createLiveTransfer } = await import("./lib/transfer-live.ts");
      const tui = createLiveTransfer();
      if (created.transfer) tui.update(created.transfer);
      else {
        console.error(
          `rig: session ${created.name ?? created.id} ${created.status}${created.progress ? ` — ${created.progress}` : ""}`,
        );
      }
      const session = created.status === "creating"
        ? await withRuntime(
            () =>
              client.waitForSession(created.id, {
                onProgress: (current) => {
                  if (current.transfer) tui.update(current.transfer);
                  else {
                    const detail = current.progress ?? current.status;
                    console.error(`rig: session ${current.name ?? current.id} ${detail}`);
                  }
                },
              }),
            "run",
          )
        : created;
      tui.finish(session.transfer);
      if (session.status === "failed") {
        console.error(`error: session failed: ${session.error ?? "unknown error"}`);
        process.exit(1);
      }
      const { formatSessionStarted } = await import("./lib/session-summary.ts");
      let login: string | undefined;
      try {
        login = await client.createLoginTicket();
      } catch {
        login = undefined;
      }
      console.log(
        formatSessionStarted(session, client.baseUrl, login ? { login } : undefined),
      );
      break;
    }
    default:
      console.error("usage: rig session create|list|get …");
      process.exit(1);
  }
}

async function handleRuntimeBook(args: string[]): Promise<void> {
  const [sub, ...rest] = args;
  const {
    formatRuntimeList,
    loadRuntimeBook,
    loginRuntime,
    switchRuntime,
  } = await import("./lib/runtimes.ts");

  const fail = (message: string): never => {
    console.error(`error: ${message}`);
    process.exit(1);
  };

  switch (sub) {
    case "login": {
      const { values, positionals } = cliArgs(rest, {
        token: { type: "string" },
        name: { type: "string" },
      });
      const url = positionals[0];
      if (!url) fail("runtime login requires a URL");
      const token =
        values.token || envFirst("RIG_RUNTIME_TOKEN", "KIT_RUNTIME_TOKEN");
      if (!token) fail("runtime login requires --token or RIG_RUNTIME_TOKEN");
      const saved = loginRuntime({ url, token, name: values.name });
      console.error(`rig: runtime ${saved.name} → ${saved.url} (current)`);
      break;
    }
    case "list": {
      cliArgs(rest, {});
      console.log(formatRuntimeList());
      break;
    }
    case "switch": {
      const { positionals } = cliArgs(rest, {});
      let name = positionals[0];
      if (!name) {
        const book = loadRuntimeBook();
        const { switchPreview } = await import("./lib/runtimes.ts");
        const preview = await switchPreview({
          book,
          listSessions:
            book.current && process.env.RIG_NO_PICK !== "1"
              ? async () => runtimeFromEnv().list()
              : undefined,
        });
        console.log(preview);
        const canPick =
          process.env.RIG_NO_PICK !== "1" &&
          process.stdin.isTTY === true &&
          process.stderr.isTTY === true;
        if (!canPick) {
          fail("rig runtime switch requires a name (not a TTY)");
        }
        const { pickLabel } = await import("./lib/runtime-pick.ts");
        const labels = book.runtimes.map((entry) => entry.name);
        const picked = await pickLabel(labels);
        if (!picked) fail("cancelled");
        name = picked;
      }
      const selected = switchRuntime(name);
      console.error(`rig: current runtime: ${selected.name} (${selected.url})`);
      break;
    }
    default:
      fail("usage: rig runtime login|switch|list");
  }
}
