# Layer: the `decoy` CLI (DNS server and HTTP(S) proxy that answers
# third-party traffic with Rules) and its Handler SDK. Fetched from its GitLab
# repo at a pinned revision; bump decoyRev when decoy changes.
{ lib, pkgs, ... }:
let
  # The decoy 0.1.0 release (tag 0.1.0 on main).
  decoyRev = "af596a1000d78f0c7448332ee36f1053f772db4e";

  decoySrc = builtins.fetchGit {
    url = "https://gitlab.techtailors.net/slopkit/decoy.git";
    rev = decoyRev;
    ref = "refs/heads/main";
  };

  built = pkgs.callPackage "${decoySrc}/nix/package.nix" { };
  # @slopkit/decoy for products that do not install it from npm: link it with
  # `ln -s "$DECOY_SDK" node_modules/@slopkit/decoy`.
  decoySdk = "${built.decoy-sdk}/lib/node_modules/@slopkit/decoy";

  # The decoy skill: SKILL.md from this layer plus the pinned release's own
  # README and docs, so the reference moves with decoyRev.
  decoySkill = pkgs.runCommand "decoy-skill" { } ''
    mkdir -p "$out/docs"
    cp ${./SKILL.md} "$out/SKILL.md"
    cp ${decoySrc}/README.md ${decoySrc}/CONTEXT.md "$out/"
    cp ${decoySrc}/docs/*.md "$out/docs/"
  '';
in
{
  description = "SlopKit Decoy: the `decoy` CLI, a DNS server and HTTPS proxy that answers third-party traffic with Rules, and the @slopkit/decoy Handler SDK.";

  packages = [ built.decoy ];

  skills = [
    {
      name = "decoy";
      path = "${decoySkill}";
    }
  ];

  secrets = {
    DECOY_SDK = {
      description = "The @slopkit/decoy Handler SDK: link it into node_modules when the product does not install it";
      required = false;
      default = decoySdk;
    };
    DECOY_CONTROL = {
      description = "Decoy control API that \`decoy run\` talks to (default http://127.0.0.1:7411)";
      required = false;
    };
  };

  sandbox = {
    fs.writeAllow = [ "/workspace" "/home/agent" ];
  };

  files."AGENTS.md" = {
    source = ./AGENTS.md;
    mergeable = true;
  };
}
