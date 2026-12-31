# A layer as a product keeps it in its own repository. It uses each part of the
# layer format that layers outside this repository rely on; what is asserted
# about it is in scripts/test-outside-layer.sh.
{
  layers,
  lib,
  pkgs,
  ...
}:
let
  # The product's own source, outside the layer's directory.
  repo = ../../..;
  parrot = pkgs.writeShellScriptBin "parrot" (builtins.readFile (repo + "/src/parrot.sh"));
in
{
  description = "Says back what it is told.";
  # What `rig publish` archives.
  source = repo;
  compose = [ layers.git ];
  packages = [
    parrot
    pkgs.python3
  ];

  skills = [
    {
      name = "parrot";
      path = ./skill;
    }
  ];
  files."AGENTS.md" = {
    source = ./AGENTS.md;
    mergeable = true;
  };

  mcp.parrot = {
    description = "The parrot's tools.";
    command = "parrot";
    args = [ "mcp" ];
    env.PARROT_CAGE = "";
  };
  services.parrot = {
    command = [
      "parrot"
      "serve"
    ];
    env.PARROT_LISTEN = "127.0.0.1:7399";
    ready = {
      tcp = "127.0.0.1:7399";
      timeoutMs = 30000;
    };
  };

  secrets = {
    PARROT_WEBHOOK_SECRET = {
      description = "Secret the parrot's webhooks are signed with";
      required = true;
      secret = true;
    };
    PARROT_SDK = {
      description = "Where the SDK is";
      required = false;
      default = "${parrot}";
    };
  };
  sandbox.network.allow = [ { domain = "parrot.example"; } ];

  triggerProvider = {
    id = "parrot";
    auth = {
      env = "PARROT_WEBHOOK_SECRET";
      header = null;
      hmac = {
        header = "x-parrot-signature";
        algorithm = "sha256";
        prefix = "sha256=";
        message = "{{headers.x-parrot-timestamp}}.{{body}}";
        timestamp = {
          header = "x-parrot-timestamp";
          toleranceSeconds = 300;
        };
      };
    };
    routes = [ { path = "webhooks/parrot"; } ];
    kinds.squawk.dedup.header = "x-parrot-signature";
  };

  # The composed model provider, written to a file the product reads.
  materializeGenerator =
    { models, ... }:
    {
      files."harness/parrot/model.json" = builtins.toJSON {
        inherit (models) default;
        providers = lib.attrNames models.providers;
      };
    };
}
