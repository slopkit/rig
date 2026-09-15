import { describe, expect, test } from "bun:test";
import {
  buildAgentCard,
  detailFromLayer,
  layerRef,
  layerSecrets,
  packageLabel,
  parseSecretspecSecrets,
  runCommandsFor,
  skillSourceUrl,
} from "../../src/lib/card-build.ts";
import type { NixAgent, NixCatalog, NixLayer } from "../../src/lib/nix-eval.ts";

function nixLayer(partial: Partial<NixLayer> & Pick<NixLayer, "name">): NixLayer {
  return {
    description: "",
    image: null,
    depends: [],
    enable: true,
    packages: [],
    scripts: {},
    skills: [],
    models: { default: null, providers: {} },
    mcp: {},
    secrets: {},
    privileged: [],
    sandbox: { networkAllow: [], networkDeny: [], fsWriteAllow: [], fsWriteDeny: [] },
    files: [],
    hooks: [],
    dir: `/workspace/layers/${partial.name}`,
    ...partial,
  };
}

describe("layerSecrets", () => {
  test("parses required secrets from TOML", () => {
    const text = `[profiles.default]
DEEPSEEK_API_KEY = { description = "DeepSeek API key (https://platform.deepseek.com)", required = true }
`;
    expect(parseSecretspecSecrets(text)).toEqual([
      {
        name: "DEEPSEEK_API_KEY",
        required: true,
        description: "DeepSeek API key (https://platform.deepseek.com)",
      },
    ]);
  });

  test("keeps only profiles.default so the same env is not listed twice", () => {
    const text = `[profiles.default]
DEEPSEEK_API_KEY = { description = "DeepSeek API key (https://platform.deepseek.com)", required = true }

[profiles.development]
DEEPSEEK_API_KEY = { description = "DeepSeek API key for local agents", required = false, default = "" }
`;
    expect(parseSecretspecSecrets(text)).toEqual([
      {
        name: "DEEPSEEK_API_KEY",
        required: true,
        description: "DeepSeek API key (https://platform.deepseek.com)",
      },
    ]);
  });

  test("reads secrets from the Nix layer catalog", () => {
    const secrets = layerSecrets("unused", nixLayer({
      name: "deepseek",
      secrets: {
        DEEPSEEK_API_KEY: {
          description: "DeepSeek API token",
          required: true,
          default: null,
          secret: true,
        },
      },
    }));
    expect(secrets).toEqual([
      { name: "DEEPSEEK_API_KEY", required: true, description: "DeepSeek API token" },
    ]);
  });
});

describe("packageLabel", () => {
  test("strips the nix store hash prefix", () => {
    expect(packageLabel("/nix/store/abcdefghijklmnopqrstuvwxyz012345-gh-2.67.0")).toBe("gh-2.67.0");
  });

  test("keeps a bare name", () => {
    expect(packageLabel("opencode-0.4.1")).toBe("opencode-0.4.1");
  });
});

describe("skillSourceUrl", () => {
  test("links owner/repo pins to GitHub at that rev", () => {
    expect(skillSourceUrl("backnotprop/pstack", "18e0e908")).toBe(
      "https://github.com/backnotprop/pstack/tree/18e0e908",
    );
  });
});

describe("layerRef", () => {
  test("includes the layer closure size when given", () => {
    const ref = layerRef(
      "https://repo.slopkit.dev",
      "git",
      "latest",
      "/nix/store/git-root",
      48 * 1024 * 1024,
    );
    expect(ref.sizeBytes).toBe(48 * 1024 * 1024);
    expect(ref.storePath).toBe("/nix/store/git-root");
  });
});

describe("detailFromLayer", () => {
  test("copies skills, hooks, packages, and sandbox with versions", () => {
    const layer = nixLayer({
      name: "deepseek",
      description: "DeepSeek API",
      packages: ["/nix/store/abcdefghijklmnopqrstuvwxyz012345-opencode-0.4.1"],
      skills: [
        {
          name: "unslop",
          path: null,
          repo: "backnotprop/pstack",
          skill: "unslop",
          rev: "18e0e908a13553b0e58d065ab26dbc9a972ec8ba",
          hash: "sha256-NRg2kDFSV1O6v9YgHkYx2Yv8dZDs7pdQXPuyqXaGSNo=",
        },
      ],
      hooks: [{ id: "session.start", command: "echo ready" }],
      models: {
        default: "deepseek/deepseek-chat",
        providers: {
          deepseek: {
            name: "DeepSeek",
            kind: "openai-compatible",
            baseURL: "https://api.deepseek.com/v1",
            apiKeyEnv: "DEEPSEEK_API_KEY",
            models: { "deepseek-chat": { name: "DeepSeek Chat" } },
          },
        },
      },
      sandbox: {
        networkAllow: [{ domain: "api.deepseek.com" }],
        networkDeny: [],
        fsWriteAllow: ["/workspace"],
        fsWriteDeny: [],
      },
    });
    const detail = detailFromLayer("/tmp", layerRef("https://repo.slopkit.dev", "deepseek", "0.2.0", "sha256-x"), layer);
    expect(detail.packages).toEqual(["opencode-0.4.1"]);
    expect(detail.skills?.[0]?.url).toContain("github.com/backnotprop/pstack");
    expect(detail.hooks).toEqual([{ id: "session.start", command: "echo ready" }]);
    expect(detail.models?.default).toBe("deepseek/deepseek-chat");
    expect(detail.sandbox?.networkAllow).toEqual(["api.deepseek.com"]);
  });
});

