import { describe, expect, test } from "bun:test";
import { formatSessionStarted } from "../../src/lib/session-summary.ts";

describe("formatSessionStarted", () => {
  test("prints a session link and agent details without raw JSON", () => {
    const text = formatSessionStarted(
      {
        id: "sess-1",
        name: "deepwriter",
        agent: "https://repo.slopkit.dev/agents/deepwriter@latest",
        backend: "nix",
        status: "running",
      },
      "https://127.0.0.1:7443",
    );
    expect(text).toContain("https://127.0.0.1:7443/sessions/deepwriter");
    expect(text).toContain("deepwriter");
    expect(text).toContain("https://repo.slopkit.dev/agents/deepwriter@latest");
    expect(text).toContain("nix");
    expect(text).toContain("running");
    expect(text).toContain("sess-1");
    expect(text).not.toContain("{");
    expect(text).not.toContain('"id"');
    expect(text).not.toContain("JSON");
  });

  test("puts a one-time login token on the session link", () => {
    const text = formatSessionStarted(
      {
        id: "sess-1",
        name: "deepwriter",
        agent: "deepwriter",
        backend: "nix",
        status: "running",
      },
      "https://127.0.0.1:7443",
      { login: "ticket-one" },
    );
    expect(text).toContain(
      "https://127.0.0.1:7443/sessions/deepwriter?login=ticket-one",
    );
    expect(text).not.toContain("secret-token");
    expect(text).not.toContain("{");
  });
});
