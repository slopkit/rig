{ lib, pkgs, ... }:
{
    description = "Secret management CLIs: sops, age, vals.";

    packages = [
      pkgs.sops
      pkgs.age
      pkgs.vals
    ];

    secrets = {
      SOPS_AGE_KEY = {
        description = "age private key content for sops (SOPS_AGE_KEY)";
        required = false;
      };
      SOPS_AGE_KEY_FILE = {
        description = "Path to an age private key file for sops (SOPS_AGE_KEY_FILE)";
        required = false;
      };
    };

    files."AGENTS.md" = {
      source = ./AGENTS.md;
      mergeable = true;
    };
}
