# Shell layer — bash for attach (+ Python demo).

Contributes `bashInteractive` and `python311` via first-class `packages`.
Materialize unions layer packages into `.agent/packages` and writes `path` in
`.agent/runtime.json`. The runtime attach PTY prepends that `path` and uses
`bash` from it (not host `$SHELL` — nu/fish break `script -c` bootstrap).

When enabled, `layers/shell/devenv.nix` turns on `languages.python` for host
devenv profiles. Session root still reads `packages` only — language modules
must list binaries on `packages` too.
