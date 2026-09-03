import { describe, expect, test } from "bun:test";
import { mkdirSync, writeFileSync, rmSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { isImageRepoRef } from "../../src/lib/image-ref.ts";
import { findPushSource, resolvePushImage } from "../../src/lib/push-source.ts";

const ROOT = join(import.meta.dir, "../../..");

describe("isImageRepoRef", () => {
  test("recognizes host/name image destinations", () => {
    expect(isImageRepoRef("repo.slopkit.dev/deepwriter")).toBe(true);
    expect(isImageRepoRef("repo.slopkit.dev/deepthinker:latest")).toBe(true);
    expect(isImageRepoRef("repo.slopkit.dev/agents/deepwriter")).toBe(true);
    expect(isImageRepoRef("https://repo.slopkit.dev/agents/deepwriter@latest")).toBe(true);
    expect(isImageRepoRef("s3://bucket/agents/deepwriter@latest")).toBe(true);
  });

  test("leaves named kit.toml registries alone", () => {
    expect(isImageRepoRef("local/gitlab@latest")).toBe(false);
    expect(isImageRepoRef("rig/gitlab")).toBe(false);
    expect(isImageRepoRef("gitlab@v1")).toBe(false);
  });
});

describe("findPushSource", () => {
  test("uses an explicit agent directory", () => {
    const src = findPushSource({
      cwd: ROOT,
      path: join("agents", "deepwriter"),
      imageName: "deepwriter",
      kitRoot: ROOT,
    });
    expect(src.kind).toBe("agent");
    expect(src.name).toBe("deepwriter");
    expect(src.dir).toBe(join(ROOT, "agents", "deepwriter"));
  });

  test("cwd at the kit root looks up agents/<image>", () => {
    const src = findPushSource({
      cwd: ROOT,
      imageName: "deepwriter",
      kitRoot: ROOT,
    });
    expect(src.kind).toBe("agent");
    expect(src.dir).toBe(join(ROOT, "agents", "deepwriter"));
  });

  test("cwd at the kit root looks up layers/<image> when there is no agent", () => {
    const src = findPushSource({
      cwd: ROOT,
      imageName: "base",
      kitRoot: ROOT,
    });
    expect(src.kind).toBe("layer");
    expect(src.dir).toBe(join(ROOT, "layers", "base"));
  });

  test("cwd inside an agent dir finds that agent config", () => {
    const src = findPushSource({
      cwd: join(ROOT, "agents", "deepwriter"),
      imageName: "deepwriter",
      kitRoot: ROOT,
    });
    expect(src.kind).toBe("agent");
    expect(src.dir).toBe(join(ROOT, "agents", "deepwriter"));
  });

  test("unknown name at the kit root throws", () => {
    expect(() =>
      findPushSource({ cwd: ROOT, imageName: "no-such-agent", kitRoot: ROOT }),
    ).toThrow(/no-such-agent|agent config/i);
  });

  test("empty directory has no agent config", () => {
    const dir = join(tmpdir(), `kit-push-empty-${process.pid}`);
    mkdirSync(dir, { recursive: true });
    try {
      expect(() =>
        findPushSource({ cwd: dir, imageName: "deepthinker", kitRoot: ROOT }),
      ).toThrow(/agent config/i);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("reads kitAgent from a standalone flake dir", () => {
    const dir = join(tmpdir(), `kit-push-agent-${process.pid}`);
    mkdirSync(dir, { recursive: true });
    writeFileSync(
      join(dir, "flake.nix"),
      `{
  outputs = { self }: {
    kitAgent = { name = "deepthinker"; description = "x"; stack = []; };
  };
}
`,
    );
    try {
      const src = findPushSource({
        cwd: dir,
        imageName: "deepthinker",
        kitRoot: ROOT,
      });
      expect(src.kind).toBe("agent");
      expect(src.name).toBe("deepthinker");
      expect(src.dir).toBe(dir);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("resolvePushImage", () => {
  test("rig push repo.slopkit.dev/deepwriter:latest from repo root", () => {
    expect(
      resolvePushImage({
        dest: "repo.slopkit.dev/deepwriter:latest",
        cwd: ROOT,
        kitRoot: ROOT,
      }),
    ).toEqual({
      repo: "https://repo.slopkit.dev",
      kind: "agent",
      name: "deepwriter",
      tag: "latest",
    });
  });

  test("rig push repo.slopkit.dev/base:latest ./layers/base", () => {
    expect(
      resolvePushImage({
        dest: "repo.slopkit.dev/base:latest",
        path: "./layers/base",
        cwd: ROOT,
        kitRoot: ROOT,
      }),
    ).toEqual({
      repo: "https://repo.slopkit.dev",
      kind: "layer",
      name: "base",
      tag: "latest",
    });
  });

  test("rejects a name mismatch between found config and dest", () => {
    expect(() =>
      resolvePushImage({
        dest: "repo.slopkit.dev/devops:latest",
        path: "agents/deepwriter",
        cwd: ROOT,
        kitRoot: ROOT,
      }),
    ).toThrow(/deepwriter/);
  });

  test("resolves agency-${role} from an imported role-outputs flake", () => {
    const dir = join(tmpdir(), `kit-push-agency-${process.pid}`);
    mkdirSync(join(dir, "agents", "scaffolder"), { recursive: true });
    mkdirSync(join(dir, "layers"), { recursive: true });
    writeFileSync(
      join(dir, "agents", "role-outputs.nix"),
      `{ role, description, nixpkgs, kit }: {
  kitAgent = {
    name = "agency-\${role}";
    inherit description;
  };
}
`,
    );
    writeFileSync(
      join(dir, "agents", "scaffolder", "flake.nix"),
      `{
  outputs = { nixpkgs, kit, ... }:
    import ../role-outputs.nix {
      inherit nixpkgs kit;
      role = "scaffolder";
      description = "size specs";
    };
}
`,
    );
    try {
      expect(
        resolvePushImage({
          dest: "repo.slopkit.dev/agency-scaffolder:8020f327",
          path: "./agents/scaffolder",
          cwd: dir,
          kitRoot: dir,
        }),
      ).toEqual({
        repo: "https://repo.slopkit.dev",
        kind: "agent",
        name: "agency-scaffolder",
        tag: "8020f327",
      });
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
