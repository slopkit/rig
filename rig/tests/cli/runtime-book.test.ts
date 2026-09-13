import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { mkdirSync, rmSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import {
  defaultNameForUrl,
  formatRuntimeList,
  loadRuntimeBook,
  loginRuntime,
  switchPreview,
  switchRuntime,
} from "../../src/lib/runtimes.ts";
import { runtimeFromEnv } from "../../src/lib/runtime-client.ts";
import { pickLabel, renderPicker } from "../../src/lib/runtime-pick.ts";

const CLI = join(import.meta.dir, "../../src/index.ts");
const XDG = join(tmpdir(), `kit-runtime-${process.pid}`);

describe("runtime book", () => {
  const prev = {
    xdg: process.env.XDG_CONFIG_HOME,
    url: process.env.RIG_RUNTIME_URL,
    token: process.env.RIG_RUNTIME_TOKEN,
    kitUrl: process.env.KIT_RUNTIME_URL,
    kitToken: process.env.KIT_RUNTIME_TOKEN,
  };

  beforeEach(() => {
    rmSync(XDG, { recursive: true, force: true });
    mkdirSync(XDG, { recursive: true });
    process.env.XDG_CONFIG_HOME = XDG;
    delete process.env.RIG_RUNTIME_URL;
    delete process.env.KIT_RUNTIME_URL;
    delete process.env.RIG_RUNTIME_TOKEN;
    delete process.env.KIT_RUNTIME_TOKEN;
  });

  afterEach(() => {
    rmSync(XDG, { recursive: true, force: true });
    if (prev.xdg === undefined) delete process.env.XDG_CONFIG_HOME;
    else process.env.XDG_CONFIG_HOME = prev.xdg;
    if (prev.url === undefined) delete process.env.RIG_RUNTIME_URL;
    else process.env.RIG_RUNTIME_URL = prev.url;
    if (prev.token === undefined) delete process.env.RIG_RUNTIME_TOKEN;
    else process.env.RIG_RUNTIME_TOKEN = prev.token;
    if (prev.kitUrl === undefined) delete process.env.KIT_RUNTIME_URL;
    else process.env.KIT_RUNTIME_URL = prev.kitUrl;
    if (prev.kitToken === undefined) delete process.env.KIT_RUNTIME_TOKEN;
    else process.env.KIT_RUNTIME_TOKEN = prev.kitToken;
  });

  test("names a runtime from the URL hostname", () => {
    expect(defaultNameForUrl("https://rig-runtime.slopkit.dev")).toBe(
      "rig-runtime.slopkit.dev",
    );
  });

  test("login writes the book and switch changes current", () => {
    loginRuntime({
      url: "https://rig-runtime.slopkit.dev",
      token: "relay-token",
    });
    loginRuntime({
      url: "https://other.example",
      token: "other-token",
      name: "other",
    });
    expect(loadRuntimeBook().current).toBe("other");
    switchRuntime("rig-runtime.slopkit.dev");
    const book = loadRuntimeBook();
    expect(book.current).toBe("rig-runtime.slopkit.dev");
    expect(formatRuntimeList(book)).toContain("* rig-runtime.slopkit.dev");
    expect(formatRuntimeList(book)).toContain("  other");
  });

  test("switch preview lists runtimes and remote sessions", async () => {
    loginRuntime({
      url: "https://rig-runtime.slopkit.dev",
      token: "relay-token",
      name: "relay",
    });
    const text = await switchPreview({
      listSessions: async () => [
        {
          id: "s1",
          name: "deepwriter",
          agent: "repo.slopkit.dev/agents/deepwriter:latest",
          backend: "nix",
          status: "creating",
          progress: "downloading session root 120.0 MiB",
        },
      ],
    });
    expect(text).toContain("* relay");
    expect(text).toContain("Sessions on relay:");
    expect(text).toContain("deepwriter");
    expect(text).toContain("creating");
    expect(text).toContain("downloading session root 120.0 MiB");
  });

  test("runtimeFromEnv uses the current saved runtime", () => {
    loginRuntime({
      url: "https://rig-runtime.slopkit.dev",
      token: "relay-token",
    });
    const client = runtimeFromEnv();
    expect(client.baseUrl).toBe("https://rig-runtime.slopkit.dev");
    expect(client.token).toBe("relay-token");
    expect(client.insecureTls).toBe(false);
  });

  test("picker highlights the current index", () => {
    expect(renderPicker(["relay", "local"], 0)).toContain("▸ relay");
    expect(renderPicker(["relay", "local"], 1)).toContain("▸ local");
  });

  test("picker accepts injected keys", async () => {
    const keys = ["\x1b[B", "\r"];
    const picked = await pickLabel(["relay", "other"], {
      readKey: async () => keys.shift() ?? null,
      io: { stdin: { read: () => null }, stdout: { write: () => true } },
    });
    expect(picked).toBe("other");
  });

  test("RIG_RUNTIME_URL still overrides the saved runtime", () => {
    loginRuntime({
      url: "https://rig-runtime.slopkit.dev",
      token: "relay-token",
    });
    process.env.RIG_RUNTIME_URL = "https://override.example";
    process.env.RIG_RUNTIME_TOKEN = "env-token";
    const client = runtimeFromEnv();
    expect(client.baseUrl).toBe("https://override.example");
    expect(client.token).toBe("env-token");
  });
});

describe("rig runtime CLI", () => {
  beforeEach(() => {
    rmSync(XDG, { recursive: true, force: true });
    mkdirSync(XDG, { recursive: true });
  });
  afterEach(() => {
    rmSync(XDG, { recursive: true, force: true });
  });

  test("login and switch by name persist across processes", async () => {
    const env = {
      ...process.env,
      XDG_CONFIG_HOME: XDG,
    };
    delete env.RIG_RUNTIME_URL;
    delete env.KIT_RUNTIME_URL;
    delete env.RIG_RUNTIME_TOKEN;
    delete env.KIT_RUNTIME_TOKEN;

    const login = Bun.spawnSync(
      [
        "bun",
        "run",
        CLI,
        "runtime",
        "login",
        "https://rig-runtime.slopkit.dev",
        "--token",
        "relay-token",
        "--name",
        "relay",
      ],
      { stdout: "pipe", stderr: "pipe", env },
    );
    expect(login.exitCode).toBe(0);
    expect(login.stderr.toString()).toContain("rig: runtime relay");

    const second = Bun.spawnSync(
      [
        "bun",
        "run",
        CLI,
        "runtime",
        "login",
        "https://other.example",
        "--token",
        "other-token",
        "--name",
        "other",
      ],
      { stdout: "pipe", stderr: "pipe", env },
    );
    expect(second.exitCode).toBe(0);

    const switched = Bun.spawnSync(
      ["bun", "run", CLI, "runtime", "switch", "relay"],
      { stdout: "pipe", stderr: "pipe", env },
    );
    expect(switched.exitCode).toBe(0);
    expect(switched.stderr.toString()).toContain("current runtime: relay");

    const listed = Bun.spawnSync(["bun", "run", CLI, "runtime", "list"], {
      stdout: "pipe",
      stderr: "pipe",
      env,
    });
    expect(listed.exitCode).toBe(0);
    expect(listed.stdout.toString()).toContain("* relay");
    expect(listed.stdout.toString()).toContain("https://rig-runtime.slopkit.dev");
  });

  test("switch without a name prints the runtime list and requires a TTY", async () => {
    const env = {
      ...process.env,
      XDG_CONFIG_HOME: XDG,
      RIG_NO_PICK: "1",
    };
    delete env.RIG_RUNTIME_URL;
    delete env.KIT_RUNTIME_URL;
    delete env.RIG_RUNTIME_TOKEN;
    delete env.KIT_RUNTIME_TOKEN;

    const loggedIn = Bun.spawnSync(
      [
        "bun",
        "run",
        CLI,
        "runtime",
        "login",
        "https://rig-runtime.slopkit.dev",
        "--token",
        "test-token",
        "--name",
        "relay",
      ],
      { stdout: "pipe", stderr: "pipe", env },
    );
    expect(loggedIn.exitCode).toBe(0);

    const result = Bun.spawnSync(["bun", "run", CLI, "runtime", "switch"], {
      stdout: "pipe",
      stderr: "pipe",
      stdin: "ignore",
      env,
    });

    expect(result.exitCode).toBe(1);
    const out = `${result.stdout.toString()}\n${result.stderr.toString()}`;
    expect(out).toContain("relay");
    expect(out).toContain("https://rig-runtime.slopkit.dev");
    expect(out).toContain("not a TTY");
  });
});
