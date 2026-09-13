import { constants as osConstants } from "node:os";
import {
  beginSessionTurn,
  completeSessionTurn,
  type AcpBridge,
  type RunHarnessFn,
} from "./acp.ts";
import type { SessionRecord } from "./backends/types.ts";
import {
  enqueueSessionWork,
  runSessionHarness,
  type HarnessRunResult,
} from "./harness-runner.ts";

export type SessionWork = { prompt?: string; event?: unknown };

const SIGNAL_BY_NUMBER = new Map<number, string>(
  Object.entries(osConstants.signals).map(([name, num]) => [num, name]),
);

function signalNameForExit(code: number): string | undefined {
  if (!Number.isInteger(code) || code <= 128) return undefined;
  return SIGNAL_BY_NUMBER.get(code - 128);
}

function formatAgentExit(code: number): string {
  const name = signalNameForExit(code);
  if (name) return `agent process exited with status code ${code} (${name})`;
  return `agent process exited with status code ${code}`;
}

function fillEmptyErrorOutput(result: HarnessRunResult): HarnessRunResult {
  if (result.stopReason !== "error") return result;
  if (result.output.trim() !== "") return result;
  return { ...result, output: formatAgentExit(result.code) };
}

export async function enqueueSessionTurn(
  session: SessionRecord,
  work: SessionWork | undefined,
  deps: {
    bridge: AcpBridge;
    runHarness?: RunHarnessFn;
  },
): Promise<HarnessRunResult> {
  return enqueueSessionWork(session.id, async () => {
    beginSessionTurn(deps.bridge, session.id, work?.prompt ?? "");
    const run = deps.runHarness ?? runSessionHarness;
    const result = await run(session, work, {
      onUpdate: (update) => {
        deps.bridge.pushUpdate(session.id, update);
      },
    });
    const filled = fillEmptyErrorOutput(result);
    completeSessionTurn(deps.bridge, session.id, filled.output, filled.updates, {
      streamedUpdates: filled.streamedUpdates,
    });
    return filled;
  });
}
