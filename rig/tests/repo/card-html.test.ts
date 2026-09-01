import { describe, expect, test } from "bun:test";
import { renderArtifactCard, renderRepoHome } from "../../src/lib/card-html.ts";
import type { ArtifactCard, RepoCatalog } from "../../src/lib/card.ts";

describe("card HTML links", () => {
  test("repo home links to @ card URLs, not slash directories", () => {
    const catalog: RepoCatalog = {
      repo: "https://repo.slopkit.dev",
      updatedAt: "2026-09-01T00:00:00.000Z",
      agents: [
        {
          kind: "agent",
          name: "deepwriter",
          latest: "latest",
          description: "d",
          image: "https://repo.slopkit.dev/agents/deepwriter@latest",
          avatarUrl: "https://repo.slopkit.dev/agents/deepwriter@latest/avatar.svg",
          sizeBytes: 1,
          pulls: 0,
          versions: [],
        },
      ],
      layers: [
        {
          kind: "layer",
          name: "base",
          latest: "latest",
          description: "b",
          image: "https://repo.slopkit.dev/layers/base@latest",
          avatarUrl: "https://repo.slopkit.dev/layers/base@latest/avatar.svg",
          sizeBytes: 1,
          pulls: 0,
          versions: [],
        },
      ],
    };
    const html = renderRepoHome(catalog);
    expect(html).toContain('href="agents/deepwriter@latest"');
    expect(html).toContain('href="layers/base@latest"');
    expect(html).toContain("rig pull https://repo.slopkit.dev/agents/&lt;name&gt;@latest");
    expect(html).toContain("https://ui.slopkit.dev/slopkit-ui.css");
    expect(html).toContain('https://ui.slopkit.dev/');
    expect(html).toContain("Bricolage Grotesque");
    expect(html).toContain("#84cc16");
    expect(html).toContain("SlopKit");
    expect(html).toContain("<vk-stat");
    expect(html).toContain("<vk-badge");
    expect(html).not.toContain("/latest/");
  });

  test("artifact card version links use @ tags", () => {
    const card: ArtifactCard = {
      kind: "agent",
      name: "deepwriter",
      tag: "latest",
      description: "d",
      repo: "https://repo.slopkit.dev",
      image: "https://repo.slopkit.dev/agents/deepwriter@latest",
      avatarUrl: "https://repo.slopkit.dev/agents/deepwriter@latest/avatar.svg",
      stack: [],
      depends: [],
      layers: [
        {
          name: "base",
          tag: "latest",
          image: "https://repo.slopkit.dev/layers/base@latest",
          cardUrl: "https://repo.slopkit.dev/layers/base@latest",
          narHash: "sha256-x",
        },
      ],
      secrets: [],
      skills: [],
      mcp: [],
      sandbox: { networkAllow: 0, writeAllow: 0 },
      sizeBytes: 1,
      sizeMiB: 0,
      pulls: 0,
      versions: [
        {
          tag: "latest",
          publishedAt: "2026-09-01T00:00:00.000Z",
          sizeBytes: 1,
          pulls: 0,
        },
      ],
      publishedAt: "2026-09-01T00:00:00.000Z",
      pullCommand: "rig pull https://repo.slopkit.dev/agents/deepwriter@latest",
    };
    const html = renderArtifactCard(card);
    expect(html).toContain('href="https://repo.slopkit.dev/agents/deepwriter@latest"');
    expect(html).toContain("https://repo.slopkit.dev/layers/base@latest");
    expect(html).not.toContain("../latest/");
  });
});
