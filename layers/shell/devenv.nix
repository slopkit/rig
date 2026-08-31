# Devenv-only options for the shell layer (not imported by kit evalKit / agent flakes).
#
# `languages.python.version` is deliberately unset: pinning a version makes
# devenv resolve the interpreter through the `nixpkgs-python` input, which this
# repo's devenv.yaml does not declare. `enable` alone uses the nixpkgs
# interpreter, matching `pkgs.python311` on the layer's `packages`.
{ config, lib, ... }:
{
  config = lib.mkIf config.agent.layers.shell.enable {
    languages.python.enable = true;
  };
}
