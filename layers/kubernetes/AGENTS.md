# kubernetes
Provides `kubectl`, `helm`, `kustomize` and `k9s`. Load `KUBECONFIG_CONTENT` with `eval "$(bash ~/bin/kit-kubeconfig-setup)"`. kubectl ignores `KUBE_NAMESPACE`: pass `-n "$KUBE_NAMESPACE"`.
