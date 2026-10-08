// Portable layer hooks for the Flue harness.
//
// Materialize writes the supported portable hooks into `$HOME/harness.json`
// (`modules/harness/flue.nix`). The warm service installs this subscriber on the
// `@flue/runtime` observation stream before `start()`, then maps Flue events
// onto the portable hook ids:
//
//   agent_start       -> session.start
//   submission_queued -> prompt.submit
//   idle              -> session.idle
//   tool (terminal)   -> tool.after
//
// `tool.before` cannot block at the harness level with the current Flue API, so
// it is unsupported and never installed (see `modules/harness/flue.nix`).
//
// The emitted `KIT_HOOK_META` mirrors the OpenCode shape: `hook`, `layer`,
// `input` (with the tool name), and `output` (normalized args and exit code).
// Flue's built-in shell tool does not flag a non-zero exit as a tool error, so
// success is read from `result.details.exitCode`, not from `isError`.
import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { join } from "node:path";

// execve rejects one env string over MAX_ARG_STRLEN (128 KiB), so bound the
// payload the same way the OpenCode plugin does: drop `output` first, then
// everything but the hook identity. Hooks must treat a missing field as
// "no detail available".
const MAX_META_BYTES = 64 * 1024;

/** Read the portable hook list materialize wrote next to the agent files. */
export function loadHooks(home = process.env.HOME || "/home/agent") {
  try {
    const parsed = JSON.parse(readFileSync(join(home, "harness.json"), "utf8"));
    if (!Array.isArray(parsed.hooks)) return [];
    return parsed.hooks.filter(
      (hook) =>
        hook &&
        typeof hook.command === "string" &&
        typeof hook.hook === "string" &&
        typeof hook.layer === "string",
    );
  } catch {
    return [];
  }
}

/** Normalize Flue tool args to the OpenCode `output.args` object shape. */
export function normalizeArgs(args) {
  if (typeof args === "string") return { command: args };
  if (args && typeof args === "object" && !Array.isArray(args)) return args;
  return {};
}

/** Exit code of a terminal tool event; shell success/failure lives here. */
export function exitCodeOf(observation) {
  const result = observation?.effectiveResult ?? observation?.result;
  const code = result?.details?.exitCode ?? result?.exitCode;
  if (typeof code === "number") return code;
  return observation?.isError ? 1 : 0;
}

export function encodeMeta(meta) {
  const encoded = JSON.stringify(meta);
  if (encoded === undefined || Buffer.byteLength(encoded) <= MAX_META_BYTES) {
    return encoded;
  }
  const rest = { ...meta };
  delete rest.output;
  const trimmed = JSON.stringify({ ...rest, output: null, outputOmitted: true });
  if (Buffer.byteLength(trimmed) <= MAX_META_BYTES) return trimmed;
  return JSON.stringify({ hook: meta.hook, layer: meta.layer, metaOmitted: true });
}

/**
 * Build the observation handler. `run(command, meta)` is injected so tests can
 * observe hook execution without spawning processes.
 *
 * `session.start` fires once per process (the warm service is one session); the
 * other events carry `event` (session hooks) or `input` (prompt.submit) to match
 * the documented portable-hook shape. `prompt.submit` is de-duplicated by
 * `submissionId` because Flue re-emits `submission_queued` on replay.
 */
export function createHookHandler({ hooks, run }) {
  const toolCalls = new Map();
  const seenSubmissions = new Set();
  let started = false;
  const runHooks = (hookId, meta) => {
    for (const hook of hooks) {
      if (hook.hook !== hookId) continue;
      run(hook.command, { ...meta, layer: hook.layer });
    }
  };
  return function handle(observation) {
    if (!observation || typeof observation !== "object") return;
    if (observation.type === "tool_start") {
      if (typeof observation.toolCallId === "string") {
        toolCalls.set(observation.toolCallId, {
          toolName:
            typeof observation.toolName === "string" ? observation.toolName : "",
          args: normalizeArgs(observation.args),
        });
      }
      return;
    }
    if (observation.type === "tool") {
      const stashed =
        typeof observation.toolCallId === "string"
          ? toolCalls.get(observation.toolCallId)
          : undefined;
      if (typeof observation.toolCallId === "string") {
        toolCalls.delete(observation.toolCallId);
      }
      runHooks("tool.after", {
        hook: "tool.after",
        input: {
          tool:
            (typeof observation.toolName === "string" && observation.toolName) ||
            stashed?.toolName ||
            "",
        },
        output: { args: stashed?.args ?? {}, exitCode: exitCodeOf(observation) },
      });
      return;
    }
    if (observation.type === "agent_start") {
      if (started) return;
      started = true;
      runHooks("session.start", { hook: "session.start", event: observation });
      return;
    }
    if (observation.type === "idle") {
      runHooks("session.idle", { hook: "session.idle", event: observation });
      return;
    }
    if (observation.type === "submission_queued") {
      const id =
        typeof observation.submissionId === "string"
          ? observation.submissionId
          : undefined;
      if (id !== undefined && seenSubmissions.has(id)) return;
      if (id !== undefined) seenSubmissions.add(id);
      runHooks("prompt.submit", { hook: "prompt.submit", input: observation });
    }
  };
}

/** Default runner: spawn the hook command, log a failure, never throw. */
export function spawnHook(command, meta) {
  const child = spawn(command, {
    shell: true,
    stdio: ["ignore", "ignore", "pipe"],
    env: { ...process.env, KIT_HOOK_META: encodeMeta(meta) },
  });
  let stderr = "";
  child.stderr.on("data", (chunk) => {
    stderr += chunk.toString();
  });
  child.on("error", (error) => {
    console.error(`[flue-agent-server] hook failed to start: ${error.message}`);
  });
  child.on("close", (code) => {
    if (code !== 0) {
      console.error(
        `[flue-agent-server] hook '${meta.hook}' (${meta.layer}) exited with code ${code}: ${stderr.trim()}`,
      );
    }
  });
  if (typeof child.unref === "function") child.unref();
}

/**
 * Install the portable hooks on an `observe` function. Returns the unsubscribe
 * function `observe` returned, or a no-op when there is nothing to install.
 */
export function installPortableHooks(observe, options = {}) {
  const hooks = options.hooks ?? loadHooks(options.home);
  if (hooks.length === 0) return () => {};
  const handler = createHookHandler({ hooks, run: options.run ?? spawnHook });
  return observe(handler);
}
