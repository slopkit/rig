import { describe, expect, test } from "bun:test";
import { renderArtifactCard, renderRepoHome } from "../../src/lib/card-html.ts";
import type { ArtifactCard, RepoCatalog } from "../../src/lib/card.ts";

const catalog: RepoCatalog = {
  repo: "https://repo.slopkit.dev",
  updatedAt: "2026-09-01T00:00:00.000Z",
  agents: [
    {
      kind: "agent",
      name: "deepwriter",
      latest: "latest",
      description: "OpenCode + DeepSeek + pstack unslop + git/SSH secrets.",
      image: "https://repo.slopkit.dev/agents/deepwriter@latest",
      avatarUrl: "https://repo.slopkit.dev/agents/deepwriter@latest/avatar.svg",
      sizeBytes: 12 * 1024 * 1024,
      pulls: 420,
      versions: [
        {
          tag: "latest",
          publishedAt: "2026-09-01T00:00:00.000Z",
          sizeBytes: 12 * 1024 * 1024,
          pulls: 420,
        },
      ],
      compose: ["shell", "unslop", "deepseek"],
      skills: ["unslop"],
      packages: ["opencode-1.18.25"],
    },
  ],
  layers: [
    {
      kind: "layer",
      name: "base",
      latest: "latest",
      description: "Shared agent runtime: jq, curl, and agentfile conventions.",
      image: "https://repo.slopkit.dev/layers/base@latest",
      avatarUrl: "https://repo.slopkit.dev/layers/base@latest/avatar.svg",
      sizeBytes: 256 * 1024,
      pulls: 12,
      versions: [
        {
          tag: "latest",
          publishedAt: "2026-09-01T00:00:00.000Z",
          sizeBytes: 256 * 1024,
          pulls: 12,
        },
      ],
      packages: ["curl-8.21.0-bin", "jq-1.8.2-bin"],
      skills: ["agentfile-base"],
    },
  ],
};

function agentCard(): ArtifactCard {
  return {
    kind: "agent",
    name: "deepwriter",
    tag: "latest",
    description: "OpenCode + DeepSeek + pstack unslop + git/SSH secrets.",
    repo: "https://repo.slopkit.dev",
    image: "https://repo.slopkit.dev/agents/deepwriter@latest",
    avatarUrl: "https://repo.slopkit.dev/agents/deepwriter@latest/avatar.svg",
    compose: ["unslop", "deepseek"],
    depends: [],
    layers: [
      {
        name: "unslop",
        tag: "latest",
        image: "https://repo.slopkit.dev/layers/unslop@latest",
        cardUrl: "https://repo.slopkit.dev/layers/unslop@latest",
        narHash: "sha256-unslopxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx=",
        description: "pstack unslop — cut AI tells from writing.",
        packages: [],
        skills: [
          {
            name: "unslop",
            repo: "backnotprop/pstack",
            rev: "18e0e908a13553b0e58d065ab26dbc9a972ec8ba",
            url: "https://github.com/backnotprop/pstack/tree/18e0e908a13553b0e58d065ab26dbc9a972ec8ba",
          },
        ],
        secrets: [],
        hooks: [],
      },
      {
        name: "deepseek",
        tag: "0.2.0",
        image: "https://repo.slopkit.dev/layers/deepseek@0.2.0",
        cardUrl: "https://repo.slopkit.dev/layers/deepseek@0.2.0",
        narHash: "sha256-deepseekxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx=",
        description: "DeepSeek API; DEEPSEEK_API_KEY from secretspec.",
        packages: ["opencode-0.4.1"],
        secrets: [
          {
            name: "DEEPSEEK_API_KEY",
            required: true,
            description: "DeepSeek API token",
          },
          {
            name: "GIT_SSH_PRIVATE_KEY",
            required: false,
            description: "PEM key for git over SSH",
          },
        ],
        hooks: [{ id: "session.start", command: "echo ready" }],
        models: {
          default: "deepseek/deepseek-chat",
          providers: [{ name: "DeepSeek", kind: "openai-compatible", models: ["DeepSeek Chat"] }],
        },
        mcp: [],
        files: ["AGENTS.md"],
        sandbox: { networkAllow: ["api.deepseek.com"], writeAllow: ["/workspace"] },
      },
    ],
    secrets: [
      { name: "DEEPSEEK_API_KEY", required: true, description: "DeepSeek API token" },
      { name: "GIT_SSH_PRIVATE_KEY", required: false, description: "PEM key for git over SSH" },
    ],
    skills: ["unslop"],
    mcp: [],
    sandbox: { networkAllow: 1, writeAllow: 1 },
    packages: ["opencode-0.4.1"],
    hooks: [{ id: "session.start", command: "echo ready" }],
    harnesses: ["opencode", "claude"],
    defaultModel: "deepseek/deepseek-chat",
    runCommands: [
      { label: "Pull", command: "rig pull https://repo.slopkit.dev/agents/deepwriter@latest" },
      { label: "Create a session", command: 'rig session create --agent deepwriter --workdir-host "$PWD"' },
      { label: "Open a shell", command: "rig shell deepwriter" },
    ],
    narHash: "sha256-agentxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx=",
    sizeBytes: 12 * 1024 * 1024,
    sizeMiB: 12,
    pulls: 420,
    versions: [
      {
        tag: "latest",
        publishedAt: "2026-09-01T00:00:00.000Z",
        sizeBytes: 12 * 1024 * 1024,
        pulls: 420,
      },
      {
        tag: "0.1.0",
        publishedAt: "2026-08-20T12:00:00.000Z",
        sizeBytes: 11 * 1024 * 1024,
        pulls: 90,
      },
    ],
    publishedAt: "2026-09-01T00:00:00.000Z",
    pullCommand: "rig pull https://repo.slopkit.dev/agents/deepwriter@latest",
  };
}

