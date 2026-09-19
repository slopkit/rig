import type { Backend, SessionRecord, SessionSpec } from "./backends/types.ts";
import { createNixBackend } from "./backends/nix.ts";
import { createFirecrackerBackend } from "./backends/firecracker.ts";
import { allocateSessionName } from "./session-names.ts";
import { runtimeLog } from "./log.ts";
import { withSessionProgress } from "./progress.ts";
import { getSessionLogStore } from "./session-logs.ts";
import {
  deleteSessionRow,
  loadSessionRows,
  type TurnState,
  upsertSessionRow,
} from "./session-db.ts";
import {
  beginSessionAnalytics,
  completeSessionAnalytics,
  resumeSessionAnalytics,
  settleSessionAnalytics,
  suspendSessionAnalytics,
} from "./analytics.ts";

export type SessionStoreOpts = {
  persist?: boolean;
  dataDir?: string;
};

function newId(): string {
  return crypto.randomUUID();
}

/** Create / runtime progress lines for the Process tab. */
function noteProcess(sessionId: string, text: string): void {
  const line = text.endsWith("\n") ? text : `${text}\n`;
  getSessionLogStore().append(sessionId, {
    stream: "process",
    channel: "stdout",
    text: line,
  });
}

export class SessionStore {
  private byId = new Map<string, SessionRecord>();
  private byName = new Map<string, string>();
  private pending = new Map<string, SessionSpec>();
  private turnState = new Map<string, TurnState>();
  private backends: Record<string, Backend>;
  private persist: boolean;
  private dataDir?: string;

  constructor(
    backends?: Record<string, Backend>,
    opts?: SessionStoreOpts,
  ) {
    this.backends = backends ?? {
      nix: createNixBackend(),
      firecracker: createFirecrackerBackend(),
    };
    this.persist = opts?.persist ?? false;
    this.dataDir = opts?.dataDir;
    if (this.persist) this.loadPersisted();
  }

  /** When persist is on, load rows into byId/byName. */
  loadPersisted(): void {
    for (const { record, turnState } of loadSessionRows(this.dataDir)) {
      this.byId.set(record.id, record);
      if (record.name) this.byName.set(record.name, record.id);
      this.turnState.set(record.id, turnState);
    }
  }

  setTurnState(id: string, state: TurnState): void {
    this.turnState.set(id, state);
    this.write(id);
  }

  getTurnState(id: string): TurnState {
    return this.turnState.get(id) ?? "idle";
  }

  private write(id: string): void {
    if (!this.persist) return;
    const record = this.byId.get(id);
    if (!record) return;
    upsertSessionRow(
      { record, turnState: this.turnState.get(id) ?? "idle" },
      this.dataDir,
    );
  }

  beginCreate(input: {
    name?: string;
    image?: string;
    agent: string;
    backend?: "nix" | "firecracker";
    work?: SessionSpec["work"];
    workdir?: SessionSpec["workdir"];
  }): SessionRecord {
    const backendId = input.backend ?? "nix";
    if (!this.backends[backendId]) throw new Error(`unknown backend '${backendId}'`);

    const id = newId();
    let name = input.name;
    if (name) {
      if (this.byName.has(name)) {
        throw new Error(`session name already exists: ${name}`);
      }
    } else {
      name = allocateSessionName(input.image ?? input.agent, this.byName.keys());
    }
    this.byName.set(name, id);

    const spec: SessionSpec = {
      id,
      name,
      agent: input.agent,
      backend: backendId,
      work: input.work,
      workdir: input.workdir,
    };
    const record: SessionRecord = {
      ...spec,
      status: "creating",
      createdAt: new Date().toISOString(),
      progress: "starting",
      attachUrl: `/v1/sessions/${id}/attach`,
      acpUrl: `/v1/sessions/${id}/acp`,
    };
    this.pending.set(id, spec);
    this.byId.set(id, record);
    beginSessionAnalytics(record);
    runtimeLog(`session ${name} creating agent=${input.agent} backend=${backendId}`);
    noteProcess(id, `creating agent=${input.agent} backend=${backendId}`);
    this.write(id);
    return record;
  }

  setProgress(id: string, progress: string, transfer?: SessionRecord["transfer"]): void {
    const current = this.byId.get(id);
    if (!current || current.status !== "creating") return;
    this.byId.set(id, { ...current, progress, transfer });
    runtimeLog(`session ${current.name ?? id}: ${progress}`);
    noteProcess(id, progress);
  }

