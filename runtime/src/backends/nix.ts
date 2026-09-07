import { isSessionImageRef } from "../../../rig/src/lib/image-ref.ts";
import { resolveNix } from "../../../rig/src/lib/nix-bin.ts";
import { evalCatalog } from "../../../rig/src/lib/nix-eval.ts";
import { resolveAgentName } from "../../../rig/src/lib/resolve-agent.ts";
import { resolveImageOutputs } from "../image-outputs.ts";
import type { Backend, SessionRecord, SessionSpec } from "./types.ts";
import { applySandboxPolicy } from "../sandbox.ts";
import { prepareSessionFs } from "../session-fs.ts";
import {
  startSessionProcesses,
  stopSessionProcesses,
} from "../session-processes.ts";
import {
  agencySessionSecrets,
  enqueueSessionWork,
  runSessionHarness,
} from "../harness-runner.ts";

/** Debug backend: records sessions without MicroVM (no RAM suspend). */
export function createNixBackend(
  opts:
    | {
        workspaceRoot?: string;
        resolveOutputs?: (
          agent: string,
        ) => Promise<{ materialize: string; root: string }>;
      }
    | string = {},
): Backend {
  const workspaceRoot =
    typeof opts === "string"
      ? opts
      : opts.workspaceRoot ?? process.cwd();
  const resolveOutputs =
    typeof opts === "string" || opts.resolveOutputs === undefined
      ? (agent: string) => resolveAgentOutputs(workspaceRoot, agent)
      : opts.resolveOutputs;

  return {
    id: "nix",
    async create(spec: SessionSpec): Promise<SessionRecord> {
      const workdir = spec.workdir ?? {
        kind: "persistent" as const,
        name: spec.id,
      };
      const outputs = await resolveOutputs(spec.agent);
      const secrets = agencySessionSecrets(spec.agent);
      const fs = await prepareSessionFs({
        sessionId: spec.id,
        workdir,
        rootStorePath: outputs.root,
        materializeStorePath: outputs.materialize,
        cloneToken: secrets.GITLAB_TOKEN,
        gitlabHost: secrets.GITLAB_HOST,
      });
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
      };
      await startSessionProcesses(session);
      if (spec.work?.prompt) {
        const result = await enqueueSessionWork(session.id, () =>
          runSessionHarness(session, spec.work),
        );
        if (result.stopReason === "error") {
          const clip = result.output.length > 4000
            ? `${result.output.slice(0, 4000)}…`
            : result.output;
          console.error(
            `[rig-runtime] session ${spec.name ?? spec.id} harness failed ` +
              `(code ${result.code}): ${clip}`,
          );
        }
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
      return { ...session, status: "running" };
    },
    async stop(session: SessionRecord): Promise<SessionRecord> {
      await stopSessionProcesses(session);
      return { ...session, status: "stopped" };
    },
  };
}

async function resolveAgentOutputs(
  workspaceRoot: string,
  agent: string,
): Promise<{ materialize: string; root: string }> {
  if (isSessionImageRef(agent)) {
    return resolveImageOutputs(agent);
  }
  const build = async (attribute: string): Promise<string> => {
    const nix = await resolveNix();
    const proc = Bun.spawn(
      [
        nix,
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
  const resolved = resolveAgentName(agent, Object.values(catalog.agents));
  const name = resolved.name;
  return {
    materialize: await build(`agents-${name}`),
    root: await build(`agents-${name}-root`),
  };
}
