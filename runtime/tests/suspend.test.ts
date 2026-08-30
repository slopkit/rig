import { describe, expect, test } from "bun:test";
import { SessionStore } from "../src/sessions.ts";

describe("SessionStore suspend/resume", () => {
  test("nix suspend goes idle; resume returns running", async () => {
    const store = new SessionStore();
    const s = await store.create({ name: "n1", agent: "devops", backend: "nix" });
    const suspended = await store.suspend(s.id);
    expect(suspended.status).toBe("idle");
    const resumed = await store.resume(s.id);
    expect(resumed.status).toBe("running");
  });

  test("firecracker stub suspend/resume flips suspended ↔ running", async () => {
    const store = new SessionStore();
    const s = await store.create({
      name: "fc1",
      agent: "devops",
      backend: "firecracker",
    });
    expect(s.status).toBe("running");
    const suspended = await store.suspend(s.id);
    expect(suspended.status).toBe("suspended");
    const resumed = await store.resume(s.id);
    expect(resumed.status).toBe("running");
  });
});
