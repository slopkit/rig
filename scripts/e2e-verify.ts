#!/usr/bin/env bun
/**
 * End-to-end verification of SlopKit Rig (excl. postponed hub / roadmap).
 *
 * Proves: compose materialize → serve → sessions create/work → ACP →
 * attach PTY → suspend/resume → pull/push registry.
 *
 * Exit 0 on success; non-zero with failing step names otherwise.
 */
import { existsSync, readFileSync, rmSync } from "node:fs";
import { join } from "node:path";
import { serveRuntime, stopTestServe } from "../rig/src/lib/serve.ts";

const ROOT = join(import.meta.dir, "..");
const PORT = 19551;
const TOKEN = "e2e-token";
const CERT_DIR = join(ROOT, ".rig", "e2e-certs");

const failures: string[] = [];
function check(name: string, ok: boolean, detail = ""): void {
  if (ok) console.log(`  OK  ${name}`);
  else {
    console.error(`  FAIL ${name}${detail ? `: ${detail}` : ""}`);
    failures.push(name);
  }
}

async function main(): Promise<void> {
  console.log("rig e2e verify");
  process.chdir(ROOT);

  // 1. Compose / materialize
  console.log("\n[1] compose devops");
  const compose = Bun.spawn(
    ["bun", "run", "./rig/src/index.ts", "compose", "devops", "--harness", "opencode"],
    {
      cwd: ROOT,
      stdout: "pipe",
      stderr: "pipe",
      env: { ...process.env },
    },
  );
  const composeOut = await new Response(compose.stdout).text();
  await compose.exited;
  check("compose exit 0", compose.exitCode === 0, composeOut.slice(-200));
  check("AGENTS.md", existsSync(join(ROOT, ".agent", "AGENTS.md")));
  check("sandbox.json", existsSync(join(ROOT, ".agent", "sandbox.json")));
  check("sandbox.enforce.json", existsSync(join(ROOT, ".agent", "sandbox.enforce.json")));
  check("mcp.json", existsSync(join(ROOT, ".agent", "mcp.json")));
  check("skills/gitlab", existsSync(join(ROOT, ".agent", "skills", "gitlab", "SKILL.md")));
  check(
    "opencode hooks",
    existsSync(join(ROOT, ".agent", "harness", "opencode", "opencode-kit-hooks.js")),
  );
  const mcp = JSON.parse(readFileSync(join(ROOT, ".agent", "mcp.json"), "utf8")) as {
    mcpServers: Record<string, unknown>;
  };
  check("mcp has gitlab", !!mcp.mcpServers.gitlab);

  // 2. Registry pull
  console.log("\n[2] pull / push");
  const cache = join(ROOT, ".rig", "e2e-cache");
  rmSync(cache, { recursive: true, force: true });
  const pull = Bun.spawn(
    ["bun", "run", "./rig/src/index.ts", "pull", "local/gitlab@latest"],
    { cwd: ROOT, env: { ...process.env, RIG_CACHE_DIR: cache }, stdout: "pipe", stderr: "pipe" },
  );
  const pullOut = (await new Response(pull.stdout).text()).trim();
  await pull.exited;
  check("pull exit 0", pull.exitCode === 0, pullOut);
  check(
    "pull flake-ref.json",
    existsSync(join(pullOut, "flake-ref.json")),
  );
  check(
    "pull did not copy layer tree",
    !existsSync(join(pullOut, "default.nix")),
  );

  const { mkdirSync, writeFileSync } = await import("node:fs");
  const pushRegistry = join(ROOT, ".rig", "e2e-push-registry");
  rmSync(pushRegistry, { recursive: true, force: true });
  mkdirSync(pushRegistry, { recursive: true });
  const pushToml = join(ROOT, ".rig", "e2e-rig.toml");
  writeFileSync(
    pushToml,
    `[registries.local]\n[registries.local.layers]\nbaseUrl = "${pushRegistry}"\n`,
  );
  const push = Bun.spawn(
    [
      "bun",
      "run",
      "./rig/src/index.ts",
      "push",
      "local/gitlab@latest",
      "./layers/gitlab",
    ],
    {
      cwd: ROOT,
      stdout: "pipe",
      stderr: "pipe",
      env: { ...process.env, RIG_CONFIG: pushToml },
    },
  );
  const pushOut = (await new Response(push.stdout).text()).trim();
  const pushErr = await new Response(push.stderr).text();
  await push.exited;
  check("push exit 0", push.exitCode === 0, pushOut || pushErr);
  check(
    "push wrote flake-ref",
    existsSync(join(pushRegistry, "gitlab", "latest", "flake-ref.json")),
  );
  check(
    "push wrote flake.nix",
    existsSync(join(pushRegistry, "gitlab", "latest", "flake.nix")),
  );
  check(
    "push did not clobber source",
    existsSync(join(ROOT, "layers", "gitlab", "default.nix")),
  );

  // 3. Serve runtime
  console.log("\n[3] rig runtime start");
  delete process.env.KIT_TLS_CERT;
  delete process.env.RIG_TLS_CERT;
  delete process.env.KIT_TLS_KEY;
  delete process.env.RIG_TLS_KEY;
  await serveRuntime({
    root: ROOT,
    port: PORT,
    token: TOKEN,
    replace: false,
    certDir: CERT_DIR,
  });
  const health = await fetch(`https://127.0.0.1:${PORT}/healthz`, {
    // @ts-expect-error Bun
    tls: { rejectUnauthorized: false },
  });
  check("healthz", health.ok);

  const env = {
    ...process.env,
    RIG_RUNTIME_URL: `https://127.0.0.1:${PORT}`,
    RIG_RUNTIME_TOKEN: TOKEN,
    RIG_RUNTIME_INSECURE_TLS: "1",
    KIT_RUNTIME_URL: `https://127.0.0.1:${PORT}`,
    KIT_RUNTIME_TOKEN: TOKEN,
    KIT_RUNTIME_INSECURE_TLS: "1",
  };

  // 4. Sessions + ACP + attach + suspend
  console.log("\n[4] sessions / acp / attach / suspend");
  const create = Bun.spawn(
    [
      "bun",
      "run",
      "./rig/src/index.ts",
      "sessions",
      "create",
      "--agent",
      "devops",
      "--name",
      "e2e-demo",
      "--prompt",
      "review this",
      "--backend",
      "nix",
    ],
    { cwd: ROOT, env, stdout: "pipe", stderr: "pipe" },
  );
  const createOut = await new Response(create.stdout).text();
  await create.exited;
  check("sessions create", create.exitCode === 0, createOut.slice(0, 120));
  const session = JSON.parse(createOut.replace(/^\$[^\n]*\n/, "").trim() || createOut) as {
    id?: string;
    status?: string;
  };
  // bun run may prefix with $ line — parse last JSON object
  const jsonMatch = createOut.match(/\{[\s\S]*\}\s*$/);
  const sess = jsonMatch ? (JSON.parse(jsonMatch[0]) as { id: string; status: string }) : null;
  check("session running", !!sess && sess.status === "running");

  const acp = Bun.spawn(
    [
      "bun",
      "-e",
      `
      import { runtimeFromEnv } from "./rig/src/lib/runtime-client.ts";
      const c = runtimeFromEnv();
      const r = await c.acp("e2e-demo", { jsonrpc:"2.0", id:1, method:"initialize", params:{} });
      console.log(JSON.stringify(r));
      `,
    ],
    { cwd: ROOT, env, stdout: "pipe", stderr: "pipe" },
  );
  const acpOut = await new Response(acp.stdout).text();
  await acp.exited;
  check("acp initialize", acp.exitCode === 0 && acpOut.includes("protocolVersion"));

  const attach = Bun.spawn(
    [
      "bun",
      "run",
      "./rig/src/index.ts",
      "attach",
      "e2e-demo",
      "--supervisor",
      `https://127.0.0.1:${PORT}`,
      "--script",
      "echo E2E_ATTACH_OK",
    ],
    { cwd: ROOT, env, stdout: "pipe", stderr: "pipe" },
  );
  const attachOut = await new Response(attach.stdout).text();
  await attach.exited;
  check("attach PTY", attach.exitCode === 0 && attachOut.includes("E2E_ATTACH_OK"), attachOut.slice(-200));

  const sus = Bun.spawn(
    ["bun", "run", "./rig/src/index.ts", "sessions", "suspend", "e2e-demo"],
    { cwd: ROOT, env, stdout: "pipe", stderr: "pipe" },
  );
  const susOut = await new Response(sus.stdout).text();
  await sus.exited;
  check("suspend idle", sus.exitCode === 0 && susOut.includes('"idle"'));

  const res = Bun.spawn(
    ["bun", "run", "./rig/src/index.ts", "sessions", "resume", "e2e-demo"],
    { cwd: ROOT, env, stdout: "pipe", stderr: "pipe" },
  );
  const resOut = await new Response(res.stdout).text();
  await res.exited;
  check("resume running", res.exitCode === 0 && resOut.includes('"running"'));

  stopTestServe();

  console.log("\n---");
  if (failures.length) {
    console.error(`e2e FAILED (${failures.length}): ${failures.join(", ")}`);
    process.exit(1);
  }
  console.log("e2e PASSED");
}

await main();
