import { describe, expect, test, beforeEach, afterEach } from "bun:test";
import { mkdirSync, rmSync, writeFileSync, readFileSync, existsSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { materializeAgent } from "../../src/lib/materialize.ts";

const ROOT = join(tmpdir(), `kit-materialize-${process.pid}`);

describe("materializeAgent", () => {
  beforeEach(() => {
    rmSync(ROOT, { recursive: true, force: true });
    mkdirSync(join(ROOT, "layers", "base"), { recursive: true });
    mkdirSync(join(ROOT, "layers", "gitlab"), { recursive: true });
    writeFileSync(join(ROOT, "layers", "base", "AGENTS.md"), "base rules\n");
    writeFileSync(
      join(ROOT, "layers", "base", "default.nix"),
      `
      agent.layers.base = {
        files."AGENTS.md" = { source = ./AGENTS.md; mergeable = true; };
        sandbox.fs.writeAllow = [ "/workspace" ];
      };
    `,
    );
    writeFileSync(join(ROOT, "layers", "gitlab", "AGENTS.md"), "gitlab rules\n");
    writeFileSync(
      join(ROOT, "layers", "gitlab", "default.nix"),
      `
      agent.layers.gitlab = {
        files."AGENTS.md" = { source = ./AGENTS.md; mergeable = true; };
        sandbox = {
          network.allow = [
            { domain = "gitlab.com"; }
          ];
          fs.writeAllow = [ "/tmp/kit" ];
        };
      };
    `,
    );
  });
  afterEach(() => {
    rmSync(ROOT, { recursive: true, force: true });
  });

  test("writes merged AGENTS.md and sandbox.json under .agent", async () => {
    const out = join(ROOT, ".agent");
    const result = await materializeAgent(ROOT, ["base", "gitlab"], out);
    expect(result.errors).toEqual([]);
    expect(existsSync(join(out, "AGENTS.md"))).toBe(true);
    const agents = readFileSync(join(out, "AGENTS.md"), "utf8");
    expect(agents).toContain("base rules");
    expect(agents).toContain("gitlab rules");
    expect(agents.indexOf("base rules")).toBeLessThan(agents.indexOf("gitlab rules"));

    const sandbox = JSON.parse(readFileSync(join(out, "sandbox.json"), "utf8")) as {
      networkAllow: { domain: string }[];
      fsWriteAllow: string[];
    };
    expect(sandbox.networkAllow.map((n) => n.domain)).toContain("gitlab.com");
    expect(sandbox.fsWriteAllow.sort()).toEqual(["/tmp/kit", "/workspace"]);
  });
});
