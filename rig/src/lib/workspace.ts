import { existsSync, mkdirSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const EMPTY_WORKSPACE_TEMPLATE = `{
  description = "rig workspace";
  inputs.rig.url = "git+https://gitlab.techtailors.net/slopkit/rig?ref=main";
  inputs.nixpkgs.follows = "rig/nixpkgs";
  outputs = args: args.rig.lib.workspace args;
}
`;

export function createEmptyWorkspace(dir: string): void {
  if (existsSync(dir)) {
    const st = statSync(dir);
    if (!st.isDirectory() || readdirSync(dir).length > 0) {
      throw new Error(`workspace '${dir}' exists and is not empty`);
    }
  }
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, "flake.nix"), EMPTY_WORKSPACE_TEMPLATE);
}
