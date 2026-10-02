{ lib, pkgs, ... }:
{
    description = "Container clients: docker CLI and podman.";

    packages = [
      pkgs.docker-client
      pkgs.podman
    ];

    secrets = {
      DOCKER_AUTH_CONFIG = {
        description = "Docker config.json content with registry auth, written by bin/kit-docker-setup";
        required = false;
      };
    };

    files."bin/kit-docker-setup" = {
      source = ./kit-docker-setup.sh;
      mergeable = false;
    };
    files."AGENTS.md" = {
      source = ./AGENTS.md;
      mergeable = true;
    };

    sandbox = {
      network.allow = [
        { domain = "registry-1.docker.io"; }
        { domain = "auth.docker.io"; }
        { domain = "production.cloudflare.docker.com"; }
        { domain = "registry.k8s.io"; }
        { domain = "quay.io"; }
        { domain = "ghcr.io"; }
        { domain = "gcr.io"; }
        { domain = "podman.io"; }
      ];
      fs.writeAllow = [ "/workspace" "/home/agent" ];
    };
}
