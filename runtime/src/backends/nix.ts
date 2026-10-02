import { resolveNix } from "../../../rig/src/lib/nix-bin.ts";
import { evalCatalog } from "../../../rig/src/lib/nix-eval.ts";
import { findCatalogAgent } from "../../../rig/src/lib/resolve-agent.ts";
import { sessionAgentSource } from "../agent-source.ts";
import { resolveImageOutputs } from "../image-outputs.ts";
import { reportProgress } from "../progress.ts";
import type { Backend, CreateHooks, SessionRecord, SessionSpec } from "./types.ts";
import { applySandboxPolicy } from "../sandbox.ts";
import { stopSecretGuardSocket } from "../secret-guard.ts";
import { prepareSessionFs } from "../session-fs.ts";
import {
  sessionHasProcesses,
  startSessionProcesses,
  stopSessionProcesses,
} from "../session-processes.ts";
import {
  sessionHasAgentProcess,
  startSessionServices,
  stopSessionServices,
} from "../session-services.ts";
import {
  agencySessionSecrets,
  roleFromAgentName,
  agencyMrEnvFromWork,
} from "../harness-runner.ts";
import { runtimeLog } from "../log.ts";
import { getAcpBridge, type RunHarnessFn } from "../acp.ts";
import { enqueueSessionTurn } from "../session-turn.ts";
import { getSessionLogStore } from "../session-logs.ts";

function noteProcess(sessionId: string, text: string): void {
  const line = text.endsWith("\n") ? text : `${text}\n`;
  getSessionLogStore().append(sessionId, {
    stream: "process",
    channel: "stdout",
    text: line,
  });
}
function secretPresence(
  secrets: Record<string, string>,
  agent: string,
  env: NodeJS.ProcessEnv = process.env,
): string {
  const role = roleFromAgentName(agent);
  const roleKey = `KIT_TOKEN_${role.toUpperCase()}`;
  const flags = [
    `role=${role}`,
    `GITLAB_TOKEN=${secrets.GITLAB_TOKEN ? "set" : "missing"}`,
    `${roleKey}=${env[roleKey] ? "set" : "missing"}`,
    `DEEPSEEK_API_KEY=${secrets.DEEPSEEK_API_KEY ? "set" : "missing"}`,
    `FLUE_DATABASE_URL=${secrets.FLUE_DATABASE_URL ? "set" : "missing"}`,
    `FLUE_MODEL=${secrets.FLUE_MODEL ? "set" : "missing"}`,
  ];
  return flags.join(" ");
}

function clipOutput(output: string, max = 4000): string {
  return output.length > max ? `${output.slice(0, max)}…` : output;
}

/** Debug backend: records sessions without MicroVM (no RAM suspend). */
type NixBackendOpts = {
  workspaceRoot?: string;
  resolveOutputs?: (
    agent: string,
  ) => Promise<{ materialize: string; root: string; avatarUrl?: string }>;
  runHarness?: RunHarnessFn;
};

const runHarnessByBackend = new WeakMap<Backend, RunHarnessFn>();

export function nixBackendRunHarness(
  backend: Backend,
): RunHarnessFn | undefined {
  return runHarnessByBackend.get(backend);
}

export async function startNixRuntime(
  session: SessionRecord,
  _opts?: { runHarness?: RunHarnessFn },
): Promise<void> {
  const secrets = agencySessionSecrets(session.agent);
  await Promise.all([
    startSessionProcesses(session, { env: { ...(session.env ?? {}), ...secrets } }),
    startSessionServices(session, {
      env: {
        ...secrets,
        ...agencyMrEnvFromWork(session.work),
        CI_PROJECT_DIR: "/home/agent/workdir",
        CI_API_V4_URL: `https://${secrets.GITLAB_HOST || "gitlab.techtailors.net"}/api/v4`,
      },
    }),
  ]);
}

