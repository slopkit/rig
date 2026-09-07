import { describe, expect, test } from "bun:test";
import { SessionStore } from "../src/sessions.ts";
import { createSessionLogStore, setSessionLogStore } from "../src/session-logs.ts";
import { createTestNixBackend } from "./test-backends.ts";

describe("create progress → process logs", () => {
  test("setProgress mirrors into the process log stream", () => {
    const logs = createSessionLogStore();
    setSessionLogStore(logs);
    const store = new SessionStore({ nix: createTestNixBackend() });
    const creating = store.beginCreate({
      name: "warming",
      agent: "deepwriter",
      backend: "nix",
    });
    store.setProgress(creating.id, "pull agency-scaffolder  2 pushed · 4 building · 6 total");
    const process = logs.backlog(creating.id, "process");
    expect(process.length).toBeGreaterThanOrEqual(1);
    expect(process.some((f) => f.text.includes("pull agency-scaffolder"))).toBe(
      true,
    );
  });
});
