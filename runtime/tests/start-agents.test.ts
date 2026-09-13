import { describe, expect, test } from "bun:test";
import { latestPulledAgentOptions } from "../src/web/start-agents.ts";

describe("latestPulledAgentOptions", () => {
  test("keeps one row per agent name, preferring the latest tag", () => {
    const options = latestPulledAgentOptions([
      {
        name: "slack-agent",
        tag: "abc123",
        image: "https://repo.slopkit.dev/agents/slack-agent@abc123",
        pulledAt: "2026-09-01T00:00:00.000Z",
        avatarUrl: "https://repo.slopkit.dev/agents/slack-agent@abc123/avatar.svg",
      },
      {
        name: "slack-agent",
        tag: "latest",
        image: "https://repo.slopkit.dev/agents/slack-agent@latest",
        pulledAt: "2026-09-13T00:00:00.000Z",
        avatarUrl: "https://repo.slopkit.dev/agents/slack-agent@latest/avatar.svg",
      },
      {
        name: "deepwriter",
        tag: "8381ec82",
        image: "https://repo.slopkit.dev/agents/deepwriter@8381ec82",
        pulledAt: "2026-09-12T00:00:00.000Z",
      },
    ]);
    expect(options.map((o) => o.image)).toEqual([
      "https://repo.slopkit.dev/agents/deepwriter@8381ec82",
      "https://repo.slopkit.dev/agents/slack-agent@latest",
    ]);
    expect(options.find((o) => o.name === "slack-agent")?.tag).toBe("latest");
    expect(options.find((o) => o.name === "slack-agent")?.avatarSrc).toContain(
      "slack-agent@latest",
    );
  });
});
