# kubernetes
Provides `kubectl`, `helm`, `kustomize`, and `k9s`.

`KUBECONFIG_CONTENT` holds the kubeconfig YAML. `bin/kit-kubeconfig-setup`
writes it to `$HOME/.kube/config` and prints `export KUBECONFIG=…` to `eval`.
Set `KUBE_NAMESPACE` for a default namespace. Both secrets are optional; with
none set, point `KUBECONFIG` at a file in the workdir instead.
