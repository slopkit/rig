# Layer: the `decoy` CLI (DNS server and HTTP(S) proxy that answers
# third-party traffic with Rules) and its Handler SDK. Fetched from its GitLab
# repo at a pinned revision; bump decoyRev when decoy changes.
{ lib, pkgs, ... }:
let
  # The head of decoy's stack/packaging branch for now; the coordinator re-pins
  # it to the merged main commit.
  decoyRev = "dd10cf4c3b20247973e96b7d1d33dca81d3f72fa";

  decoySrc = builtins.fetchGit {
    url = "https://gitlab.techtailors.net/slopkit/decoy.git";
    rev = decoyRev;
    ref = "refs/heads/stack/packaging";
  };

  built = pkgs.callPackage "${decoySrc}/nix/package.nix" { };
  # @slopkit/decoy for products that do not install it from npm: link it with
  # `ln -s "$DECOY_SDK" node_modules/@slopkit/decoy`.
  decoySdk = "${built.decoy-sdk}/lib/node_modules/@slopkit/decoy";
in
{
  description = "SlopKit Decoy: the `decoy` CLI, a DNS server and HTTPS proxy that answers third-party traffic with Rules, and the @slopkit/decoy Handler SDK.";

  packages = [ built.decoy ];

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
