import { describe, expect, test } from "bun:test";
import { SessionStore } from "../src/sessions.ts";
import { createTestNixBackend } from "./test-backends.ts";

describe("SessionStore", () => {
  test("lists a creating session before the backend finishes", async () => {
    let finish!: (record: {
      id: string;
      name?: string;
      agent: string;
      backend: "nix" | "firecracker";
      status: "running";
      createdAt: string;
    }) => void;
    const hung = {
      id: "nix" as const,
      create(spec: {
        id: string;
        name?: string;
        agent: string;
        backend: "nix" | "firecracker";
      }) {
        return new Promise<{
          id: string;
          name?: string;
          agent: string;
          backend: "nix" | "firecracker";
          status: "running";
          createdAt: string;
        }>((resolve) => {
          finish = (record) => resolve(record);
          void spec;
        });
      },
    };
    const store = new SessionStore({ nix: hung });
    const created = store.beginCreate({ name: "deepwriter", agent: "deepwriter", backend: "nix" });
    expect(created.status).toBe("creating");
    expect(store.list()).toHaveLength(1);
    store.setProgress(created.id, "downloading session root 120.0 MiB");
    expect(store.get(created.id)?.progress).toBe("downloading session root 120.0 MiB");
    const running = store.runCreate(created.id);
    finish({
      id: created.id,
      name: "deepwriter",
      agent: "deepwriter",
      backend: "nix",
      status: "running",
      createdAt: new Date().toISOString(),
    });
    const settled = await running;
    expect(settled.status).toBe("running");
  });

  test("create with name and work; lookup by name", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    const s = await store.create({
      name: "review-mr-42",
      agent: "devops",
      backend: "nix",
      work: { prompt: "review this MR" },
    });
    expect(s.status).toBe("running");
    expect(s.work?.prompt).toBe("review this MR");
    expect(store.getByName("review-mr-42")?.id).toBe(s.id);
  });

  test("duplicate names fail", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "x", agent: "devops", backend: "nix" });
    await expect(
      store.create({ name: "x", agent: "devops", backend: "nix" }),
    ).rejects.toThrow(/already exists/);
  });

  test("concurrent creates with same name do not duplicate", async () => {
    const slow = {
      id: "nix" as const,
      async create(spec: {
        id: string;
        name?: string;
        agent: string;
        backend: "nix" | "firecracker";
      }) {
        await Bun.sleep(30);
        return {
          ...spec,
          status: "running" as const,
          createdAt: new Date().toISOString(),
        };
      },
    };
    const store = new SessionStore({ nix: slow });
    const results = await Promise.allSettled([
      store.create({ name: "dup", agent: "devops", backend: "nix" }),
      store.create({ name: "dup", agent: "devops", backend: "nix" }),
    ]);
    const ok = results.filter((r) => r.status === "fulfilled");
    const bad = results.filter((r) => r.status === "rejected");
    expect(ok.length).toBe(1);
    expect(bad.length).toBe(1);
    expect(store.list().filter((s) => s.name === "dup").length).toBe(1);
  });

  test("omitted name is the image, then NATO series", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    const a = await store.create({ image: "deepwriter", agent: "deepwriter", backend: "nix" });
    const b = await store.create({ image: "deepwriter", agent: "deepwriter", backend: "nix" });
    const c = await store.create({ image: "deepwriter", agent: "deepwriter", backend: "nix" });
    expect(a.name).toBe("deepwriter");
    expect(b.name).toBe("deepwriter-alpha");
    expect(c.name).toBe("deepwriter-bravo");
    expect(store.getByName("deepwriter-alpha")?.id).toBe(b.id);
  });

  test("falls back to agent when image is omitted", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    const s = await store.create({ agent: "devops", backend: "nix" });
    expect(s.name).toBe("devops");
  });

  test("delete removes session", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    const s = await store.create({ name: "gone", agent: "devops", backend: "nix" });
    await store.delete(s.id);
    expect(store.get(s.id)).toBeUndefined();
    expect(store.getByName("gone")).toBeUndefined();
  });
});