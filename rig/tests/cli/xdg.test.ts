import { describe, expect, test } from "bun:test";
import { join } from "node:path";
import { defaultCertDir, defaultConfigDir } from "../../src/lib/xdg.ts";

describe("defaultCertDir", () => {
  test("lives under the XDG config dir, not {root}/.rig", () => {
    const prevXdg = process.env.XDG_CONFIG_HOME;
    const prevRig = process.env.RIG_CONFIG_DIR;
    const prevKit = process.env.KIT_CONFIG_DIR;
    process.env.XDG_CONFIG_HOME = "/tmp/xdg-rig-certs";
    delete process.env.RIG_CONFIG_DIR;
    delete process.env.KIT_CONFIG_DIR;
    try {
      expect(defaultConfigDir()).toBe("/tmp/xdg-rig-certs/rig");
      expect(defaultCertDir()).toBe("/tmp/xdg-rig-certs/rig/certs");
      expect(defaultCertDir()).not.toBe(join("/", ".rig", "certs"));
    } finally {
      if (prevXdg === undefined) delete process.env.XDG_CONFIG_HOME;
      else process.env.XDG_CONFIG_HOME = prevXdg;
      if (prevRig === undefined) delete process.env.RIG_CONFIG_DIR;
      else process.env.RIG_CONFIG_DIR = prevRig;
      if (prevKit === undefined) delete process.env.KIT_CONFIG_DIR;
      else process.env.KIT_CONFIG_DIR = prevKit;
    }
  });
});
