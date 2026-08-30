import { describe, expect, test } from "bun:test";
import { SessionStore } from "../src/sessions.ts";

describe("SessionStore", () => {
  test("create with name and work; lookup by name", async () => {
    const store = new SessionStore();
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
    const store = new SessionStore();
    await store.create({ name: "x", agent: "devops", backend: "nix" });
    await expect(
      store.create({ name: "x", agent: "devops", backend: "nix" }),
    ).rejects.toThrow(/already exists/);
  });
});
