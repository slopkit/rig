{ lib, pkgs, ... }:
{
    description = "Node.js, Bun, and JS/TS tooling: node, npm, npx, bun, pnpm, yarn, tsc, eslint, prettier.";

    packages = [
      pkgs.nodejs
      pkgs.bun
      pkgs.pnpm
      pkgs.yarn
      pkgs.typescript
      pkgs.eslint
      pkgs.prettier
    ];

    sandbox = {
      network.allow = [
        { domain = "registry.npmjs.org"; }
        { domain = "registry.yarnpkg.com"; }
        { domain = "nodejs.org"; }
        { domain = "bun.sh"; }
        { domain = "github.com"; }
        { domain = "*.githubusercontent.com"; }
        { domain = "cdn.jsdelivr.net"; }
        { domain = "unpkg.com"; }
      ];
      fs.writeAllow = [ "/workspace" "/home/agent" ];
    };
}
