import type { Backend, SessionRecord, SessionSpec } from "./backends/types.ts";
import { createNixBackend } from "./backends/nix.ts";
import { createFirecrackerBackend } from "./backends/firecracker.ts";

function newId(): string {
  return crypto.randomUUID();
}

export class SessionStore {
  private byId = new Map<string, SessionRecord>();
  private byName = new Map<string, string>();
  private backends: Record<string, Backend>;

  constructor(backends?: Record<string, Backend>) {
    this.backends = backends ?? {
      nix: createNixBackend(),
      firecracker: createFirecrackerBackend(),
    };
  }

  async create(input: {
    name?: string;
    agent: string;
    backend?: "nix" | "firecracker";
    work?: SessionSpec["work"];
    workdir?: SessionSpec["workdir"];
  }): Promise<SessionRecord> {
    const backendId = input.backend ?? "nix";
    const backend = this.backends[backendId];
    if (!backend) throw new Error(`unknown backend '${backendId}'`);

    const id = newId();
    // Reserve name synchronously before any await to prevent concurrent duplicates.
    if (input.name) {
      if (this.byName.has(input.name)) {
        throw new Error(`session name already exists: ${input.name}`);
      }
      this.byName.set(input.name, id);
    }

    const spec: SessionSpec = {
      id,
      name: input.name,
      agent: input.agent,
      backend: backendId,
      work: input.work,
      workdir: input.workdir,
    };
    try {
      const record = await backend.create(spec);
      this.byId.set(id, record);
      return record;
    } catch (e) {
      if (input.name) this.byName.delete(input.name);
      throw e;
    }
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

  async suspend(idOrName: string): Promise<SessionRecord> {
    const session = this.resolve(idOrName);
    const backend = this.backends[session.backend];
    if (!backend.suspend) throw new Error(`backend '${session.backend}' cannot suspend`);
    const next = await backend.suspend(session);
    this.byId.set(session.id, next);
    return next;
  }

  async resume(idOrName: string): Promise<SessionRecord> {
    const session = this.resolve(idOrName);
    const backend = this.backends[session.backend];
    if (!backend.resume) throw new Error(`backend '${session.backend}' cannot resume`);
    const next = await backend.resume(session);
    this.byId.set(session.id, next);
    return next;
  }

  async stop(idOrName: string): Promise<SessionRecord> {
    const session = this.resolve(idOrName);
    const backend = this.backends[session.backend];
    const next = backend.stop
      ? await backend.stop(session)
      : { ...session, status: "stopped" as const };
    this.byId.set(session.id, next);
    return next;
  }

  async delete(idOrName: string): Promise<SessionRecord> {
    const session = this.resolve(idOrName);
    const stopped = await this.stop(session.id);
    this.byId.delete(session.id);
    if (session.name) this.byName.delete(session.name);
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
