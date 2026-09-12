# Layer: git + OpenSSH; private key supplied as secretspec secret.
{ lib, pkgs, ... }:
{
  agent.layers."git-ssh" = {
    enable = lib.mkDefault false;
    description = "Git with SSH; GIT_SSH_PRIVATE_KEY from secretspec.";
    depends = [ "git" ];
    secrets = {
      GIT_SSH_PRIVATE_KEY = {
        description = "PEM/OpenSSH private key for git over SSH";
        required = true;
      };
    };
    sandbox = {
      network.allow = [
        { domain = "github.com"; }
        { domain = "gitlab.com"; }
      ];
      fs.writeAllow = [ "/workspace" "/tmp/kit-ssh-*" ];
    };
    files."bin/kit-ssh-setup" = {
      source = ./kit-ssh-setup.sh;
      mergeable = false;
    };
    files."AGENTS.md" = {
      source = ./AGENTS.md;
      mergeable = true;
    };
    packages = [ pkgs.gitMinimal pkgs.openssh ];
  };
}
