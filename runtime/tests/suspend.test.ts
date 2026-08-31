import { describe, expect, test } from "bun:test";
import { existsSync } from "node:fs";
import { SessionStore } from "../src/sessions.ts";
import { createTestNixBackend } from "./test-backends.ts";

describe("SessionStore suspend/resume", () => {
  test("nix suspend goes idle; resume returns running", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    const s = await store.create({ name: "n1", agent: "devops", backend: "nix" });
    const suspended = await store.suspend(s.id);
    expect(suspended.status).toBe("idle");
    const resumed = await store.resume(s.id);
    expect(resumed.status).toBe("running");
  });

  test("firecracker status is honest about KVM / stub", async () => {
    const store = new SessionStore();
    const s = await store.create({
      name: "fc1",
      agent: "devops",
      backend: "firecracker",
    });
    const kvm = existsSync("/dev/kvm");
    if (kvm) {
      expect(s.status).toBe("running");
      expect(s.error).toMatch(/not fully wired|VMM/i);
    } else {
      expect(s.status).toBe("idle");
      expect(s.error).toMatch(/stub/i);
    }
    const suspended = await store.suspend(s.id);
    expect(suspended.status).toBe("suspended");
    const resumed = await store.resume(s.id);
    expect(resumed.status).toBe(kvm ? "running" : "idle");
  });
});