export function createNixBackend(opts: NixBackendOpts | string = {}): Backend {
  const workspaceRoot =
    typeof opts === "string"
      ? opts
      : opts.workspaceRoot ?? process.cwd();
  const resolveOutputs =
    typeof opts === "string" || opts.resolveOutputs === undefined
      ? (agent: string) => resolveAgentOutputs(workspaceRoot, agent)
      : opts.resolveOutputs;
  const runHarness =
    typeof opts === "string" ? undefined : opts.runHarness;

  const backend: Backend = {
    id: "nix",
    async create(spec: SessionSpec, hooks?: CreateHooks): Promise<SessionRecord> {
      const label = spec.name ?? spec.id;
      const workdir = spec.workdir ?? {
        kind: "persistent" as const,
        name: spec.id,
      };
      runtimeLog(
        `session ${label} nix create start agent=${spec.agent} ` +
          `workdir.kind=${workdir.kind}` +
          (workdir.kind === "clone"
            ? ` url=${workdir.url} ref=${workdir.ref ?? "(default)"}`
            : ""),
      );
      const outputs = await resolveOutputs(spec.agent);
      runtimeLog(
        `session ${label} roots materialize=${outputs.materialize} root=${outputs.root}`,
      );
      noteProcess(
        spec.id,
        `roots materialize=${outputs.materialize} root=${outputs.root}`,
      );
      const secrets = agencySessionSecrets(spec.agent);
      runtimeLog(`session ${label} secrets ${secretPresence(secrets, spec.agent)}`);
      noteProcess(spec.id, `secrets ${secretPresence(secrets, spec.agent)}`);
      const fs = await prepareSessionFs({
        sessionId: spec.id,
        workdir,
        rootStorePath: outputs.root,
        materializeStorePath: outputs.materialize,
        cloneToken: secrets.GITLAB_TOKEN,
        gitlabHost: secrets.GITLAB_HOST,
      });
      runtimeLog(
        `session ${label} fs ready home=${fs.homeDir} workdir=${fs.workdirHostPath}`,
      );
      noteProcess(
        spec.id,
        `fs ready home=${fs.homeDir} workdir=${fs.workdirHostPath}`,
      );
      hooks?.persistFs?.(fs);
      const sandbox = applySandboxPolicy(workspaceRoot, "nix");
      const session: SessionRecord = {
        ...spec,
        workdir,
        fs,
        status: "running",
        createdAt: new Date().toISOString(),
        attachUrl: `/v1/sessions/${spec.id}/attach`,
        acpUrl: `/v1/sessions/${spec.id}/acp`,
        sandbox,
        ...(outputs.avatarUrl ? { avatarUrl: outputs.avatarUrl } : {}),
      };
      await startNixRuntime(session, { runHarness });
      hooks?.beforeWork?.(session);
      const prompt = spec.work?.prompt;
      if (prompt) {
        runtimeLog(`session ${label} harness enqueue`);
        noteProcess(session.id, "harness enqueue");
        const bridge = getAcpBridge();
        // Same as trigger prompts: create returns running; the first turn is queued.
        void enqueueSessionTurn(session, spec.work, {
          bridge,
          runHarness,
        }).then((result) => {
          if (result.stopReason === "error") {
            runtimeLog(
              `session ${label} harness failed (code ${result.code}): ` +
                clipOutput(result.output),
            );
            noteProcess(session.id, `harness failed code=${result.code}`);
          } else {
            runtimeLog(
              `session ${label} harness ok (code ${result.code}) ` +
                `outputBytes=${Buffer.byteLength(result.output, "utf8")}` +
                (result.output
                  ? ` preview=${JSON.stringify(clipOutput(result.output, 200))}`
                  : ""),
            );
            noteProcess(
              session.id,
              `harness ok code=${result.code} outputBytes=${Buffer.byteLength(result.output, "utf8")}`,
            );
          }
        });
      } else {
        runtimeLog(`session ${label} no initial work.prompt — harness skipped`);
        noteProcess(session.id, "harness skipped — no initial work.prompt");
      }
      return session;
    },
    async suspend(session: SessionRecord): Promise<SessionRecord> {
      if (session.status !== "running" && session.status !== "idle") {
        throw new Error(`cannot suspend session in status ${session.status}`);
      }
      // No RAM snapshot — park as idle.
      return { ...session, status: "idle" };
    },
    async resume(session: SessionRecord): Promise<SessionRecord> {
      if (session.status !== "idle" && session.status !== "suspended") {
        throw new Error(`cannot resume session in status ${session.status}`);
      }
      if (
        !sessionHasProcesses(session.id) &&
        !sessionHasAgentProcess(session.id)
      ) {
        await stopSessionProcesses(session);
        await stopSessionServices(session);
        await startNixRuntime(session);
      }
      return { ...session, status: "running" };
    },
    async stop(session: SessionRecord): Promise<SessionRecord> {
      await stopSessionProcesses(session);
      await stopSessionServices(session);
      stopSecretGuardSocket(session.id);
      return { ...session, status: "stopped" };
    },
  };
  if (runHarness) runHarnessByBackend.set(backend, runHarness);
  return backend;
}

async function resolveAgentOutputs(
  workspaceRoot: string,
  agent: string,
): Promise<{ materialize: string; root: string; avatarUrl?: string }> {
  const source = sessionAgentSource(agent, workspaceRoot);
  if (source.kind === "image") {
    return resolveImageOutputs(source.ref);
  }
  reportProgress(`evaluating catalog for ${source.name}`);
  const build = async (attribute: string): Promise<string> => {
    const nix = await resolveNix();
    const proc = Bun.spawn(
      [
        nix,
        "--extra-experimental-features",
        "nix-command flakes",
        "build",
        `${workspaceRoot}#${attribute}`,
        "--print-out-paths",
        "--no-link",
      ],
      { stdout: "pipe", stderr: "pipe" },
    );
    const [exit, stdout, stderr] = await Promise.all([
      proc.exited,
      new Response(proc.stdout).text(),
      new Response(proc.stderr).text(),
    ]);
    if (exit !== 0) {
      throw new Error(`nix build ${attribute} failed: ${stderr.trim()}`);
    }
    const outputPath = stdout.trim().split(/\s+/)[0];
    if (!outputPath) {
      throw new Error(`nix build ${attribute} produced no output path`);
    }
    return outputPath;
  };

  const catalog = await evalCatalog(workspaceRoot);
  const resolved = findCatalogAgent(catalog.agents, source.name);
  const name = resolved.name;
  const avatar = (resolved.avatar ?? "").trim();
  reportProgress(`building agents-${name}`);
  const [materialize, root] = await Promise.all([
    build(`agents-${name}`),
    build(`agents-${name}-root`),
  ]);
  return {
    materialize,
    root,
    ...( /^https?:\/\//i.test(avatar) ? { avatarUrl: avatar } : {}),
  };
}
