import { describe, expect, test } from "bun:test";
import {
  formatRigError,
  mapNixFailure,
  type ErrorContext,
} from "../../src/lib/errors.ts";

const layerContext: ErrorContext = {
  command: "rig build",
  target: "agent 'notes'",
  agent: "notes",
  layer: "git",
  availableLayers: ["base", "gitlab"],
};

describe("actionable CLI errors", () => {
  test("explains a missing layer and both remedies", () => {
    const message = mapNixFailure(
      "error: undefined variable 'git'",
      layerContext,
    );
    expect(message).toContain("layer 'git' is not in this workspace");
    expect(message).toContain("rig add git@latest");
    expect(message).toContain("rig new layer git");
    expect(message).toContain("available: base, gitlab");
  });

  test("translates known workspace and registry failures", () => {
    expect(
      formatRigError(new Error("rig add requires a workspace flake.nix in '/tmp/x'")),
    ).toContain("rig new workspace");
    expect(
      formatRigError(new Error("HTTP 404 Not Found: https://repo.test/layers/git@latest")),
    ).toContain("no layer 'git' at repo.test");
    expect(formatRigError(new Error("getaddrinfo ENOTFOUND repo.test"))).toContain(
      "could not reach host repo.test",
    );
    expect(formatRigError(new Error("Package ‘unfree-pkg’ is unfree"))).toContain(
      "unfree package 'unfree-pkg'",
    );
  });

  test("maps lock and system failures without hiding the target", () => {
    expect(
      mapNixFailure("hash mismatch in flake lock for git", {
        ...layerContext,
        command: "rig add",
      }),
    ).toContain("archive does not match the card lock");
    expect(
      mapNixFailure("attribute 'x86_64-linux' missing", {
        command: "rig build",
        target: "agent 'notes'",
      }),
    ).toContain("host system");
  });

  test("does not mislabel unrelated Nix authoring errors as missing layers", () => {
    const message = mapNixFailure("error: undefined variable 'pkgs'", {
      command: "rig build",
      target: "agent 'notes'",
    });
    expect(message).toContain("undefined variable 'pkgs'");
    expect(message).not.toContain("rig add pkgs@latest");
  });

  test("routes known dependency failures through the public formatter", () => {
    expect(
      formatRigError(new Error("layer cycle: gitlab → git")),
    ).toContain("layer cycle: gitlab → git");
    expect(
      formatRigError(new Error("flake input 'git' has no 'layer' output")),
    ).toContain("has no 'layer' output");
    expect(
      formatRigError(new Error("layer 'git' is defined twice (layers/git and input git)")),
    ).toContain("defined twice");
    expect(
      formatRigError(new Error("archive does not match the card lock")),
    ).toContain("archive does not match the card lock");
  });

  test("preserves unknown compiler and linker output", () => {
    const raw = "ld: cannot find -lssl\nclang: error: linker command failed";
    const message = mapNixFailure(raw, layerContext);
    expect(message).toContain("while rig build agent 'notes' (layer 'git'):");
    expect(message).toContain(raw);
    expect(formatRigError(new Error(raw), layerContext)).toContain(
      "while rig build agent 'notes' (layer 'git'):",
    );
  });
});
