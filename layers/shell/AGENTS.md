# Shell layer — bash for attach.

Sets `agent.layers.shell.shell` to a Nix store bash. Materialized as
`.agent/runtime.json` for the supervisor. Prefer this over host `$SHELL`
(nu/fish break `script -c` bootstrap).