describe("buildAgentCard", () => {
  test("enriches layers and emits pull/run commands", () => {
    const layer = nixLayer({
      name: "gitlab",
      description: "GitLab forge",
      packages: ["/nix/store/abcdefghijklmnopqrstuvwxyz012345-glab-1.53.0"],
      skills: [
        {
          name: "gitlab",
          path: "/layers/gitlab/SKILL.md",
          repo: null,
          skill: null,
          rev: null,
          hash: null,
        },
      ],
      hooks: [{ id: "tool.before", command: "echo kit-hook:gitlab-tool-before" }],
      mcp: {
        gitlab: {
          command: "npx",
          args: ["-y", "@modelcontextprotocol/server-gitlab"],
          description: "GitLab MCP",
          secretsScope: "gitlab",
          env: {},
        },
      },
    });
    const agent: NixAgent = {
      name: "devops",
      description: "Cross-forge devops agent.",
      avatar: "https://agency.slopkit.dev/avatars/richard.png",
      composeDeclared: ["gitlab"],
      compose: ["gitlab"],
      harnesses: ["opencode", "claude"],
      layers: { gitlab: layer },
    };
    const catalog: NixCatalog = { layers: { gitlab: layer }, agents: {} };
    const card = buildAgentCard({
      root: "/tmp",
      repo: "https://repo.slopkit.dev",
      agent,
      catalog,
      tag: "1.2.0",
      storePath: "/nix/store/aaa-kit-agent-devops-root",
      cacheUrl: "https://repo.slopkit.dev/cache",
      sizeBytes: 8 * 1024 * 1024,
      layerRefs: [layerRef("https://repo.slopkit.dev", "gitlab", "1.2.0", "sha256-layer")],
      versions: [
        { tag: "1.2.0", publishedAt: "2026-09-01T00:00:00.000Z", sizeBytes: 8 * 1024 * 1024, pulls: 1 },
      ],
    });
    expect(card.description).toBe("Cross-forge devops agent.");
    expect(card.avatarUrl).toBe("https://agency.slopkit.dev/avatars/richard.png");
    expect(card.layers[0]?.packages).toEqual(["glab-1.53.0"]);
    expect(card.layers[0]?.hooks?.[0]?.id).toBe("tool.before");
    expect(card.compose).toEqual(["gitlab"]);
    expect(card.mcp).toEqual(["gitlab"]);
    expect(card.harnesses).toEqual(["opencode", "claude"]);
    expect(card.runCommands?.map((c) => c.command)).toEqual(
      runCommandsFor("agent", "devops", card.image).map((c) => c.command),
    );
    expect(card.pullCommand).toBe("rig pull https://repo.slopkit.dev/agents/devops@1.2.0");
  });

  test("records unique home FileSize next to the materialize store path", () => {
    const layer = nixLayer({ name: "gitlab" });
    const agent: NixAgent = {
      name: "devops",
      description: "d",
      avatar: "",
      composeDeclared: ["gitlab"],
      compose: ["gitlab"],
      harnesses: [],
      layers: { gitlab: layer },
    };
    const card = buildAgentCard({
      root: "/tmp",
      repo: "https://repo.slopkit.dev",
      agent,
      catalog: { layers: { gitlab: layer }, agents: {} },
      tag: "latest",
      storePath: "/nix/store/aaa-kit-agent-devops-root",
      materializeStorePath: "/nix/store/bbb-kit-agent-devops",
      cacheUrl: "https://repo.slopkit.dev/cache",
      sizeBytes: 575,
      homeSizeBytes: 25,
      layerRefs: [layerRef("https://repo.slopkit.dev", "gitlab", "latest", "/nix/store/git-root", 500)],
      versions: [],
    });
    expect(card.sizeBytes).toBe(575);
    expect(card.homeSizeBytes).toBe(25);
    expect(card.materializeStorePath).toBe("/nix/store/bbb-kit-agent-devops");
  });
});
