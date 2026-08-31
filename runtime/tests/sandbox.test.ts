import { describe, expect, test, beforeAll, afterAll } from "bun:test";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { applySandboxPolicy } from "../src/sandbox.ts";
import { createNixBackend } from "../src/backends/nix.ts";

const ROOT = join(tmpdir(), `kit-sandbox-apply-${process.pid}`);

describe("applySandboxPolicy", () => {
  beforeAll(() => {
    rmSync(ROOT, { recursive: true, force: true });
    mkdirSync(join(ROOT, ".agent"), { recursive: true });
    mkdirSync(join(ROOT, "outputs", "materialize"), { recursive: true });
    mkdirSync(join(ROOT, "outputs", "root"), { recursive: true });
    writeFileSync(
      join(ROOT, ".agent", "sandbox.enforce.json"),
      JSON.stringify({
        mode: "default-deny",
        backend: "nix",
        policy: {
          networkAllow: [{ domain: "gitlab.com" }],
          fsWriteAllow: ["/workspace"],
        },
      }),
    );
  });
  afterAll(() => {
    rmSync(ROOT, { recursive: true, force: true });
  });

  test("loads enforce policy with documented gaps", () => {
    const applied = applySandboxPolicy(ROOT, "nix");
    expect(applied.mode).toBe("default-deny");
    expect(applied.policyPath).toContain("sandbox.enforce.json");
    expect(applied.gaps.length).toBeGreaterThan(0);
    const policy = applied.policy as {
      networkAllow: { domain: string }[];
    };
    expect(policy.networkAllow[0].domain).toBe("gitlab.com");
  });

  test("nix create attaches sandbox summary", async () => {
    const backend = createNixBackend({
      workspaceRoot: ROOT,
      resolveOutputs: async () => ({
        materialize: join(ROOT, "outputs", "materialize"),
        root: join(ROOT, "outputs", "root"),
      }),
    });
    const session = await backend.create({
      id: "s1",
      agent: "devops",
      backend: "nix",
    });
    expect(session.sandbox?.mode).toBe("default-deny");
    expect(session.sandbox?.policyPath).toContain("sandbox.enforce.json");
  });
});
