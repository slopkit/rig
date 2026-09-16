import { mkdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { nixCommand, resolveNix } from "./nix-bin.ts";

export async function dumpNar(path: string): Promise<Uint8Array> {
  const proc = Bun.spawn(await nixCommand(["nar", "dump-path", path]), {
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

/** Unpack a `nix nar dump-path` archive. `dest` must not already exist. */
export async function unpackNar(narPath: string, dest: string): Promise<void> {
  mkdirSync(dirname(dest), { recursive: true });
  const nix = await resolveNix();
  const proc = Bun.spawn([join(dirname(nix), "nix-store"), "--restore", dest], {
    stdin: Bun.file(narPath),
    stdout: "pipe",
    stderr: "pipe",
  });
  const [code, stderr] = await Promise.all([
    proc.exited,
    new Response(proc.stderr).text(),
  ]);
  if (code !== 0) {
    throw new Error(`nix-store --restore failed: ${stderr.trim() || `exit ${code}`}`);
  }
}

export async function nixBuild(installable: string): Promise<string> {
  const proc = Bun.spawn(
    await nixCommand(["build", installable, "--print-out-paths", "--no-link"]),
    { stdout: "pipe", stderr: "pipe" },
  );
  const [code, stdout, stderr] = await Promise.all([
    proc.exited,
    new Response(proc.stdout).text(),
    new Response(proc.stderr).text(),
  ]);
  if (code !== 0) {
    const detail = [stderr, stdout].map((s) => s.trim()).filter(Boolean).join("\n");
    throw new Error(`nix build ${installable} failed: ${detail || `exit ${code}`}`);
  }
  const out = stdout.trim().split(/\s+/)[0];
  if (!out) throw new Error(`nix build ${installable} produced no output`);
  return out;
}