  async runCreate(id: string): Promise<SessionRecord> {
    const spec = this.pending.get(id);
    const current = this.byId.get(id);
    if (!spec || !current) throw new Error(`session not found: ${id}`);
    const backend = this.backends[spec.backend];
    try {
      const record = await withSessionProgress(
        (update) => this.setProgress(id, update.message, update.transfer),
        () =>
          backend.create(spec, {
            persistFs: (fs) => {
              const current = this.byId.get(id);
              if (!current) return;
              this.byId.set(id, { ...current, fs });
              this.write(id);
            },
            beforeWork: (next) => {
              this.byId.set(id, next);
              if (spec.work?.prompt) this.setTurnState(id, "in_flight");
              this.write(id);
            },
          }),
      );
      this.pending.delete(id);
      this.byId.set(id, { ...record, progress: undefined, transfer: undefined });
      runtimeLog(`session ${record.name ?? id} ${record.status}`);
      noteProcess(id, `status=${record.status}`);
      const settled = this.byId.get(id)!;
      settleSessionAnalytics(settled);
      this.write(id);
      return settled;
    } catch (e) {
      this.pending.delete(id);
      const error = e instanceof Error ? e.message : String(e);
      const latest = this.byId.get(id) ?? current;
      this.byId.set(id, {
        ...latest,
        status: "failed",
        progress: undefined,
        transfer: undefined,
        error,
      });
      runtimeLog(`session ${latest.name ?? id} failed: ${error}`);
      noteProcess(id, `failed: ${error}`);
      const failed = this.byId.get(id)!;
      settleSessionAnalytics(failed);
      this.write(id);
      return failed;
    }
  }

  async create(input: {
    name?: string;
    image?: string;
    agent: string;
    backend?: "nix" | "firecracker";
    work?: SessionSpec["work"];
    workdir?: SessionSpec["workdir"];
  }): Promise<SessionRecord> {
    const record = this.beginCreate(input);
    return this.runCreate(record.id);
  }

  get(id: string): SessionRecord | undefined {
    return this.byId.get(id);
  }

  getByName(name: string): SessionRecord | undefined {
    const id = this.byName.get(name);
    return id ? this.byId.get(id) : undefined;
  }

  list(): SessionRecord[] {
    return [...this.byId.values()];
  }

  async whenSettled(id: string, timeoutMs = 120_000): Promise<SessionRecord> {
    const start = Date.now();
    while (Date.now() - start < timeoutMs) {
      const session = this.get(id);
      if (!session) throw new Error(`session not found: ${id}`);
      if (session.status !== "creating") return session;
      await Bun.sleep(25);
    }
    throw new Error(`session ${id} still creating after ${timeoutMs}ms`);
  }

  async whenReady(_id: string, _timeoutMs = 120_000): Promise<void> {}

  async suspend(idOrName: string): Promise<SessionRecord> {
    const session = this.resolve(idOrName);
    const backend = this.backends[session.backend];
    if (!backend.suspend) throw new Error(`backend '${session.backend}' cannot suspend`);
    const next = await backend.suspend(session);
    this.byId.set(session.id, next);
    suspendSessionAnalytics(next);
    this.write(session.id);
    return next;
  }

  async resume(idOrName: string): Promise<SessionRecord> {
    const session = this.resolve(idOrName);
    const backend = this.backends[session.backend];
    if (!backend.resume) throw new Error(`backend '${session.backend}' cannot resume`);
    const next = await backend.resume(session);
    this.byId.set(session.id, next);
    resumeSessionAnalytics(next);
    this.write(session.id);
    return next;
  }

  async stop(idOrName: string): Promise<SessionRecord> {
    const session = this.resolve(idOrName);
    const backend = this.backends[session.backend];
    const next = backend.stop
      ? await backend.stop(session)
      : { ...session, status: "stopped" as const };
    this.byId.set(session.id, next);
    completeSessionAnalytics(next);
    this.write(session.id);
    return next;
  }

  async delete(idOrName: string): Promise<SessionRecord> {
    const session = this.resolve(idOrName);
    const stopped = await this.stop(session.id);
    this.byId.delete(session.id);
    if (session.name) this.byName.delete(session.name);
    this.pending.delete(session.id);
    this.turnState.delete(session.id);
    if (this.persist) deleteSessionRow(session.id, this.dataDir);
    return stopped;
  }

  private resolve(idOrName: string): SessionRecord {
    const byId = this.byId.get(idOrName);
    if (byId) return byId;
    const byName = this.getByName(idOrName);
    if (byName) return byName;
    throw new Error(`session not found: ${idOrName}`);
  }
}

let activeSessionStore: SessionStore | undefined;

export function setActiveSessionStore(store: SessionStore | undefined): void {
  activeSessionStore = store;
}

export function getActiveSessionStore(): SessionStore | undefined {
  return activeSessionStore;
}
