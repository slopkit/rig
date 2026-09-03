import { describe, expect, test } from "bun:test";
import {
  chmodSync,
  mkdirSync,
  mkdtempSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import {
  createAttachSink,
  openAttachPty,
  resolveAttachRuntime,
  resolveAttachShell,
  writeAttachPty,
} from "../src/attach.ts";
import { encodeAttachResize } from "../src/attach-resize.ts";
import type { SessionRecord } from "../src/backends/types.ts";

describe("createAttachSink", () => {
  test("coalesces many PTY writes into one websocket send", async () => {
    const sent: string[] = [];
    const sink = createAttachSink((data) => sent.push(Buffer.from(data).toString("utf8")), {
      delayMs: 8,
    });
    sink.write("a");
    sink.write(new TextEncoder().encode("b"));
    sink.write("c");
    expect(sent).toEqual([]);
    await Bun.sleep(20);
    expect(sent).toEqual(["abc"]);
  });

  test("flushes immediately at the size threshold and on flush()", () => {
    const sent: string[] = [];
    const sink = createAttachSink((data) => sent.push(Buffer.from(data).toString("utf8")), {
      delayMs: 60_000,
      maxBytes: 4,
    });
    sink.write("abcd");
    expect(sent).toEqual(["abcd"]);
    sink.write("xy");
    expect(sent).toEqual(["abcd"]);
    sink.flush();
    expect(sent).toEqual(["abcd", "xy"]);
  });

  test("emits Node Buffer so Elysia does not JSON.stringify PTY bytes", () => {
    // ElysiaWS.send JSON.stringifies any non-Buffer object, including Uint8Array.
    const elysiaSend = (data: string | Uint8Array): string | Buffer =>
      Buffer.isBuffer(data)
        ? data
        : typeof data === "object"
          ? JSON.stringify(data)
          : data;
    const sent: Array<string | Buffer> = [];
    const sink = createAttachSink((data) => sent.push(elysiaSend(data)), {
      delayMs: 60_000,
    });
    sink.write("[rig-runtime] pty ready\r\n");
    sink.flush();
    expect(sent).toHaveLength(1);
    expect(Buffer.isBuffer(sent[0])).toBe(true);
    expect(sent[0]!.toString()).toBe("[rig-runtime] pty ready\r\n");
  });
});

describe("resolveAttachRuntime", () => {
  test("uses materialized packages path and bash from it", async () => {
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
        const r = await resolveAttachRuntime(root);
        expect(r.pathPrefix).toBe(bin);
        expect(r.shell).toBe(bash);
        expect(await resolveAttachShell(root)).toBe(bash);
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

  test("falls back to /bin/bash without runtime.json", async () => {
    const root = mkdtempSync(join(tmpdir(), "kit-attach-empty-"));
    try {
      const prevShell = process.env.KIT_ATTACH_SHELL;
      const prevPath = process.env.KIT_ATTACH_PATH;
      delete process.env.KIT_ATTACH_SHELL;
      delete process.env.KIT_ATTACH_PATH;
      try {
        const r = await resolveAttachRuntime(root);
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

  test("runs the debug shell override inside the session filesystem", async () => {
    const root = mkdtempSync(join(tmpdir(), "kit-attach-fs-"));
    const homeDir = join(root, "home");
    const workdirHostPath = join(root, "workdir");
    const debugShell = join(root, "debug-bash");
    const binDir = join(root, "bin");
    mkdirSync(homeDir);
    mkdirSync(workdirHostPath);
    mkdirSync(binDir);
    writeFileSync(join(homeDir, "stack.json"), "{}");
    symlinkSync("/bin/bash", debugShell);
    const fakeBwrap = join(binDir, "bwrap");
    writeFileSync(
      fakeBwrap,
      `#!/bin/bash
set -euo pipefail
[[ "$SHELL" == "$KIT_EXPECTED_SHELL" ]]
[[ "$*" == *"--bind $KIT_TEST_HOME /home/agent"* ]]
[[ "$*" == *"--bind $KIT_TEST_WORKDIR /home/agent/workdir"* ]]
test -f "$KIT_TEST_HOME/stack.json"
IFS= read -r _
printf '/home/agent\\n/home/agent/workdir\\n'
`,
    );
    chmodSync(fakeBwrap, 0o755);

    const previousShell = process.env.KIT_ATTACH_SHELL;
    const previousPath = process.env.PATH;
    const previousBwrap = process.env.KIT_BWRAP;
    process.env.KIT_ATTACH_SHELL = debugShell;
    process.env.PATH = `${binDir}:${previousPath ?? ""}`;
    // Pin the stub: an ambient KIT_BWRAP would otherwise run real bubblewrap.
    process.env.KIT_BWRAP = fakeBwrap;
    process.env.KIT_ATTACH_NO_TERMINAL = "1";
    process.env.KIT_EXPECTED_SHELL = debugShell;
    process.env.KIT_TEST_HOME = homeDir;
    process.env.KIT_TEST_WORKDIR = workdirHostPath;
    try {
      const chunks: string[] = [];
      let resolveClosed!: () => void;
      const closed = new Promise<void>((resolve) => {
        resolveClosed = resolve;
      });
      const ws = {
        data: { id: "attach-runtime-test" },
        send(data: string | ArrayBuffer | Uint8Array) {
          chunks.push(
            typeof data === "string" ? data : Buffer.from(data).toString("utf8"),
          );
        },
        close() {
          resolveClosed();
        },
      };
      const session: SessionRecord = {
        id: "session-fs",
        name: "session-fs",
        agent: "test-agent",
        backend: "nix",
        status: "running",
        createdAt: new Date().toISOString(),
        fs: { rootStorePath: "/", homeDir, workdirHostPath },
      };

      await openAttachPty(ws, session, root);
      writeAttachPty(
        ws,
        "echo $HOME; pwd; test -f $HOME/stack.json; exit\n",
      );
      await Promise.race([
        closed,
        Bun.sleep(5000).then(() => {
          throw new Error("attach runtime timeout");
        }),
      ]);

      const output = chunks.join("");
      expect(output).toContain(`shell=${debugShell}`);
      expect(output).toContain("/home/agent");
      expect(output).toContain("/home/agent/workdir");
      expect(output).toContain("[rig-runtime] shell exited (0)");
    } finally {
      if (previousShell === undefined) delete process.env.KIT_ATTACH_SHELL;
      else process.env.KIT_ATTACH_SHELL = previousShell;
      if (previousPath === undefined) delete process.env.PATH;
      else process.env.PATH = previousPath;
      if (previousBwrap === undefined) delete process.env.KIT_BWRAP;
      else process.env.KIT_BWRAP = previousBwrap;
      delete process.env.KIT_ATTACH_NO_TERMINAL;
      delete process.env.KIT_EXPECTED_SHELL;
      delete process.env.KIT_TEST_HOME;
      delete process.env.KIT_TEST_WORKDIR;
      rmSync(root, { recursive: true, force: true });
    }
  }, 10000);

  test("forwards sandbox stderr onto the attach stream", async () => {
    const root = mkdtempSync(join(tmpdir(), "kit-attach-stderr-"));
    const homeDir = join(root, "home");
    const workdirHostPath = join(root, "workdir");
    const binDir = join(root, "bin");
    mkdirSync(homeDir);
    mkdirSync(workdirHostPath);
    mkdirSync(binDir);
    const fakeBwrap = join(binDir, "bwrap");
    writeFileSync(
      fakeBwrap,
      `#!/bin/sh
printf 'bwrap: /bin/bash: No such file or directory\\n' >&2
exit 1
`,
    );
    chmodSync(fakeBwrap, 0o755);

    const previousBwrap = process.env.KIT_BWRAP;
    const previousPath = process.env.PATH;
    process.env.KIT_BWRAP = fakeBwrap;
    process.env.PATH = `${binDir}:${previousPath ?? ""}`;
    process.env.KIT_ATTACH_NO_TERMINAL = "1";
    process.env.RIG_ATTACH_NO_TERMINAL = "1";
    try {
      const chunks: string[] = [];
      let resolveClosed!: () => void;
      const closed = new Promise<void>((resolve) => {
        resolveClosed = resolve;
      });
      const ws = {
        data: { id: "attach-stderr-test" },
        send(data: string | ArrayBuffer | Uint8Array) {
          chunks.push(
            typeof data === "string" ? data : Buffer.from(data).toString("utf8"),
          );
        },
        close() {
          resolveClosed();
        },
      };
      const session: SessionRecord = {
        id: "session-stderr",
        agent: "test-agent",
        backend: "nix",
        status: "running",
        createdAt: new Date().toISOString(),
        fs: { rootStorePath: "/", homeDir, workdirHostPath },
      };

      await openAttachPty(ws, session, root);
      await Promise.race([
        closed,
        Bun.sleep(5000).then(() => {
          throw new Error("attach stderr timeout");
        }),
      ]);

      const output = chunks.join("");
      expect(output).toContain("bwrap: /bin/bash: No such file or directory");
      expect(output).toContain("[rig-runtime] shell exited (1)");
    } finally {
      if (previousPath === undefined) delete process.env.PATH;
      else process.env.PATH = previousPath;
      if (previousBwrap === undefined) delete process.env.KIT_BWRAP;
      else process.env.KIT_BWRAP = previousBwrap;
      delete process.env.KIT_ATTACH_NO_TERMINAL;
      delete process.env.RIG_ATTACH_NO_TERMINAL;
      rmSync(root, { recursive: true, force: true });
    }
  }, 10000);

  test("native PTY relays input and output through the attach stream", async () => {
    const root = mkdtempSync(join(tmpdir(), "kit-attach-pty-"));
    const shell = join(root, "echo-shell");
    writeFileSync(
      shell,
      `#!/bin/sh
read line
printf 'got:%s\\n' "$line"
exit 0
`,
    );
    chmodSync(shell, 0o755);

    const previousShell = process.env.RIG_ATTACH_SHELL;
    const previousKitShell = process.env.KIT_ATTACH_SHELL;
    const previousNoTerm = process.env.RIG_ATTACH_NO_TERMINAL;
    const previousKitNoTerm = process.env.KIT_ATTACH_NO_TERMINAL;
    process.env.RIG_ATTACH_SHELL = shell;
    delete process.env.KIT_ATTACH_SHELL;
    delete process.env.RIG_ATTACH_NO_TERMINAL;
    delete process.env.KIT_ATTACH_NO_TERMINAL;
    try {
      const chunks: string[] = [];
      let resolveClosed!: () => void;
      const closed = new Promise<void>((resolve) => {
        resolveClosed = resolve;
      });
      const ws = {
        data: { id: "attach-pty-test" },
        send(data: string | ArrayBuffer | Uint8Array) {
          chunks.push(
            typeof data === "string" ? data : Buffer.from(data).toString("utf8"),
          );
        },
        close() {
          resolveClosed();
        },
      };
      const session: SessionRecord = {
        id: "session-pty",
        agent: "test-agent",
        backend: "nix",
        status: "running",
        createdAt: new Date().toISOString(),
      };

      await openAttachPty(ws, session, root);
      writeAttachPty(ws, "hello\n");
      await Promise.race([
        closed,
        Bun.sleep(5000).then(() => {
          throw new Error(`attach pty timeout: ${chunks.join("")}`);
        }),
      ]);

      const output = chunks.join("");
      expect(output).toContain("got:hello");
      expect(output).toContain("[rig-runtime] shell exited (0)");
    } finally {
      if (previousShell === undefined) delete process.env.RIG_ATTACH_SHELL;
      else process.env.RIG_ATTACH_SHELL = previousShell;
      if (previousKitShell === undefined) delete process.env.KIT_ATTACH_SHELL;
      else process.env.KIT_ATTACH_SHELL = previousKitShell;
      if (previousNoTerm === undefined) delete process.env.RIG_ATTACH_NO_TERMINAL;
      else process.env.RIG_ATTACH_NO_TERMINAL = previousNoTerm;
      if (previousKitNoTerm === undefined) delete process.env.KIT_ATTACH_NO_TERMINAL;
      else process.env.KIT_ATTACH_NO_TERMINAL = previousKitNoTerm;
      rmSync(root, { recursive: true, force: true });
    }
  }, 10000);

  test("applies a queued resize so the PTY matches the client window", async () => {
    const root = mkdtempSync(join(tmpdir(), "kit-attach-resize-"));
    const shell = join(root, "size-shell");
    writeFileSync(
      shell,
      `#!/bin/sh
stty size
exit 0
`,
    );
    chmodSync(shell, 0o755);

    const previousShell = process.env.RIG_ATTACH_SHELL;
    const previousKitShell = process.env.KIT_ATTACH_SHELL;
    const previousNoTerm = process.env.RIG_ATTACH_NO_TERMINAL;
    const previousKitNoTerm = process.env.KIT_ATTACH_NO_TERMINAL;
    process.env.RIG_ATTACH_SHELL = shell;
    delete process.env.KIT_ATTACH_SHELL;
    delete process.env.RIG_ATTACH_NO_TERMINAL;
    delete process.env.KIT_ATTACH_NO_TERMINAL;
    try {
      const chunks: string[] = [];
      let resolveClosed!: () => void;
      const closed = new Promise<void>((resolve) => {
        resolveClosed = resolve;
      });
      const ws = {
        data: { id: "attach-resize-test" },
        send(data: string | ArrayBuffer | Uint8Array) {
          chunks.push(
            typeof data === "string" ? data : Buffer.from(data).toString("utf8"),
          );
        },
        close() {
          resolveClosed();
        },
      };
      const session: SessionRecord = {
        id: "session-resize",
        agent: "test-agent",
        backend: "nix",
        status: "running",
        createdAt: new Date().toISOString(),
      };

      writeAttachPty(ws, encodeAttachResize({ cols: 100, rows: 30 }));
      await openAttachPty(ws, session, root);
      await Promise.race([
        closed,
        Bun.sleep(5000).then(() => {
          throw new Error(`attach resize timeout: ${chunks.join("")}`);
        }),
      ]);

      const output = chunks.join("");
      expect(output).toContain("30 100");
      expect(output).not.toContain('"type":"resize"');
    } finally {
      if (previousShell === undefined) delete process.env.RIG_ATTACH_SHELL;
      else process.env.RIG_ATTACH_SHELL = previousShell;
      if (previousKitShell === undefined) delete process.env.KIT_ATTACH_SHELL;
      else process.env.KIT_ATTACH_SHELL = previousKitShell;
      if (previousNoTerm === undefined) delete process.env.RIG_ATTACH_NO_TERMINAL;
      else process.env.RIG_ATTACH_NO_TERMINAL = previousNoTerm;
      if (previousKitNoTerm === undefined) delete process.env.KIT_ATTACH_NO_TERMINAL;
      else process.env.KIT_ATTACH_NO_TERMINAL = previousKitNoTerm;
      rmSync(root, { recursive: true, force: true });
    }
  }, 10000);

  test("resizes an already-open PTY when the client window changes", async () => {
    const root = mkdtempSync(join(tmpdir(), "kit-attach-live-resize-"));
    const shell = join(root, "size-shell");
    writeFileSync(
      shell,
      `#!/bin/sh
read _
stty size
exit 0
`,
    );
    chmodSync(shell, 0o755);

    const previousShell = process.env.RIG_ATTACH_SHELL;
    const previousKitShell = process.env.KIT_ATTACH_SHELL;
    const previousNoTerm = process.env.RIG_ATTACH_NO_TERMINAL;
    const previousKitNoTerm = process.env.KIT_ATTACH_NO_TERMINAL;
    process.env.RIG_ATTACH_SHELL = shell;
    delete process.env.KIT_ATTACH_SHELL;
    delete process.env.RIG_ATTACH_NO_TERMINAL;
    delete process.env.KIT_ATTACH_NO_TERMINAL;
    try {
      const chunks: string[] = [];
      let resolveClosed!: () => void;
      const closed = new Promise<void>((resolve) => {
        resolveClosed = resolve;
      });
      const ws = {
        data: { id: "attach-live-resize-test" },
        send(data: string | ArrayBuffer | Uint8Array) {
          chunks.push(
            typeof data === "string" ? data : Buffer.from(data).toString("utf8"),
          );
        },
        close() {
          resolveClosed();
        },
      };
      const session: SessionRecord = {
        id: "session-live-resize",
        agent: "test-agent",
        backend: "nix",
        status: "running",
        createdAt: new Date().toISOString(),
      };

      await openAttachPty(ws, session, root);
      const started = Date.now();
      while (!chunks.join("").includes("[rig-runtime] pty ready")) {
        if (Date.now() - started > 2000) {
          throw new Error(`pty never ready: ${chunks.join("")}`);
        }
        await Bun.sleep(10);
      }
      writeAttachPty(
        ws,
        new TextEncoder().encode('{"type":"resize","cols":132,"rows":43}'),
      );
      writeAttachPty(ws, "\n");
      await Promise.race([
        closed,
        Bun.sleep(5000).then(() => {
          throw new Error(`live resize timeout: ${chunks.join("")}`);
        }),
      ]);

      const output = chunks.join("");
      expect(output).toContain("43 132");
      expect(output).not.toContain('"type":"resize"');
    } finally {
      if (previousShell === undefined) delete process.env.RIG_ATTACH_SHELL;
      else process.env.RIG_ATTACH_SHELL = previousShell;
      if (previousKitShell === undefined) delete process.env.KIT_ATTACH_SHELL;
      else process.env.KIT_ATTACH_SHELL = previousKitShell;
      if (previousNoTerm === undefined) delete process.env.RIG_ATTACH_NO_TERMINAL;
      else process.env.RIG_ATTACH_NO_TERMINAL = previousNoTerm;
      if (previousKitNoTerm === undefined) delete process.env.KIT_ATTACH_NO_TERMINAL;
      else process.env.KIT_ATTACH_NO_TERMINAL = previousKitNoTerm;
      rmSync(root, { recursive: true, force: true });
    }
  }, 10000);
});
