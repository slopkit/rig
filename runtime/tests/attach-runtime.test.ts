import { describe, expect, test } from "bun:test";
import { mkdtempSync, mkdirSync, writeFileSync, chmodSync, rmSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { resolveAttachRuntime, resolveAttachShell } from "../src/attach.ts";

describe("resolveAttachRuntime", () => {
  test("uses materialized packages path and bash from it", () => {
    const root = mkdtempSync(join(tmpdir(), "kit-attach-"));
    try {
      const bin = join(root, "pkg-bin");
      mkdirSync(bin, { recursive: true });
      const bash = join(bin, "bash");
      writeFileSync(bash, "#!/bin/sh\n");
      chmodSync(bash, 0o755);
      mkdirSync(join(root, ".agent"), { recursive: true });
      writeFileSync(
        join(root, ".agent", "runtime.json"),
        JSON.stringify({ path: bin }),
      );
      const prevShell = process.env.KIT_ATTACH_SHELL;
      const prevPath = process.env.KIT_ATTACH_PATH;
      delete process.env.KIT_ATTACH_SHELL;
      delete process.env.KIT_ATTACH_PATH;
      try {
        const r = resolveAttachRuntime(root);
        expect(r.pathPrefix).toBe(bin);
        expect(r.shell).toBe(bash);
        expect(resolveAttachShell(root)).toBe(bash);
      } finally {
        if (prevShell !== undefined) process.env.KIT_ATTACH_SHELL = prevShell;
        else delete process.env.KIT_ATTACH_SHELL;
        if (prevPath !== undefined) process.env.KIT_ATTACH_PATH = prevPath;
        else delete process.env.KIT_ATTACH_PATH;
      }
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("falls back to /bin/bash without runtime.json", () => {
    const root = mkdtempSync(join(tmpdir(), "kit-attach-empty-"));
    try {
      const prevShell = process.env.KIT_ATTACH_SHELL;
      const prevPath = process.env.KIT_ATTACH_PATH;
      delete process.env.KIT_ATTACH_SHELL;
      delete process.env.KIT_ATTACH_PATH;
      try {
        const r = resolveAttachRuntime(root);
        expect(r.pathPrefix).toBeNull();
        expect(r.shell).toBe("/bin/bash");
      } finally {
        if (prevShell !== undefined) process.env.KIT_ATTACH_SHELL = prevShell;
        else delete process.env.KIT_ATTACH_SHELL;
        if (prevPath !== undefined) process.env.KIT_ATTACH_PATH = prevPath;
        else delete process.env.KIT_ATTACH_PATH;
      }
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});
