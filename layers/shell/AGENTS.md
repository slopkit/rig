# Shell layer — bash for `rig shell`.

Contributes `bashInteractive` via first-class `packages`.
Materialize unions layer packages into `.agent/packages` and writes `path` in
`.agent/runtime.json`. The runtime shell PTY prepends that `path` and uses
`bash` from it (not host `$SHELL` — nu/fish break `script -c` bootstrap).

Do not put a CPython on this layer. Agents that need Python list it on their
own `packages`.
