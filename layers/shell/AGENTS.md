# Shell layer — bash for attach (+ Python demo).

Contributes `bashInteractive` and `python311` via first-class `packages`.
Materialize unions layer packages into `.agent/packages` and writes `path` in
`.agent/runtime.json`. The runtime attach PTY prepends that `path` and uses
`bash` from it (not host `$SHELL` — nu/fish break `script -c` bootstrap).

When enabled in a devenv that imports this file, `layers/shell/devenv.nix` turns
on `languages.python` for that host shell. Session root still reads `packages`
only — language modules must list binaries on `packages` too.

Do not set `languages.python.version` here. devenv resolves pinned interpreter
versions through the `nixpkgs-python` input, which this repo's `devenv.yaml`
does not declare, so a pin breaks every profile that enables the shell layer.
`languages.python.enable` alone uses the nixpkgs interpreter; pin the exact
interpreter on `packages` (`pkgs.python311`) instead.
