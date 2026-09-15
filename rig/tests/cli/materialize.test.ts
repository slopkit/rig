import { describe, expect, test } from "bun:test";
import { chmodSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { materializeAgent } from "../../src/lib/materialize.ts";

describe("materializeAgent", () => {
  test("reads compose metadata from the Nix output", async () => {
    const dir = mkdtempSync(join(tmpdir(), "rig-materialize-"));
    const nix = join(dir, "nix");
    writeFileSync(
      nix,
      `#!/usr/bin/env bash
set -euo pipefail
out=""
while (($#)); do
  if [[ "$1" == "-o" ]]; then out="$2"; shift 2; else shift; fi
done
mkdir -p "$out"
printf '%s\\n' '{"skills":["gitlab"],"mcpServers":["gitlab"]}' > "$out/compose.json"
printf '%s\\n' '{"networkAllow":[],"networkDeny":[],"fsWriteAllow":[],"fsWriteDeny":[]}' > "$out/sandbox.json"
`,
    );
    chmodSync(nix, 0o755);
    const previousNix = process.env.NIX;
    process.env.NIX = nix;
    try {
      const result = await materializeAgent(dir, "demo", join(dir, "agent"));
      expect(result.skills).toEqual(["gitlab"]);
      expect(result.mcpServers).toEqual(["gitlab"]);
    } finally {
      if (previousNix === undefined) delete process.env.NIX;
      else process.env.NIX = previousNix;
    }
  });
});
