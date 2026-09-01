import { describe, expect, test } from "bun:test";
import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { dumpNar, unpackNar } from "../../src/lib/nix-nar.ts";

describe("unpackNar", () => {
  test("restores a dumped directory tree", async () => {
    const src = join(tmpdir(), `kit-nar-src-${process.pid}`);
    const dest = join(tmpdir(), `kit-nar-dest-${process.pid}`);
    rmSync(src, { recursive: true, force: true });
    rmSync(dest, { recursive: true, force: true });
    mkdirSync(src, { recursive: true });
    writeFileSync(join(src, "hello.txt"), "from-nar\n");

    const bytes = await dumpNar(src);
    const narPath = join(tmpdir(), `kit-nar-${process.pid}.nar`);
    writeFileSync(narPath, bytes);

    await unpackNar(narPath, dest);
    expect(readFileSync(join(dest, "hello.txt"), "utf8")).toBe("from-nar\n");

    rmSync(src, { recursive: true, force: true });
    rmSync(dest, { recursive: true, force: true });
    rmSync(narPath, { force: true });
  });
});
