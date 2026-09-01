import { readFileSync } from "node:fs";

export async function dumpNar(path: string): Promise<Uint8Array> {
  const proc = Bun.spawn(["nix", "nar", "dump-path", path], {
    stdout: "pipe",
    stderr: "pipe",
  });
  const [code, stdout, stderr] = await Promise.all([
    proc.exited,
    new Response(proc.stdout).arrayBuffer(),
    new Response(proc.stderr).text(),
  ]);
  if (code !== 0) {
    throw new Error(`nix nar dump-path failed: ${stderr.trim() || `exit ${code}`}`);
  }
  return new Uint8Array(stdout);
}

export async function nixBuild(installable: string): Promise<string> {
  const proc = Bun.spawn(
    ["nix", "build", installable, "--print-out-paths", "--no-link"],
    { stdout: "pipe", stderr: "pipe" },
  );
  const [code, stdout, stderr] = await Promise.all([
    proc.exited,
    new Response(proc.stdout).text(),
    new Response(proc.stderr).text(),
  ]);
  if (code !== 0) {
    throw new Error(`nix build ${installable} failed: ${stderr.trim()}`);
  }
  const out = stdout.trim().split(/\s+/)[0];
  if (!out) throw new Error(`nix build ${installable} produced no output`);
  return out;
}

export async function pathClosureSize(storePath: string): Promise<number> {
  const proc = Bun.spawn(["nix", "path-info", "-S", storePath], {
    stdout: "pipe",
    stderr: "pipe",
  });
  const [code, stdout] = await Promise.all([
    proc.exited,
    new Response(proc.stdout).text(),
  ]);
  if (code !== 0) {
    try {
      return readFileSync(storePath).byteLength;
    } catch {
      return 0;
    }
  }
  const match = stdout.trim().split(/\s+/).at(-1);
  const n = Number(match);
  return Number.isFinite(n) ? n : 0;
}
