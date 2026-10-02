{ lib, pkgs, ... }:
{
    description = "Kubernetes CLI tooling: kubectl, helm, kustomize, k9s.";

    packages = [
      pkgs.kubectl
      pkgs.kubernetes-helm
      pkgs.kustomize
      pkgs.k9s
    ];

    secrets = {
      KUBECONFIG_CONTENT = {
        description = "Kubeconfig YAML written to $HOME/.kube/config by bin/kit-kubeconfig-setup";
        required = false;
      };
      KUBE_NAMESPACE = {
        description = "Default namespace for kubectl";
        required = false;
      };
    };

    files."bin/kit-kubeconfig-setup" = {
      source = ./kit-kubeconfig-setup.sh;
      mergeable = false;
    };
    files."AGENTS.md" = {
      source = ./AGENTS.md;
      mergeable = true;
    };

    sandbox = {
      network.allow = [
        { domain = "dl.k8s.io"; }
        { domain = "k8s.io"; }
        { domain = "storage.googleapis.com"; }
        { domain = "registry.k8s.io"; }
        { domain = "get.helm.sh"; }
        { domain = "charts.helm.sh"; }
        { domain = "github.com"; }
        { domain = "*.githubusercontent.com"; }
        { domain = "ghcr.io"; }
      ];
      fs.writeAllow = [ "/workspace" "/home/agent" ];
    };
}
