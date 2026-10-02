/** Per-command help. `rig <cmd> --help` prints these; `rig help` prints the full usage. */

export function isHelpFlag(arg: string): boolean {
  return arg === "--help" || arg === "-h";
}

export function isVersionFlag(arg: string): boolean {
  return arg === "--version" || arg === "-V";
}

const COMMAND_HELP: Record<string, string> = {
  pull: `rig pull <image|ref>

Pull a published agent or layer into the local dest store.

  rig pull https://repo.slopkit.dev/agents/agency-tester@latest
  rig pull repo.slopkit.dev/agency-tester:latest
  rig pull agency-tester@latest

Bare name@tag tries https://repo.slopkit.dev, then repositories in
$XDG_CONFIG_HOME/rig/config.toml. Named registry flake refs stay
registry/name@tag (project rig.toml).
`,
  push: `rig push <image> [path]

Publish a local agent or layer to an image repo.

  rig push repo.slopkit.dev/deepwriter:latest
  rig push repo.slopkit.dev/base:latest ./layers/base

Needs a rig workspace (or a path to the agent/layer directory) and
secretspec S3 credentials (scopes.s3).
`,
  repo: `rig repo remove <name|image> [--repo URL] [--dry-run]

Delete a published layer or agent from a registry: its card objects,
flake archive, and catalog entry. Shared NAR cache objects stay.

  rig repo remove secretGuard
  rig repo remove layers/secretGuard
  rig repo remove https://repo.slopkit.dev/layers/secretGuard@latest
  rig repo remove slack-agent --dry-run

Bare names are looked up in the registry catalog; use layers/<name> or
agents/<name> when a name exists as both. Default repo is
https://repo.slopkit.dev (override with --repo). Needs secretspec S3
credentials (scopes.s3).
`,
  publish: `rig publish <image> [--system SYSTEM]
rig publish --all <repo> [--tag TAG]… [--system SYSTEM]

Build NARs and upload to S3 (Bun.S3Client + secretspec s3 scope).
Needs a rig workspace. --system aarch64-linux (or aarch64-darwin)
cross-builds via pkgsCross; it does not run a foreign ELF.
`,
  build: `rig build <agent> [--harness opencode|claude] [--system SYSTEM]

nix build .#agents-<agent> -o .agent
Cross: nix build .#cross.<system>.agents-<agent> -o .agent

Needs a rig workspace (agents/ + layers/, or RIG_ROOT).
Create one with \`rig new workspace\`; add published layers with \`rig add\`.
Use \`rig inspect\` to see the resolved compose list.
`,
  "list-layers": `rig list-layers

List layers from the local flake catalog (rig workspace).
Pulled images: rig layer list
`,
  "list-agents": `rig list-agents

List agents from the local flake catalog (rig workspace).
Pulled images: rig agent list
`,
  inspect: `rig inspect <name|path>

Show layer or agent metadata from a local workspace, a pulled image
card, or an explicit layer/agent path. Lookup checks paths first,
then local catalog names, then pulled image refs. Pulled inspection
does not need a workspace.
`,
  session: `rig session create --agent <name|image> [options]
rig session list|get|suspend|resume <name|id>

Create uses a pulled agent (rig agent list), an image URL, or a local
catalog name. Local runtime starts automatically; no rig workspace needed
for pulled images. --runtime URL targets a remote runtime.

  rig session create --agent agency-tester --workdir-host "$PWD"
`,
  runtime: `rig runtime start [--port N] [--foreground|-f]
rig runtime restart|stop|status
rig runtime login <url> [--name <n>] [--token <t>]
rig runtime switch [name]
rig runtime list

Start the local runtime (TLS + token=dev), or save/switch remote
runtimes. Does not need a rig workspace. Compiled rig re-execs itself
as the server.
`,
  agent: `rig agent list
rig agent remove <name|image> [--force] [--runtime URL]

List or delete pulled agents. Unused layer store paths go too.
`,
  layer: `rig layer list
rig layer remove <name|image> [--force] [--runtime URL]

List or delete pulled layers.
`,
  secrets: `rig secrets <agent>

secretspec check for an agent manifest in the rig workspace.
`,
  attach: `rig attach <name|id> [--runtime URL]

Attach stdin/stdout to the session's agent process over WSS.
HTTP harnesses stream process logs. Disconnect does not stop the agent.
`,
  shell: `rig shell <name|id> [--script 'cmd;…'] [--runtime URL] [--raw-secrets]

Attach to the session shell. The runtime runs bwrap.
--raw-secrets skips secretGuard (real env, no LD_PRELOAD).
`,
  card: `rig card serve [--port N]

Preview repo / agent / layer business cards locally.
Needs a rig workspace.
`,
  version: `rig version
rig --version
rig -V

Print release version, build date, and commit.
`,
  update: `rig update

Download https://rig.slopkit.dev/install.sh and run it with bash.
Same path as first install: latest published CLI binary, NixOS FHS
wrap, nix-portable only if missing.
`,
  new: `rig new workspace [directory]
rig new layer <name>
rig new agent <name>

Create an empty workspace or scaffold a layer/agent module.
Creating a layer or agent outside a workspace initializes the
current empty directory first.
`,
};

export function commandHelp(cmd: string): string | undefined {
  return COMMAND_HELP[cmd];
}
