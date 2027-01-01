# Layer submodule — one composable agent capability pack.
{ lib }:
{ ... }:
{
  options = {
    description = lib.mkOption {
      type = lib.types.str;
      default = "";
      description = "Human-readable description of this layer.";
    };

    image = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      description = "Canonical published image (host/name:tag), if any.";
    };

    publish = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Include this layer in catalog-wide publishing (`rig publish --all`).
        Set false for a layer the pipeline's machines cannot build. `--all`
        then leaves the layer out and leaves out every agent that composes it,
        because an agent root merges its layers' packages and would build this
        one anyway. A layer that composes it still publishes: a layer root
        carries only its own packages. `rig publish <ref>` still works by name
        for any of them.
      '';
    };

    tty = lib.mkOption {
      type = lib.types.nullOr (lib.types.submodule (import ./tty.nix { inherit lib; }));
      default = null;
      description = ''
        The harness's interactive terminal (`rig attach`). Later compose
        entries win. Without one, attach follows the transcript read-only.
      '';
    };

    home = lib.mkOption {
      type = lib.types.nullOr (lib.types.submodule (import ./home.nix { inherit lib; }));
      default = null;
      description = ''
        What the runtime does for a session of this agent as its owner's
        personal home. It takes effect only on a runner whose operator opened
        the agent to logins. Later compose entries win.
      '';
    };

    contextEnv = lib.mkOption {
      type = lib.types.attrsOf lib.types.str;
      default = { };
      description = ''
        Env vars set from the session `context.json`: env name → dotted JSON
        path (e.g. `CI_PROJECT_ID = "projectId"`). The runtime owns no key
        names; the layer that needs them declares them.
      '';
    };

    source = lib.mkOption {
      type = lib.types.nullOr (lib.types.either lib.types.path lib.types.str);
      default = null;
      description = ''
        This layer's own source directory. `rig publish` archives it as a
        layer flake. A layer read from a workspace or flake input has it
        injected; a standalone layer declares it (`source = ./.`). No
        consumer enumerates sibling layers.
      '';
    };

    compose = lib.mkOption {
      type = lib.types.listOf lib.types.anything;
      default = [ ];
      description = "Layer modules composed before this layer.";
    };

    skills = lib.mkOption {
      type = lib.types.listOf (lib.types.submodule (import ./skill.nix));
      default = [ ];
      description = "Native skills contributed by this layer. Collected onto the agent; harness modules and vendor layers such as opencode install them in tool-native paths.";
    };

    models = lib.mkOption {
      type = lib.types.submodule (import ./model.nix);
      default = { };
      description = "Portable model/provider declarations. Harness modules and vendor layers such as opencode generate their own config from the collected models.";
    };

    mcp = lib.mkOption {
      type = lib.types.attrsOf (
        lib.types.submodule (
          { ... }: {
            options = {
              command = lib.mkOption {
                type = lib.types.str;
                description = "Executable that speaks MCP over stdio.";
              };
              args = lib.mkOption {
                type = lib.types.listOf lib.types.str;
                default = [ ];
              };
              secretsScope = lib.mkOption {
                type = lib.types.nullOr lib.types.str;
                default = null;
              };
              env = lib.mkOption {
                type = lib.types.attrsOf lib.types.str;
                default = { };
              };
              description = lib.mkOption {
                type = lib.types.str;
                default = "";
              };
            };
          }
        )
      );
      default = { };
    };

    services = lib.mkOption {
      type = lib.types.attrsOf (lib.types.submodule (import ./service.nix { inherit lib; }));
      default = { };
      description = "Session services this layer contributes. Collected like mcp. Same-name services merge: env is unioned (later keys win); command/ready/work/turns take the later non-null value.";
    };

    skillLinks = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      description = "Relative destinations under the agent root that should symlink to skills/.";
    };

    secrets = lib.mkOption {
      type = lib.types.attrsOf (
        lib.types.submodule {
          options = {
            description = lib.mkOption {
              type = lib.types.str;
              description = "Human-readable purpose of this secret.";
            };
            required = lib.mkOption {
              type = lib.types.bool;
              default = false;
              description = "Required on the layer default profile.";
            };
            default = lib.mkOption {
              type = lib.types.nullOr lib.types.str;
              default = null;
              description = "Optional default value (non-secret config such as a host).";
            };
            secret = lib.mkOption {
              type = lib.types.bool;
              default = false;
              description = "When the secret-guard layer is composed, fake this value in unprivileged processes. Layers should only set true when secret-guard is in layerModules.";
            };
            file = lib.mkOption {
              type = lib.types.nullOr (lib.types.strMatching "[^/].*");
              default = null;
              example = ".codex/auth.json";
              description = "Deliver this secret as a file at this path under the session home instead of an env var. The runtime writes the winning value (runner secrets < token bag < create-time env) at every start and resume; a tool may refresh the file, and a refreshed file is not written back.";
            };
            mode = lib.mkOption {
              type = lib.types.strMatching "0?[0-7]{3}";
              default = "0600";
              description = "Permission bits of a file secret.";
            };
          };
        }
      );
      default = { };
      description = "SecretSpec catalog for this layer. Materialize generates TOML for the SecretSpec SDK.";
    };

    privileged = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      description = "Process ids (`harness:`/`service:`) that get real secret env. Only `agent.layers.secret-guard.privileged` is consumed; other layers and agents append to it (listOf merge, `lib.mkForce` replaces). Use it only where the LD_PRELOAD wrap cannot carry the fakes (static BoringSSL, Go, rustls).";
    };

    sandbox = {
      network.allow = lib.mkOption {
        type = lib.types.listOf (lib.types.attrsOf lib.types.str);
        default = [ ];
        description = "Egress allows: attrs with domain, ip, or cidr keys. Default deny.";
      };
      network.deny = lib.mkOption {
        type = lib.types.listOf (lib.types.attrsOf lib.types.str);
        default = [ ];
        description = "Egress denies (apply after allows; later layers win on same selector).";
      };
      fs.writeAllow = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        default = [ ];
        description = "Filesystem write allow prefixes/globs. Default deny.";
      };
      fs.writeDeny = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        default = [ ];
        description = "Filesystem write denies (later layers win on same path).";
      };
    };

    files = lib.mkOption {
      type = lib.types.attrsOf (
        lib.types.submodule (
          { ... }: {
            options = {
              source = lib.mkOption {
                type = lib.types.path;
                description = "Source file content path.";
              };
              mergeable = lib.mkOption {
                type = lib.types.bool;
                default = false;
                description = "If true, concatenate with other layers (e.g. AGENTS.md).";
              };
            };
          }
        )
      );
      default = { };
      description = "Files to materialize; non-mergeable path conflicts error unless identical.";
    };

    hooks = lib.mkOption {
      type = lib.types.listOf (
        lib.types.submodule (
          { ... }: {
            options = {
              id = lib.mkOption {
                type = lib.types.str;
                description = "Portable hook id (session.start, tool.before, …).";
              };
              command = lib.mkOption {
                type = lib.types.str;
                description = "Shell command to run for this hook.";
              };
            };
          }
        )
      );
      default = [ ];
      description = "Portable hooks; harness modules and vendor layers such as opencode map supported ids into vendor config.";
    };

    tools = lib.mkOption {
      type = lib.types.attrsOf (
        lib.types.submodule (
          { ... }: {
            options = {
              description = lib.mkOption {
                type = lib.types.str;
                description = "What the tool does (shown to the harness).";
              };
              source = lib.mkOption {
                type = lib.types.path;
                description = "TypeScript implementation: `export default { description, input, execute }`, an OpenCode 2.x tool without `name` (`input` is JSON Schema; `execute(input, context)` returns a string or `{ content }`). No npm imports. Keep this a path (not `toString`) so materialize can `cp` it.";
              };
            };
          }
        )
      );
      default = { };
      description = ''
        Harness tools this layer contributes. Later compose entries win on the
        same name. The attr key is the tool name (e.g. `slack-send-message`).
        Names must match [a-zA-Z0-9_-]+ (OpenAI/DeepSeek function names).
        Do not put `opencode.json` or MCP servers here. The opencode layer
        installs each collected source as `.opencode/tools/<name>.ts` and
        registers it from its generated `.opencode/plugins/kit-tools.ts`.
      '';
    };

    disableNativeTools = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = "If true, deny built-in harness tools and allow only collected layer tools. Later compose entries (or the agent) may set this.";
    };

    conversation = lib.mkOption {
      type = lib.types.submodule (import ./conversation.nix);
      default = { };
      description = "What the harness does around a conversation. A later compose entry's set value wins, then the agent's.";
    };

    chatModules = lib.mkOption {
      type = lib.types.listOf lib.types.path;
      default = [ ];
      description = "JSX or TSX modules that draw this layer's tool calls on the session page: each imports `registerTool` and its parts from `@slopkit/chat/cards` and registers its cards. They run in the page of a session, with the viewer's login, so the runtime loads them only from an image it pulled from a registry in `RIG_TRUSTED_REGISTRIES`; elsewhere the calls show as plain rows.";
    };

    materializeGenerator = lib.mkOption {
      type = lib.types.nullOr lib.types.raw;
      default = null;
      internal = true;
      description = ''
        Self-contained Nix generator for vendor files derived from composed
        capabilities. May return `files`, `sourceFiles`, `skillLinks`, `links`
        (store symlinks), `copies` (store trees recorded in `copies.json`
        and reflink-copied into `$HOME` on session create), and `initCapture`
        (home-relative paths snapshotted after session services become ready
        during materialize).
      '';
    };

    triggerProvider = lib.mkOption {
      type = lib.types.nullOr (lib.types.submodule (import ./trigger-provider.nix));
      default = null;
      description = "Vendor webhook ingress: auth, kinds, routes. Null if this layer is not a provider.";
    };

    triggers = lib.mkOption {
      type = lib.types.attrsOf (lib.types.submodule (import ./trigger.nix));
      default = { };
      description = "Triggers this layer contributes. Later compose entries win on the same name.";
    };

    packages = lib.mkOption {
      type = lib.types.listOf lib.types.package;
      default = [ ];
      description = ''
        Nix packages contributed by this layer. Used for:
        - devenv PATH when the layer is enabled
        - session root (`session-root.nix`): unioned into the FHS-ish bwrap `/`
        - materialize: unioned into `.agent/packages` + `runtime.json` `path`
          so `rig attach` PTY gets the same tools (include bashInteractive for
          a store-backed attach shell).
        Collected in modules/agent (not via conditional imports — that causes
        infinite recursion with config-dependent imports).

        Language/toolchain modules (e.g. `languages.python`) must also list
        their binaries here until session-root reads devenv-eval `config.packages`.
      '';
    };

    lifecycle.keepPaths = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      description = "Home-relative state files/dirs this layer keeps across recycle (harness history, databases). Unioned across compose.";
    };

    scripts = lib.mkOption {
      type = lib.types.attrsOf (
        lib.types.submodule (
          { ... }: {
            options.exec = lib.mkOption {
              type = lib.types.str;
              description = "Script body for devenv scripts.<name>.exec";
            };
          }
        )
      );
      default = { };
      description = "devenv scripts contributed when this layer is enabled.";
    };

    module = lib.mkOption {
      type = lib.types.deferredModule;
      default = { };
      description = ''
        Escape hatch: extra devenv module. Not auto-imported (would recurse on
        config). Prefer top-level `config = lib.mkIf …` in the layer file.
      '';
    };
  };

  # Layer files contribute devenv options via a sibling `devenv.nix` (or `config`
  # in the layer module when only imported from devenv). Never dynamic imports:
  #
  #   # layers/mylayer/devenv.nix — optional host-devenv helper; root devenv
  #   # does not import layers. Session roots use `packages` only.
  #   { config, lib, ... }:
  #   {
  #     config = lib.mkIf config.agent.layers.mylayer.enable {
  #       languages.python.enable = true;
  #       languages.python.version = "3.11";
  #     };
  #   }
  #
  # Put binaries on `agent.layers.<name>.packages` for session-root / materialize.
  # `lib.eval` imports `default.nix` only (no devenv option schema). Static
  # import if you wire a custom devenv; never `imports = lib.mkIf …` or
  # `imports = config.…`. First-class `packages` / `scripts` are unioned in
  # modules/agent/default.nix.
}