describe("card HTML links", () => {
  test("repo home lists agents and layers with the same row layout", () => {
    const html = renderRepoHome(catalog);
    expect(html).toContain('href="agents/deepwriter@latest"');
    expect(html).toContain('href="layers/base@latest"');
    expect(html).toContain("rig pull https://repo.slopkit.dev/agents/&lt;name&gt;@latest");
    expect(html).toContain("rig pull https://repo.slopkit.dev/layers/&lt;name&gt;@latest");
    expect(html).toContain("https://ui.slopkit.dev/slopkit-ui.css");
    expect(html).toContain("https://ui.slopkit.dev/");
    expect(html).toContain("Bricolage Grotesque");
    expect(html).toContain("#84cc16");
    expect(html).toContain("SlopKit");
    expect(html).toContain("<vk-stat");
    expect(html).toContain("<vk-badge");
    expect(html).toContain('id="agents"');
    expect(html).toContain('id="layers"');
    expect(html).toContain('title="Layers"');
    expect(html).toContain("catalog-row");
    expect(html).toContain("OpenCode + DeepSeek + pstack unslop + git/SSH secrets.");
    expect(html).toContain("Shared agent runtime: jq, curl, and agentfile conventions.");
    expect(html).toContain("opencode-1.18.25");
    expect(html).toContain("curl-8.21.0-bin");
    expect(html).toContain("Published 2026-09-01");
    expect(html).not.toContain("Agents in this cache");
    expect(html).not.toContain("Anonymous pull");
    expect(html).not.toContain("/latest/");
  });

  test("agent card has breadcrumbs, pull/run hero, versions, and layer details", () => {
    const html = renderArtifactCard(agentCard());
    expect(html).toContain('href="../../index.html"');
    expect(html).toContain('href="../../index.html#agents"');
    expect(html).toContain("deepwriter@latest");
    expect(html).toContain("OpenCode + DeepSeek + pstack unslop + git/SSH secrets.");
    expect(html).toContain("rig pull https://repo.slopkit.dev/agents/deepwriter@latest");
    expect(html).toContain("rig session create --agent deepwriter --workdir-host &quot;$PWD&quot;");
    expect(html).toContain("rig shell deepwriter");
    expect(html).toContain("Pull and run");
    expect(html).toContain("Published versions");
    expect(html).toContain("2026-09-01");
    expect(html).toContain("2026-08-20");
    expect(html).toContain('href="https://repo.slopkit.dev/agents/deepwriter@0.1.0"');
    expect(html).toContain("https://repo.slopkit.dev/layers/unslop@latest");
    expect(html).toContain("https://repo.slopkit.dev/layers/deepseek@0.2.0");
    expect(html).toContain("unslop@18e0e90");
    expect(html).toContain("https://github.com/backnotprop/pstack/tree/18e0e908a13553b0e58d065ab26dbc9a972ec8ba");
    expect(html).toContain("opencode-0.4.1");
    expect(html).toContain("DEEPSEEK_API_KEY");
    expect(html).toContain("<th>Name</th>");
    expect(html).toContain("<th>Required</th>");
    expect(html).toContain("<th>Description</th>");
    expect(html).toContain("<td><code>DEEPSEEK_API_KEY</code></td>");
    expect(html).toContain(">required</vk-badge>");
    expect(html).toContain(">optional</vk-badge>");
    expect(html).toContain("<td><code>GIT_SSH_PRIVATE_KEY</code></td>");
    expect(html).toContain("DeepSeek API token");
    expect(html).not.toContain("DEEPSEEK_API_KEYrequired");
    expect(html).toContain("session.start");
    expect(html).toContain("deepseek/deepseek-chat");
    expect(html).toContain("opencode");
    expect(html).not.toContain("../latest/");
    expect(html).not.toContain("/latest/");
  });

  test("layer card pull/inspect is central and breadcrumbs return to the repo", () => {
    const html = renderArtifactCard({
      ...agentCard(),
      kind: "layer",
      name: "github",
      description: "GitHub forge integration.",
      image: "https://repo.slopkit.dev/layers/github@latest",
      avatarUrl: "https://repo.slopkit.dev/layers/github@latest/avatar.svg",
      compose: [],
      depends: ["git"],
      layers: [
        {
          name: "git",
          tag: "latest",
          image: "https://repo.slopkit.dev/layers/git@latest",
          cardUrl: "https://repo.slopkit.dev/layers/git@latest",
          narHash: "sha256-git",
          description: "Git CLI.",
        },
      ],
      packages: ["gh-2.67.0"],
      runCommands: [
        { label: "Pull", command: "rig pull https://repo.slopkit.dev/layers/github@latest" },
        { label: "Inspect", command: "rig inspect github" },
      ],
      pullCommand: "rig pull https://repo.slopkit.dev/layers/github@latest",
      versions: [
        {
          tag: "latest",
          publishedAt: "2026-09-01T00:00:00.000Z",
          sizeBytes: 1,
          pulls: 0,
        },
      ],
    });
    expect(html).toContain('href="../../index.html#layers"');
    expect(html).toContain("rig pull https://repo.slopkit.dev/layers/github@latest");
    expect(html).toContain("rig inspect github");
    expect(html).not.toContain("session create");
    expect(html).toContain("gh-2.67.0");
    expect(html).toContain("https://repo.slopkit.dev/layers/git@latest");
  });
});
