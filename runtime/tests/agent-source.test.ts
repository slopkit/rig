import { describe, expect, test } from "bun:test";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { sessionAgentSource } from "../src/agent-source.ts";

function tempWorkspace(opts: { flake: boolean; git: boolean }): string {
  const root = join(
    tmpdir(),
    `rig-agent-source-${process.pid}-${Math.random().toString(16).slice(2)}`,
  );
  mkdirSync(root, { recursive: true });
  if (opts.flake) writeFileSync(join(root, "flake.nix"), "{ }\n");
  if (opts.git) mkdirSync(join(root, ".git"), { recursive: true });
  return root;
}

describe("sessionAgentSource", () => {
  test("pulls name@latest when the runtime tree has a flake but no git checkout", () => {
    const root = tempWorkspace({ flake: true, git: false });
    try {
      expect(sessionAgentSource("slack-agent", root)).toEqual({
        kind: "image",
        ref: "slack-agent@latest",
      });
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("builds from the catalog in a flake git checkout", () => {
    const root = tempWorkspace({ flake: true, git: true });
    try {
      expect(sessionAgentSource("slack-agent", root)).toEqual({
        kind: "catalog",
        name: "slack-agent",
      });
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("pulls name@latest when there is no workspace flake", () => {
    const root = tempWorkspace({ flake: false, git: false });
    try {
      expect(sessionAgentSource("slack-agent", root)).toEqual({
        kind: "image",
        ref: "slack-agent@latest",
      });
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("passes image refs through", () => {
    const root = tempWorkspace({ flake: true, git: false });
    try {
      const image = "https://repo.slopkit.dev/agents/slack-agent@latest";
      expect(sessionAgentSource(image, root)).toEqual({
        kind: "image",
        ref: image,
      });
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});
