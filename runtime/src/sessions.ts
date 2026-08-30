import type { Backend, SessionRecord, SessionSpec } from "./backends/types.ts";
import { createNixBackend } from "./backends/nix.ts";
import { createFirecrackerBackend } from "./backends/firecracker.ts";

function newId(): string {
  return crypto.randomUUID();
}

export class SessionStore {
  private byId = new Map<string, SessionRecord>();
  private byName = new Map<string, string>();
  private backends: Record<string, Backend> = {
    nix: createNixBackend(),
    firecracker: createFirecrackerBackend(),
  };

  async create(input: {
    name?: string;
    agent: string;
    backend?: "nix" | "firecracker";
    work?: SessionSpec["work"];
  }): Promise<SessionRecord> {
    const backendId = input.backend ?? "nix";
    const backend = this.backends[backendId];
    if (!backend) throw new Error(`unknown backend '${backendId}'`);

    if (input.name && this.byName.has(input.name)) {
      throw new Error(`session name already exists: ${input.name}`);
    }

    const id = newId();
    const spec: SessionSpec = {
      id,
      name: input.name,
      agent: input.agent,
      backend: backendId,
      work: input.work,
    };
    const record = await backend.create(spec);
    this.byId.set(id, record);
    if (record.name) this.byName.set(record.name, id);
    return record;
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

  private resolve(idOrName: string): SessionRecord {
    const byId = this.byId.get(idOrName);
    if (byId) return byId;
    const byName = this.getByName(idOrName);
    if (byName) return byName;
    throw new Error(`session not found: ${idOrName}`);
  }
}
