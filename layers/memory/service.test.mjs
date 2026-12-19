// node --test layers/memory
// mem-env.sh + service.sh, joined and run as writeShellApplication does
// (errexit, nounset, pipefail), with a fake `mem` that prints its argv and env.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { chmodSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

const here = new URL(".", import.meta.url).pathname;
const script = readFileSync(join(here, "mem-env.sh"), "utf8") + readFileSync(join(here, "service.sh"), "utf8");

function runRaw(env) {
  const bin = mkdtempSync(join(tmpdir(), "mem-layer-"));
  const fake = join(bin, "mem");
  writeFileSync(
    fake,
    [
      "#!/bin/sh",
      'echo "argv: $*"',
      'echo "MEM_ROOT=${MEM_ROOT:-}"',
      'echo "MEM_REMOTE=${MEM_REMOTE:-}"',
      'echo "MEM_GIT_TOKEN=${MEM_GIT_TOKEN:-}"',
      "",
    ].join("\n"),
  );
  chmodSync(fake, 0o755);
  const run = spawnSync("bash", ["--norc", "--noprofile", "-o", "errexit", "-o", "nounset", "-o", "pipefail", "-c", script], {
    env: { PATH: `${bin}:${process.env.PATH ?? ""}`, HOME: "/home/agent", ...env },
    encoding: "utf8",
  });
  assert.equal(run.stderr, "");
  assert.equal(run.status, 0);
  return run;
}
const run = (env) => runRaw(env).stdout.trim().split("\n");

test("serves no memory and clones nothing without the layer backend", () => {
  assert.deepEqual(run({ MEM_LISTEN: "127.0.0.1:41234" }), [
    "argv: mcp --system none --http 127.0.0.1:41234 --harness flue",
    "MEM_ROOT=",
    "MEM_REMOTE=",
    "MEM_GIT_TOKEN=",
  ]);
});

test("serves the group's flat-wiki repo with the session's token on the layer backend", () => {
  assert.deepEqual(
    run({
      KIT_MEMORY_BACKEND: "layer",
      MEM_LISTEN: "127.0.0.1:41234",
      GITLAB_HOST: "gitlab.example",
      KIT_MEMORY_GROUP: "team",
      GITLAB_TOKEN: "role-pat",
    }),
    [
      "argv: mcp --system flat-wiki --http 127.0.0.1:41234 --harness flue",
      "MEM_ROOT=/home/agent/.mem/flat-wiki",
      "MEM_REMOTE=https://gitlab.example/team/kit-memory-flat-wiki.git",
      "MEM_GIT_TOKEN=role-pat",
    ],
  );
});

test("defaults to slopkit and the declared port", () => {
  assert.deepEqual(run({ KIT_MEMORY_BACKEND: "layer" }), [
    "argv: mcp --system flat-wiki --http 127.0.0.1:7341 --harness flue",
    "MEM_ROOT=/home/agent/.mem/flat-wiki",
    "MEM_REMOTE=https://gitlab.techtailors.net/slopkit/kit-memory-flat-wiki.git",
    "MEM_GIT_TOKEN=",
  ]);
});

test("honours KIT_MEMORY_PROJECT", () => {
  assert.equal(
    run({ KIT_MEMORY_BACKEND: "layer", KIT_MEMORY_GROUP: "team", KIT_MEMORY_PROJECT: "wiki" })[2],
    "MEM_REMOTE=https://gitlab.techtailors.net/team/wiki.git",
  );
});

test("resolves the group from KIT_MEMORY_GROUP, CI_PROJECT_NAMESPACE, then CI_PROJECT_PATH", () => {
  const remote = (env) => run({ KIT_MEMORY_BACKEND: "layer", ...env })[2];
  assert.equal(
    remote({ CI_PROJECT_NAMESPACE: "ns", CI_PROJECT_PATH: "p/x" }),
    "MEM_REMOTE=https://gitlab.techtailors.net/ns/kit-memory-flat-wiki.git",
  );
  assert.equal(
    remote({ CI_PROJECT_PATH: "a/b/proj" }),
    "MEM_REMOTE=https://gitlab.techtailors.net/a/b/kit-memory-flat-wiki.git",
  );
  assert.equal(
    remote({ KIT_MEMORY_GROUP: "g", CI_PROJECT_NAMESPACE: "ns" }),
    "MEM_REMOTE=https://gitlab.techtailors.net/g/kit-memory-flat-wiki.git",
  );
});

