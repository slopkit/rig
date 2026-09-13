import { afterEach, describe, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { runInstallerUpdate } from "../../src/lib/update.ts";

const DIR = join(tmpdir(), `rig-update-${process.pid}`);

afterEach(() => {
  rmSync(DIR, { recursive: true, force: true });
});

function scratch(): string {
  mkdirSync(DIR, { recursive: true });
  return mkdtempSync(join(DIR, "t-"));
}

describe("runInstallerUpdate", () => {
  test("downloads the public installer and execs bash on it", async () => {
    const tmpPath = join(scratch(), "install.sh");
    let argv: string[] | undefined;

    await runInstallerUpdate({
      fetch: async (url) => {
        expect(url).toBe("https://rig.slopkit.dev/install.sh");
        return new Response("#!/usr/bin/env bash\necho hi\n");
      },
      tmpPath,
      exec: (a) => {
        argv = a;
      },
    });

    expect(readFileSync(tmpPath, "utf8")).toStartWith("#!/usr/bin/env bash");
    expect(argv).toEqual(["bash", tmpPath]);
  });

  test("refuses a failed installer download without running bash", async () => {
    let argv: string[] | undefined;

    await expect(
      runInstallerUpdate({
        fetch: async () => new Response("nope", { status: 404 }),
        tmpPath: join(scratch(), "missing.sh"),
        exec: (a) => {
          argv = a;
        },
      }),
    ).rejects.toThrow(/failed to download installer/);
    expect(argv).toBeUndefined();
  });

  test("refuses a download that is not a bash script", async () => {
    const tmpPath = join(scratch(), "install.sh");
    let argv: string[] | undefined;

    await expect(
      runInstallerUpdate({
        fetch: async () => new Response("<html>not a script</html>"),
        tmpPath,
        exec: (a) => {
          argv = a;
        },
      }),
    ).rejects.toThrow(/not a bash script/);
    expect(argv).toBeUndefined();
  });

  test("runs the downloaded script with bash", async () => {
    const marker = join(scratch(), "ran");
    const script = `#!/usr/bin/env bash\nprintf ok > ${JSON.stringify(marker)}\n`;

    await runInstallerUpdate({
      fetch: async () => new Response(script),
    });

    expect(readFileSync(marker, "utf8")).toBe("ok");
  });

  test("returns the installer exit code", async () => {
    const code = await runInstallerUpdate({
      fetch: async () => new Response("#!/usr/bin/env bash\nexit 7\n"),
    });
    expect(code).toBe(7);
  });
});