test("drops a preset remote and token without the layer backend", () => {
  assert.deepEqual(
    run({
      MEM_LISTEN: "127.0.0.1:41234",
      MEM_REMOTE: "https://example.test/x.git",
      MEM_BRANCH: "dev",
      MEM_GIT_TOKEN: "preset-token",
    }),
    ["argv: mcp --system none --http 127.0.0.1:41234 --harness flue", "MEM_ROOT=", "MEM_REMOTE=", "MEM_GIT_TOKEN="],
  );
});

test("keeps a preset remote and token over the GitLab-derived ones", () => {
  assert.deepEqual(
    run({
      KIT_MEMORY_BACKEND: "layer",
      MEM_LISTEN: "127.0.0.1:41234",
      GITLAB_HOST: "gitlab.example",
      GITLAB_TOKEN: "role-pat",
      MEM_REMOTE: "https://other.example/g/wiki.git",
      MEM_GIT_TOKEN: "preset-token",
    }),
    [
      "argv: mcp --system flat-wiki --http 127.0.0.1:41234 --harness flue",
      "MEM_ROOT=/home/agent/.mem/flat-wiki",
      "MEM_REMOTE=https://other.example/g/wiki.git",
      "MEM_GIT_TOKEN=preset-token",
    ],
  );
});

test("serves the group's tiered repo when the session was created tiered", () => {
  assert.deepEqual(
    run({
      KIT_MEMORY_BACKEND: "layer",
      KIT_MEMORY_SYSTEM: "tiered",
      MEM_LISTEN: "127.0.0.1:41234",
      GITLAB_HOST: "gitlab.example",
      KIT_MEMORY_GROUP: "team",
      GITLAB_TOKEN: "role-pat",
    }),
    [
      "argv: mcp --system tiered --http 127.0.0.1:41234 --harness flue",
      "MEM_ROOT=/home/agent/.mem/tiered",
      "MEM_REMOTE=https://gitlab.example/team/kit-memory-tiered.git",
      "MEM_GIT_TOKEN=role-pat",
    ],
  );
});

test("names the tiered repo by KIT_MEMORY_TIERED_PROJECT, never KIT_MEMORY_PROJECT", () => {
  const tiered = { KIT_MEMORY_BACKEND: "layer", KIT_MEMORY_SYSTEM: "tiered" };
  assert.equal(
    run({ ...tiered, KIT_MEMORY_PROJECT: "wiki" })[2],
    "MEM_REMOTE=https://gitlab.techtailors.net/slopkit/kit-memory-tiered.git",
  );
  assert.equal(
    run({ ...tiered, KIT_MEMORY_TIERED_PROJECT: "notes" })[2],
    "MEM_REMOTE=https://gitlab.techtailors.net/slopkit/notes.git",
  );
});

test("serves the flat wiki for any other KIT_MEMORY_SYSTEM", () => {
  for (const system of ["flat-wiki", "Tiered", ""]) {
    assert.equal(
      run({ KIT_MEMORY_BACKEND: "layer", KIT_MEMORY_SYSTEM: system })[0],
      "argv: mcp --system flat-wiki --http 127.0.0.1:7341 --harness flue",
    );
  }
});

test("serves no memory when tiered rides without the layer", () => {
  assert.equal(
    run({ KIT_MEMORY_SYSTEM: "tiered" })[0],
    "argv: mcp --system none --http 127.0.0.1:7341 --harness flue",
  );
});

test("never puts the token in argv", () => {
  const { stdout } = runRaw({ KIT_MEMORY_BACKEND: "layer", GITLAB_TOKEN: "role-pat" });
  assert.ok(!stdout.split("\n")[0].includes("role-pat"));
});
