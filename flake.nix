{
  description = "SlopKit Rig monorepo";
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  outputs = { nixpkgs, ... }:
    let
      engine = (import ./modules/agent/flake.nix).outputs { self = ./modules/agent; inherit nixpkgs; };
      bundledRig = engine // {
        layers.base = import ./layers/base/default.nix;
      };
      workspace = engine.lib.workspace {
        self = ./.;
        rig = bundledRig;
        inherit nixpkgs;
      };
      # Preserve the cross package contract: workspace.crossPackages uses
      # nixpkgs.pkgsCross for cross-compile outputs, and the CLI resolves
      # these as .#cross.<system>.*.
      crossTargets = {
        aarch64-linux = "aarch64-multiplatform";
        x86_64-linux = "gnu64";
        aarch64-darwin = "aarch64-darwin";
        x86_64-darwin = "x86_64-darwin";
      };
      bundledChecks = system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          catalog = workspace.rig.catalog;
          marketingLayer = workspace.rig.layers."marketing-skills";
          marketingSkillFields = s: {
            inherit (s) name repo skill rev hash;
          };
          expectedMarketingSkills = map (name: {
            inherit name;
            repo = "coreyhaines31/marketingskills";
            skill = name;
            rev = "52e78c716af775e50b80f72025413872aa0b09b5";
            hash = "sha256-BRvCSVklxa6rcq8IwlAZpbAPdPUCBP292KlNfepitaU=";
          }) [
            "product-marketing"
            "copywriting"
            "copy-editing"
            "seo-audit"
            "ai-seo"
            "schema"
            "site-architecture"
            "launch"
          ];
          marketingAgents = lib.filter (
            a: lib.elem "marketing-skills" a.compose
          ) (lib.attrValues catalog.agents);
          openrouterGlm =
            workspace.rig.layers.openrouter.models.providers.openrouter.models."z-ai/glm-5.3:free";
        in {
          bundled-layer-compose = pkgs.runCommand "rig-bundled-layer-compose" { } ''
            test "${workspace.rig.layers.git.name}" = git
            test "${workspace.rig.layers.gitlab.name}" = gitlab
            test "${builtins.concatStringsSep "," workspace.rig.layers.gitlab.compose}" = git
            test "${toString (builtins.length workspace.rig.layers.git.packages)}" -gt 0
            touch "$out"
          '';
          # `rig publish --all` skips the chromium layer (an hour-long source
          # build that needs more disk than the CI runner has) and the agents
          # that compose it. The flag has to survive the catalog export, hence
          # this check.
          bundled-layer-publish-opt-out = pkgs.runCommand "rig-bundled-layer-publish-opt-out" { } ''
            test "${builtins.toJSON catalog.layers.chromium.publish}" = false
            test "${builtins.toJSON catalog.layers.base.publish}" = true
            test "${builtins.toJSON catalog.agents.deepwriter.publish}" = true
            touch "$out"
          '';
          bundled-layer-root = pkgs.runCommand "rig-bundled-layer-root" {
            root = workspace.packages.${system}.layers-shell-root;
          } ''
            test -x "$root/bin/bash"
            touch "$out"
          '';
          bundled-agent-compose = pkgs.runCommand "rig-bundled-agent-compose" { } ''
            test "${builtins.concatStringsSep "," catalog.agents.devops.compose}" = "base,secret-guard,git,gitlab,github"
            test "${builtins.concatStringsSep "," catalog.agents.deepwriter.compose}" = "base,secret-guard,shell,git,git-ssh,unslop,opencode,deepseek"
            test "${catalog.agents.deepwriter.services.opencode.work.kind}" = acp
            test "${builtins.concatStringsSep "," catalog.agents.codex.compose}" = "base,secret-guard,shell,git,codex,node,python,rust,go,forge,unix-tools,build-tools"
            test "${catalog.agents.codex.services.codex.work.kind}" = acp
            touch "$out"
          '';
          # The codex service: credentials written from env, kept when codex
          # refreshed them, and an ACP handshake plus `session/new` against
          # the agent's codex-acp with a fake API key. No network in the
          # sandbox; neither call needs it (`session/new` waits out network
          # timeouts, about 10 s, and lists the models built into codex).
          bundled-codex-layer = pkgs.runCommand "rig-bundled-codex-layer"
            {
              agent = workspace.packages.${system}.agents-codex;
              nativeBuildInputs = [ pkgs.jq ];
            }
            ''
              acp="$agent/harness/codex/acp.sh"
              jq -e '.services.codex.work.kind == "acp" and .services.codex.privileged' "$agent/services.json" >/dev/null
              jq -e '.lifecycle.keepPaths | index("~/.codex")' "$agent/runtime.json" >/dev/null
              jq -e '.tty.command == ["bash", "./harness/codex/tty.sh"]' "$agent/runtime.json" >/dev/null
              test -x "$agent/packages/bin/codex"
              test -x "$agent/packages/bin/codex-acp"

              # Seeding, with a stub in place of codex-acp.
              mkdir stub
              printf '#!%s\nexit 0\n' "$(command -v bash)" > stub/codex-acp
              chmod +x stub/codex-acp
              seed() { PATH="$PWD/stub:$PATH" bash "$acp" </dev/null; }
              export HOME="$PWD/seed"
              auth="$HOME/.codex/auth.json"
              CODEX_AUTH='{"tokens":{"refresh_token":"a"}}' OPENAI_API_KEY=sk-ignored seed
              test "$(cat "$auth")" = '{"tokens":{"refresh_token":"a"}}'
              test "$(stat -c %a "$auth")" = 600
              # codex refreshed the tokens in place: the same env keeps them.
              printf '{"tokens":{"refresh_token":"b"}}' > "$auth"
              CODEX_AUTH='{"tokens":{"refresh_token":"a"}}' seed
              test "$(cat "$auth")" = '{"tokens":{"refresh_token":"b"}}'
              # A new secret replaces them.
              CODEX_AUTH='{"tokens":{"refresh_token":"c"}}' seed
              test "$(cat "$auth")" = '{"tokens":{"refresh_token":"c"}}'
              test -w "$auth"

              # Handshake against the agent's adapter and the codex it runs.
              export HOME="$PWD/home"
              mkdir -p "$HOME/workdir"
              err="$PWD/acp.err"
              coproc ACP { cd "$HOME/workdir" && PATH="$agent/packages/bin:$PATH" OPENAI_API_KEY=sk-fake NO_BROWSER=1 exec bash "$acp" 2>"$err"; }
              # Send a request and print its response, skipping notifications.
              call() {
                printf '%s\n' "$2" >&"''${ACP[1]}"
                while IFS= read -r -t 90 line <&"''${ACP[0]}"; do
                  if jq -e --argjson id "$1" '.id == $id' <<<"$line" >/dev/null 2>&1; then
                    printf '%s\n' "$line"
                    return 0
                  fi
                done
                cat "$err" >&2
                exit 1
              }
              call 1 '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientInfo":{"name":"check","version":"0"}}}' > init.json
              call 2 '{"jsonrpc":"2.0","id":2,"method":"session/new","params":{"cwd":"'"$HOME/workdir"'","mcpServers":[]}}' > new.json
              kill "$ACP_PID" || true
              jq -e '.result.protocolVersion == 1' init.json >/dev/null
              jq -e '.result.agentCapabilities.loadSession == true' init.json >/dev/null
              jq -e '.result.agentInfo.name == "@agentclientprotocol/codex-acp"' init.json >/dev/null
              jq -e '.result.sessionId | length > 0' new.json >/dev/null || { cat new.json "$err" >&2; exit 1; }
              jq -e '.result.models.availableModels | length > 0' new.json >/dev/null
              test "$(cat "$HOME/.codex/auth.json")" = '{"OPENAI_API_KEY":"sk-fake"}'
              touch "$out"
          '';
          bundled-agent-lifecycle = pkgs.runCommand "rig-bundled-agent-lifecycle"
            {
              agent = workspace.packages.${system}.agents-devops;
              deepwriter = workspace.packages.${system}.agents-deepwriter;
              nativeBuildInputs = [ pkgs.jq ];
            }
            ''
              test -f "$agent/runtime.json"
              jq -e '.lifecycle.idleTimeoutMs == 900000' "$agent/runtime.json" >/dev/null
              jq -e '.lifecycle.recycleAfterMs == 82800000 and (.lifecycle | has("retentionMs") | not)' "$agent/runtime.json" >/dev/null
              jq -e '.lifecycle.keepPaths | type == "array"' "$agent/runtime.json" >/dev/null
              # The claude harness contributes its conversation-state paths to
              # every agent; the opencode layer contributes its data dir.
              jq -e '.lifecycle.keepPaths | index(".claude/projects")' "$agent/runtime.json" >/dev/null
              jq -e '.lifecycle.keepPaths | index("~/.local/share/opencode")' "$deepwriter/runtime.json" >/dev/null
              touch "$out"
            '';
          # The opencode layer as the runtime starts it, offline: slack-agent's
          # `harness/opencode/acp.sh` on the agent's package PATH, ACP
          # `initialize`, `session/new` and one `session/prompt` against a fake
          # OpenAI-compatible model on loopback. The model calls the layer
          # tool, so the turn also proves OpenCode loads the generated 2.x
          # plugins. Then the terminal surface forks that conversation.
          bundled-opencode-layer = pkgs.runCommand "rig-bundled-opencode-layer"
            {
              agent = workspace.packages.${system}.agents-slack-agent;
              nativeBuildInputs = [ pkgs.jq pkgs.python3 ];
            }
            ''
              test "${builtins.concatStringsSep "," catalog.agents.slack-agent.compose}" = "base,secret-guard,opencode,deepseek,slack-triggers,slack-mention-reactions,slack-chat"
              jq -e '.services.opencode == { command: ["bash", "./harness/opencode/acp.sh"], env: {}, privileged: true, work: { kind: "acp" } }' "$agent/services.json" >/dev/null
              jq -e '.tty == { command: ["bash", "./harness/opencode/tty.sh"], env: {}, service: "opencode" }' "$agent/runtime.json" >/dev/null
              jq -e '.lifecycle.keepPaths | index("~/.local/share/opencode")' "$agent/runtime.json" >/dev/null
              test -x "$agent/packages/bin/opencode"

              export HOME="$TMPDIR/home"
              mkdir -p "$HOME"
              cp -a "$agent/." "$HOME/"
              chmod -R u+w "$HOME"
              export XDG_CONFIG_HOME="$HOME/.config" XDG_CACHE_HOME="$HOME/.cache" \
                XDG_DATA_HOME="$HOME/.local/share" XDG_STATE_HOME="$HOME/.local/state"
              export PATH="$agent/packages/bin:$PATH" DEEPSEEK_API_KEY=sk-fake
              port=18555
              jq --arg url "http://127.0.0.1:$port/v1" '.providers.deepseek.settings.baseURL = $url' \
                "$HOME/opencode.json" > opencode.json
              cp opencode.json "$HOME/opencode.json"
              cd "$HOME"
              test "$(opencode --version)" = 'opencode v${pkgs.opencode.version}'

              python3 ${./tests/opencode/acp-turn.py} "$port" slack-send-message "$TMPDIR"
              grep -q 'SLACK_BOT_TOKEN is not set' "$TMPDIR/tool-result.txt"

              # `rig attach`: the TUI opens a fork of the recorded conversation
              # on its own private server. A stub stands in for the TUI.
              mkdir "$TMPDIR/stub"
              printf '#!%s\nif [ "$1" = api ]; then exec %s "$@"; fi\nprintf "%%s\\n" "$@" > %s\n' \
                "$(command -v bash)" "$agent/packages/bin/opencode" "$TMPDIR/tty.args" > "$TMPDIR/stub/opencode"
              chmod +x "$TMPDIR/stub/opencode"
              PATH="$TMPDIR/stub:$PATH" bash "$HOME/harness/opencode/tty.sh"
              original="$(jq -r .sessionId "$HOME/acp-session.json")"
              test "$(sed -n 1p "$TMPDIR/tty.args")" = --standalone
              test "$(sed -n 2p "$TMPDIR/tty.args")" = --session
              fork="$(sed -n 3p "$TMPDIR/tty.args")"
              case "$fork" in ses_*) ;; *) cat "$TMPDIR/tty.args" >&2; exit 1 ;; esac
              test "$fork" != "$original"

              # Nothing started OpenCode's background service.
              test ! -e "$HOME/.local/state/opencode/service.json"
              touch "$out"
            '';
          # The claude-code layer as the runtime starts it: the materialized
          # agent's `harness/claude/acp.sh` on the agent's package PATH, then the
          # ACP `initialize` the runtime sends first. A fake token and no
          # network: `initialize` must not need either. `session/new` is left
          # to a real runner; offline it waits about 20 s on network timeouts.
          bundled-claude-code-layer = pkgs.runCommand "rig-bundled-claude-code-layer"
            {
              agent = workspace.packages.${system}.agents-claude-code;
              nativeBuildInputs = [ pkgs.jq ];
            }
            ''
              test "${builtins.concatStringsSep "," catalog.agents.claude-code.compose}" = "base,secret-guard,shell,git,claude-code,node,python,rust,go,forge,unix-tools,build-tools"
              jq -e '.services.claude == { command: ["bash", "./harness/claude/acp.sh"], env: {}, privileged: true, work: { kind: "acp" } }' "$agent/services.json" >/dev/null
              jq -e '.tty == { command: ["bash", "./harness/claude/tty.sh"], env: {}, service: "claude" }' "$agent/runtime.json" >/dev/null
              grep -q '^CLAUDE_CODE_OAUTH_TOKEN = .*required = false' "$agent/secrets/claude-code.secretspec.toml"
              grep -q '^ANTHROPIC_API_KEY = .*required = false' "$agent/secrets/claude-code.secretspec.toml"
              test -x "$agent/packages/bin/claude"
              test -x "$agent/packages/bin/claude-agent-acp"

              export HOME="$TMPDIR/home" PATH="$agent/packages/bin:$PATH"
              mkdir -p "$HOME"
              cd "$HOME"

              # Neither credential: the service refuses to start and says why.
              if env -u CLAUDE_CODE_OAUTH_TOKEN -u ANTHROPIC_API_KEY \
                bash "$agent/harness/claude/acp.sh" </dev/null 2>err; then
                echo "acp.sh started without credentials" >&2; exit 1
              fi
              grep -q CLAUDE_CODE_OAUTH_TOKEN err

              init='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{},"clientInfo":{"name":"rig-runtime","version":"0"}}}'
              {
                printf '%s\n' "$init"
                for _ in $(seq 120); do
                  grep -q '"id":1' out 2>/dev/null && break
                  sleep 0.5
                done
              } | CLAUDE_CODE_OAUTH_TOKEN=fake-token timeout 90 bash "$agent/harness/claude/acp.sh" >out 2>err || true
              if ! grep '"id":1' out | jq -e '.result.protocolVersion == 1 and .result.agentCapabilities.loadSession == true' >/dev/null; then
                cat out err >&2; exit 1
              fi
              touch "$out"
            '';
          bundled-worktrunk-layer =pkgs.runCommand "rig-bundled-worktrunk-layer" { } ''
            test "${workspace.rig.layers.worktrunk.name}" = worktrunk
            test "${builtins.concatStringsSep "," workspace.rig.layers.worktrunk.compose}" = git
            test "${toString (builtins.length workspace.rig.layers.worktrunk.packages)}" -gt 0
            test "${toString (builtins.length workspace.rig.layers.worktrunk.skills)}" = 1
            test "${(builtins.head workspace.rig.layers.worktrunk.skills).name}" = worktrunk
            test "${(builtins.head workspace.rig.layers.worktrunk.skills).repo}" = max-sixty/worktrunk
            test "${(builtins.head workspace.rig.layers.worktrunk.skills).rev}" = v0.74.0
            test "${(builtins.head workspace.rig.layers.worktrunk.skills).skill}" = worktrunk
            touch "$out"
          '';
          bundled-cinetic-layer = pkgs.runCommand "rig-bundled-cinetic-layer" { } ''
            test "${workspace.rig.layers.cinetic.name}" = cinetic
            test "${builtins.concatStringsSep "," workspace.rig.layers.cinetic.compose}" = node
            test "${toString (builtins.length workspace.rig.layers.cinetic.packages)}" -gt 0
            test "${toString (builtins.length workspace.rig.layers.cinetic.skills)}" = 2
            test "${builtins.concatStringsSep "," (map (s: s.name) workspace.rig.layers.cinetic.skills)}" = "cinetic,cinetic-studio"
            test "${builtins.concatStringsSep "," (map (s: s.repo) workspace.rig.layers.cinetic.skills)}" = "Leonxlnx/cinetic,Leonxlnx/cinetic"
            test "${builtins.concatStringsSep "," (map (s: s.rev) workspace.rig.layers.cinetic.skills)}" = "3f7836b6b7b49f09c4b9768d8930b1ca8004164b,3f7836b6b7b49f09c4b9768d8930b1ca8004164b"
            test "${builtins.concatStringsSep "," (map (s: s.skill) workspace.rig.layers.cinetic.skills)}" = "cinetic,cinetic-studio"
            test -n "${workspace.rig.layers.cinetic.secrets.CINETIC_BROWSER.default}"
            test -n "${workspace.rig.layers.cinetic.secrets.CINETIC_NODE_MODULES.default}"
            hosts="${builtins.concatStringsSep "," (map (n: n.domain) workspace.rig.layers.cinetic.sandbox.networkAllow)}"
            test "$hosts" = "assets.mixkit.co,mixkit.co,cdn.coverr.co,coverr.co,isorepublic.com,burst.shopifycdn.com,opengameart.org,kenney.nl,incompetech.com,api.svgl.app,svgl.app,cdn.jsdelivr.net"
            case "$hosts" in *"*"*) echo "wildcard egress host in cinetic: $hosts" >&2; exit 1;; esac
            test "${builtins.concatStringsSep "," catalog.agents.cinetic-demo.compose}" = "base,node,cinetic,opencode,openrouter"
            test "${catalog.agents.cinetic-demo.models.default}" = "openrouter/z-ai/glm-5.3:free"
            test "${catalog.agents.cinetic-demo.models.providers.openrouter.models."z-ai/glm-5.3:free".name}" = "GLM 5.3 (OpenRouter, free)"
            test "${builtins.concatStringsSep "," (lib.filter (n: builtins.elem "cinetic" catalog.agents.${n}.compose) (builtins.attrNames catalog.agents))}" = "cinetic-demo"
            touch "$out"
          '';
          # The last30days layer declares its one pinned skill, the pure-Python
          # engine and setup-complete defaults with no required secret, and an
          # egress list limited to its core lanes. Only its demo composes it.
          bundled-last30days-layer =
            let
              layer = workspace.rig.layers.last30days;
              skill = builtins.head layer.skills;
              hosts = map (n: n.domain) layer.sandbox.networkAllow;
              composers = builtins.filter
                (n: builtins.elem "last30days" catalog.agents.${n}.compose)
                (builtins.attrNames catalog.agents);
            in
            pkgs.runCommand "rig-bundled-last30days-layer" { } ''
              test "${layer.name}" = last30days
              test "${builtins.concatStringsSep "," layer.compose}" = python
              test "${toString (builtins.length layer.packages)}" -gt 0
              test "${toString (builtins.length layer.skills)}" = 1
              test '${builtins.toJSON { inherit (skill) name repo rev hash; skill = skill.skill; }}' \
                = '{"hash":"sha256-Up7fRIAb+ktLF4tcsPBp//4Y4fHpLyFXhIi+jFG/GUw=","name":"last30days","repo":"mvanhorn/last30days-skill","rev":"9e8da8e096b8c15d1e93406d649b7ca80a78f94c","skill":"last30days"}'
              test "${layer.secrets.LAST30DAYS_ENGINE.default}" = python
              test "${builtins.toJSON layer.secrets.LAST30DAYS_ENGINE.required}" = false
              test "${layer.secrets.LAST30DAYS_NO_STAR_PROMPT.default}" = 1
              test "${builtins.toJSON layer.secrets.LAST30DAYS_NO_STAR_PROMPT.required}" = false
              test "${layer.secrets.LAST30DAYS_CONFIG.file}" = .config/last30days/.env
              test "${layer.secrets.LAST30DAYS_CONFIG.mode}" = 0600
              test '${layer.secrets.LAST30DAYS_CONFIG.default}' = 'SETUP_COMPLETE=true'
              test "${builtins.toJSON layer.secrets.LAST30DAYS_CONFIG.required}" = false
              test "${builtins.toJSON (builtins.any (s: s.required) (builtins.attrValues layer.secrets))}" = false
              test '${builtins.toJSON hosts}' = '["hn.algolia.com","hacker-news.firebaseio.com","news.ycombinator.com","www.youtube.com","youtubei.googleapis.com","gamma-api.polymarket.com","www.reddit.com","reddit.com","arctic-shift.photon-reddit.com","html.duckduckgo.com","www.startpage.com","search.brave.com","api.search.brave.com"]'
              for forbidden in api.scrapecreators.com r.jina.ai api.ht-ml.app; do
                case "${builtins.concatStringsSep "," hosts}" in *"$forbidden"*) echo "forbidden host $forbidden in last30days" >&2; exit 1;; esac
              done
              test "${builtins.concatStringsSep "," composers}" = last30days-demo
              test "${builtins.concatStringsSep "," catalog.agents.last30days-demo.compose}" = "base,python,last30days,opencode,openrouter"
              test "${catalog.agents.last30days-demo.models.default}" = "openrouter/z-ai/glm-5.3:free"
              touch "$out"
            '';
          # Ponytail is skills, one AGENTS.md line and command files: it grants
          # nothing, and only its demo composes it. The demo's model is set on
          # the agent, so openrouter's other agents keep theirs. Then OpenCode
          # in the demo's home, offline, offers each command with its command
          # file's description: a skill of the same name would carry its own.
          bundled-ponytail-layer =
            let
              ponytail = workspace.rig.layers.ponytail;
              skillNames = [ "ponytail" "ponytail-review" "ponytail-audit" "ponytail-debt" ];
              composers = builtins.filter
                (n: builtins.elem "ponytail" catalog.agents.${n}.compose)
                (builtins.attrNames catalog.agents);
              onFreeModel = builtins.filter
                (n: catalog.agents.${n}.models.default == "openrouter/z-ai/glm-5.3:free")
                (builtins.attrNames catalog.agents);
            in
            pkgs.runCommand "rig-bundled-ponytail-layer"
              {
                agent = workspace.packages.${system}.agents-ponytail-demo;
                nativeBuildInputs = [ pkgs.jq pkgs.python3 ];
              }
              ''
                test "${builtins.concatStringsSep "," ponytail.compose}" = git
                test '${builtins.toJSON (map (s: s.name) ponytail.skills)}' = '${builtins.toJSON skillNames}'
                test "${builtins.toJSON (builtins.all (s: s.skill == s.name && s.repo == "DietrichGebert/ponytail"
                  && s.rev == "c01848810e995f356b91dfcf5d1d24fa8c5dda67"
                  && s.hash == "sha256-HEOaEVuNmyjMYNSpZwHJxjfgYRbBqvaqqzYOs4zl7g8=") ponytail.skills)}" = true
                test '${builtins.toJSON { inherit (ponytail) packages hooks mcp secrets services tools privileged; }}' \
                  = '{"hooks":[],"mcp":{},"packages":[],"privileged":[],"secrets":{},"services":{},"tools":{}}'
                test '${builtins.toJSON ponytail.sandbox}' = '{"fsWriteAllow":[],"fsWriteDeny":[],"networkAllow":[],"networkDeny":[]}'
                test "${workspace.rig.layers.openrouter.models.providers.openrouter.models."z-ai/glm-5.3:free".name}" = "GLM 5.3 (OpenRouter, free)"
                test "${builtins.concatStringsSep "," composers}" = ponytail-demo
                test "${builtins.concatStringsSep "," onFreeModel}" = cinetic-demo,diagram-design-demo,marketing-skills-demo,pile-demo,ponytail-demo
                test "${builtins.concatStringsSep "," catalog.agents.ponytail-demo.compose}" = "base,git,ponytail,opencode,openrouter,python"
                test "${catalog.agents.wito-opencode.models.default}" = deepseek/deepseek-v4-flash
                jq -e '.model == "openrouter/z-ai/glm-5.3:free"' "$agent/opencode.json" >/dev/null
                test ! -e "$agent/.claude/commands"

                export HOME="$TMPDIR/home"
                mkdir -p "$HOME"
                cp -a "$agent/." "$HOME/"
                chmod -R u+w "$HOME"
                export XDG_CONFIG_HOME="$HOME/.config" XDG_CACHE_HOME="$HOME/.cache" \
                  XDG_DATA_HOME="$HOME/.local/share" XDG_STATE_HOME="$HOME/.local/state"
                export PATH="$agent/packages/bin:$PATH" OPENROUTER_API_KEY=sk-fake
                cd "$HOME"
                python3 -I ${./tests/opencode/acp-commands.py} .opencode/command ${builtins.concatStringsSep " " skillNames}
                touch "$out"
              '';
          # The pile layer's three commands as an image has them, offline: git's
          # password for Pile alone and from the file as it is now, the MCP
          # server that a harness can start before there is a token, and the
          # service that settles a turn at once where there is no Pile. A whole
          # session needs a sandbox: scripts/test-pile-layer.sh.
          bundled-pile-layer = pkgs.runCommand "rig-bundled-pile-layer"
            {
              agent = workspace.packages.${system}.agents-pile-demo;
              nativeBuildInputs = [ pkgs.jq ];
              # As the runtime sets it in a session.
              SSL_CERT_FILE = "${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt";
            }
            ''
              test "${builtins.concatStringsSep "," catalog.agents.pile-demo.compose}" = "base,shell,git,pile,opencode,openrouter"
              jq -e '.services.pile == { command: ["pile-session", "turns"], env: {}, privileged: false, turns: { settleMs: 5000 } }' "$agent/services.json" >/dev/null
              jq -e '.services.opencode | has("turns") | not' "$agent/services.json" >/dev/null
              jq -e '.mcpServers.pile | .command == "pile-session" and .args == ["mcp"]
                and (.env | keys == ["PILE_MCP", "PILE_ORG", "PILE_THREAD", "PILE_TOKEN_FILE", "PILE_URL"])' "$agent/mcp.json" >/dev/null

              export HOME="$TMPDIR/home" PATH="$agent/packages/bin:$PATH"
              mkdir -p "$HOME/.config/git"
              cp "$agent/.config/git/config" "$HOME/.config/git/config"
              cd "$HOME"
              # No Pile: nothing is held up, and git gets no answer.
              test "$(printf '%s\n' '{"event":"turnStarted","turnId":"t1"}' '{"event":"turnEnded","turnId":"t1","stopReason":"end_turn"}' \
                | timeout 10 pile-session turns 2>/dev/null)" = '{"settled":"t1"}'

              export PILE_URL=http://127.0.0.1:9 PILE_ORG=acme PILE_THREAD=t PILE_MCP=http://127.0.0.1:9/mcp/acme PILE_TOKEN_FILE="$HOME/token"
              password() { printf 'url=%s\n' "$1" | GIT_TERMINAL_PROMPT=0 git credential fill 2>/dev/null | sed -n 's/^password=//p'; }
              for token in one two; do
                echo "$token" > token
                test "$(password http://127.0.0.1:9/acme/shop.git)" = "$token"
              done
              test -z "$(password https://example.com/acme/shop.git)"
              rm token

              # A harness starts it with the session, before the first token.
              { printf '%s\n' \
                  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"rig","version":"0"}}}' \
                  '{"jsonrpc":"2.0","id":2,"method":"tools/list"}'; sleep 2; } | timeout 20 pile-session mcp > reply
              jq -se 'any(.id == 1 and .result.capabilities.tools.listChanged) and any(.id == 2 and .result.tools == [])' reply >/dev/null \
                || { cat reply >&2; exit 1; }
              touch "$out"
            '';
          # Diagram-design declares its own Python, one pinned skill, the MCP
          # server from the same tree and the two Google Fonts hosts, and only
          # its demo composes it. Then the MCP entry, run as mcp.json says,
          # answers tools/list, and OpenCode calls it; and the store paths the config text names (the
          # browsers default, the MCP args' tree) are in the closure of the
          # root a remote runtime copies, not only on the build host.
          bundled-diagram-design-layer =
            let
              dd = workspace.rig.layers.diagram-design;
              skill = builtins.head dd.skills;
              server = dd.mcp.diagram-design;
              composers = builtins.filter
                (n: builtins.elem "diagram-design" catalog.agents.${n}.compose)
                (builtins.attrNames catalog.agents);
              root = workspace.packages.${system}.agents-diagram-design-demo-root;
            in
            pkgs.runCommand "rig-bundled-diagram-design-layer"
              {
                agent = workspace.packages.${system}.agents-diagram-design-demo;
                closure = pkgs.closureInfo { rootPaths = [ root ]; };
                nativeBuildInputs = [ pkgs.jq pkgs.python3 ];
              }
              ''
                test "${toString (builtins.length dd.packages)}" -gt 0
                test "${toString (builtins.length dd.skills)}" = 1
                test '${builtins.toJSON { inherit (skill) name repo rev hash; skill = skill.skill; }}' \
                  = '{"hash":"sha256-rWbYda9aQUssgVOplubY/MIyKg6yhypVV5dS2iOspgA=","name":"diagram-design","repo":"cathrynlavery/diagram-design","rev":"aadb0331b392a43329d6bae45f5976e22a519a24","skill":"diagram-design"}'
                test '${builtins.toJSON (builtins.attrNames dd.mcp)}' = '["diagram-design"]'
                case "${builtins.concatStringsSep " " server.args}" in
                  /nix/store/*-source/skills/diagram-design/scripts/mcp_server.py) ;;
                  *) echo "unexpected MCP args: ${builtins.concatStringsSep " " server.args}" >&2; exit 1 ;;
                esac
                test '${builtins.toJSON (builtins.attrNames dd.secrets)}' \
                  = '["PLAYWRIGHT_BROWSERS_PATH","PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS"]'
                test "${builtins.toJSON (builtins.any (s: s.required) (builtins.attrValues dd.secrets))}" = false
                test '${builtins.toJSON dd.sandbox}' \
                  = '{"fsWriteAllow":[],"fsWriteDeny":[],"networkAllow":[{"domain":"fonts.googleapis.com"},{"domain":"fonts.gstatic.com"}],"networkDeny":[]}'
                test "${builtins.concatStringsSep "," composers}" = diagram-design-demo
                test "${builtins.concatStringsSep "," catalog.agents.diagram-design-demo.compose}" = "base,diagram-design,opencode,openrouter"
                test "${catalog.agents.diagram-design-demo.models.default}" = "openrouter/z-ai/glm-5.3:free"

                # tools/list on the declared entry, offline.
                command=$(jq -r '.mcpServers."diagram-design".command' "$agent/mcp.json")
                mapfile -t args < <(jq -r '.mcpServers."diagram-design".args[]' "$agent/mcp.json")
                printf '%s\n' \
                  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"rig","version":"0"}}}' \
                  '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
                  '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' \
                  | timeout 30 env -i HOME="$TMPDIR" "$command" "''${args[@]}" > reply
                jq -c 'select(.id == 2)' reply
                if ! jq -se 'map(select(.id == 2))[0].result.tools
                  | map(.name)
                  | (index("check") != null) and (index("render") != null) and (index("export") != null)' reply >/dev/null; then
                  echo "tools/list did not name check, render and export:" >&2
                  cat reply >&2
                  exit 1
                fi

                # The browsers store the default names, and the tree the MCP
                # args name, ride in the root's closure.
                browsers=$(grep '^PLAYWRIGHT_BROWSERS_PATH = ' "$agent/secrets/diagram-design.secretspec.toml" | head -1 | sed 's/.*default = "\([^"]*\)".*/\1/')
                tree=''${args[0]%/skills/diagram-design/scripts/mcp_server.py}
                for path in "$browsers" "$tree"; do
                  case "$path" in /nix/store/*) ;; *) echo "not a store path: $path" >&2; exit 1 ;; esac
                  grep -qx "$path" "$closure/store-paths" || { echo "$path is not in the root's closure" >&2; exit 1; }
                  echo "in root closure: $path"
                done

                # OpenCode, handed the entry as the runtime hands it over, calls
                # the server's check in a turn.
                export HOME="$TMPDIR/home"
                mkdir -p "$HOME"
                cp -a "$agent/." "$HOME/"
                chmod -R u+w "$HOME"
                export XDG_CONFIG_HOME="$HOME/.config" XDG_CACHE_HOME="$HOME/.cache" \
                  XDG_DATA_HOME="$HOME/.local/share" XDG_STATE_HOME="$HOME/.local/state"
                export PATH="$agent/packages/bin:$PATH" OPENROUTER_API_KEY=sk-fake
                port=18558
                jq --arg url "http://127.0.0.1:$port/v1" '.providers.openrouter.settings.baseURL = $url' \
                  "$agent/opencode.json" > "$HOME/opencode.json"
                cd "$HOME"
                # A server OpenCode also finds in its config would start twice.
                opencode api --standalone GET /api/config > config.json
                jq -e 'length > 0 and ([.[].info.mcp.servers? // empty] == [])' config.json >/dev/null \
                  || { cat config.json >&2; exit 1; }
                python3 -I ${./tests/opencode/acp-mcp.py} "$port" \
                  "$HOME/skills/diagram-design/assets/example-architecture.html" "$(command -v bash)"

                # `rig attach`: the terminal's OpenCode has the server too, on
                # top of the home's config. A stub asks it instead of the TUI.
                mkdir "$TMPDIR/stub"
                printf '#!%s\nexec %s api --standalone GET /api/config\n' \
                  "$(command -v bash)" "$agent/packages/bin/opencode" > "$TMPDIR/stub/opencode"
                chmod +x "$TMPDIR/stub/opencode"
                # A variable the session sets beats the server's own value.
                # What the sandbox itself sets (PATH) does not, and the
                # session's own inline config stays.
                jq '.mcp.servers."diagram-design".environment = {FROM_SESSION: "layer", FROM_LAYER: "layer", PATH: "/layer"}' \
                  "$agent/harness/opencode/tty.json" > "$HOME/harness/opencode/tty.json"
                OPENCODE_CONFIG_CONTENT='{"model":"openrouter/inline"}' FROM_SESSION=session \
                  PATH="$TMPDIR/stub:$PATH" bash "$HOME/harness/opencode/tty.sh" > tty.json
                jq -e '[.[].info.mcp.servers? // empty | ."diagram-design".environment] == [{FROM_LAYER: "layer", PATH: "/layer"}]
                  and any(.[]; .info.model?.model? == "inline")' tty.json >/dev/null \
                  || { cat tty.json >&2; exit 1; }
                jq -e --arg command "$command" --arg arg "''${args[0]}" \
                  '[.[].info.mcp.servers? // empty | ."diagram-design".command] == [[$command, $arg]]' tty.json >/dev/null \
                  || { cat tty.json >&2; exit 1; }
                jq -e 'any(.[]; .info.providers.openrouter? != null)' tty.json >/dev/null
                touch "$out"
              '';
          # The memory-services layer's scripts (the service env and the ask
          # service), the memory layer's composition, and the memory-ask
          # agent: no tool may be allowed, since the agent only answers from
          # the memory dump in its prompt.
          bundled-memory-layer = pkgs.runCommand "rig-bundled-memory-layer"
            {
              src = ./layers/memory-services;
              agent = workspace.packages.${system}.agents-memory-ask;
              nativeBuildInputs = [ pkgs.nodejs_26 pkgs.bash pkgs.jq ];
            }
            ''
              export HOME="$TMPDIR"
              node --test "$src/ask.test.mjs" "$src/service.test.mjs"
              # OpenCode 2.x: ordered rules, last match wins. Deny everything,
              # and allow nothing back.
              jq -e '.permissions[0] == {"action":"*","resource":"*","effect":"deny"}' "$agent/opencode.json" >/dev/null
              jq -e '[.permissions[] | select(.effect != "deny")] | length == 0' "$agent/opencode.json" >/dev/null
              test "${builtins.concatStringsSep "," catalog.agents.memory-ask.compose}" = "base,opencode,deepseek"
              # The services need no harness; `memory` wires them into Flue.
              test "${builtins.concatStringsSep "," workspace.rig.layers.memory-services.compose}" = git
              test "${builtins.concatStringsSep "," workspace.rig.layers.memory.compose}" = "memory-services,flue"
              touch "$out"
            '';
          # `ask` starts in every session: with no token it must come up and offer
          # nothing, or an agent is shown a tool that cannot answer.
          bundled-ask-layer = pkgs.runCommand "rig-bundled-ask-layer"
            {
              nativeBuildInputs = workspace.rig.layers.ask.packages ++ [ pkgs.curl pkgs.jq ];
              env = workspace.rig.layers.ask.services.ask.env // {
                SSL_CERT_FILE = "${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt";
              };
            }
            ''
              export HOME="$TMPDIR"
              ask-service & service=$!
              mcp() {
                curl -fsS --retry 20 --retry-connrefused --retry-delay 1 "http://$ASK_LISTEN/mcp" \
                  -H 'content-type: application/json' -H 'accept: application/json, text/event-stream' \
                  -H 'mcp-protocol-version: 2025-06-18' \
                  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'
              }
              mcp | jq -e '.result.tools == []' >/dev/null
              kill "$service"
              wait "$service"

              SMARTASS_TOKEN=unused SMARTASS_RUNTIME_URL=http://127.0.0.1:1 ask-service & service=$!
              sleep 1
              mcp | jq -e '.result.tools[0].inputSchema.properties.corpus.description | endswith("mem, pot, rig.")' >/dev/null
              kill "$service"
              touch "$out"
            '';
          # The oracle keeps one corpus in its conversation, so a setting that
          # rewrites the prefix, drops the cache early or adds a model call
          # costs money without failing. The offline turns check the requests.
          bundled-oracle-agent = pkgs.runCommand "rig-bundled-oracle-agent"
            {
              agent = workspace.packages.${system}.agents-oracle;
              nativeBuildInputs = [ pkgs.jq pkgs.python3 ];
            }
            ''
              test "${builtins.concatStringsSep "," catalog.agents.oracle.compose}" = "base,opencode,anthropic"
              jq -e '.permissions == [{"action":"*","resource":"*","effect":"deny"}]' "$agent/opencode.json" >/dev/null
              jq -e '.model == "anthropic/claude-haiku-5-5"' "$agent/opencode.json" >/dev/null
              jq -e '.agents == {"build":{"model":"anthropic/claude-haiku-5-5#low"},"title":{"disabled":true}}' "$agent/opencode.json" >/dev/null
              jq -e '.compaction == {"auto":false}' "$agent/opencode.json" >/dev/null
              jq -e '.providers.anthropic.settings.cache.ttl == "1h"' "$agent/opencode.json" >/dev/null
              jq -e '.lifecycle.idleTimeoutMs > 3600000' "$agent/runtime.json" >/dev/null
              grep -q '^ANTHROPIC_API_KEY = .*required = true' "$agent/secrets/anthropic.secretspec.toml"

              export HOME="$TMPDIR/home"
              mkdir -p "$HOME"
              cp -a "$agent/." "$HOME/"
              chmod -R u+w "$HOME"
              mkdir -p "$HOME/workdir"
              export XDG_CONFIG_HOME="$HOME/.config" XDG_CACHE_HOME="$HOME/.cache" \
                XDG_DATA_HOME="$HOME/.local/share" XDG_STATE_HOME="$HOME/.local/state"
              export PATH="$agent/packages/bin:$PATH" ANTHROPIC_API_KEY=sk-fake
              port=18556
              jq --arg url "http://127.0.0.1:$port/v1" '.providers.anthropic.settings.baseURL = $url' \
                "$agent/opencode.json" > "$HOME/opencode.json"
              cd "$HOME"
              python3 ${./tests/opencode/oracle-turns.py} "$port" "$TMPDIR"
              touch "$out"
            '';
          # The moderator's service against a fake model and a fake Heckle,
          # offline: injection, malformed verdicts, the signed callback, its
          # one retry and the origin check.
          bundled-heckle-moderator-agent = pkgs.runCommand "rig-bundled-heckle-moderator-agent"
            {
              agent = workspace.packages.${system}.agents-heckle-moderator;
              nativeBuildInputs = [ pkgs.jq pkgs.python3 ];
            }
            ''
              test "${builtins.concatStringsSep "," catalog.agents.heckle-moderator.compose}" = "base,deepseek,heckle-triggers,heckle-moderator"
              jq -e '.providers.heckle.auth == { env: "HECKLE_WEBHOOK_SECRET", header: null, hmac: {
                header: "x-heckle-signature", algorithm: "sha256", prefix: "sha256=",
                message: "{{headers.x-heckle-timestamp}}.{{body}}",
                timestamp: { header: "x-heckle-timestamp", toleranceSeconds: 300 } } }' "$agent/trigger-providers.json" >/dev/null
              jq -e '.providers.heckle.kinds.comment_held.dedup.header == "x-heckle-signature"' "$agent/trigger-providers.json" >/dev/null
              jq -e '.services == { "heckle-moderator": {
                command: ["python3", "-I", "./harness/heckle-moderator/moderate.py"],
                env: { HECKLE_ORIGIN: "https://heckle.slopkit.dev" }, privileged: false, work: { kind: "acp" } } }' "$agent/services.json" >/dev/null
              jq -e '.mcpServers == {}' "$agent/mcp.json" >/dev/null
              jq -e '.lifecycle | .idleTimeoutMs == 60000 and .recycleAfterMs == 60000 and .retentionMs == 2592000000 and (.persistentHome | not)' "$agent/runtime.json" >/dev/null
              test "$(cat "$agent/triggers/prompts/moderate.md")" = '{{body}}'

              cp -a "$agent" home
              chmod -R u+w home
              port=18557
              jq --arg url "http://127.0.0.1:$port/v1" '.baseURL = $url' \
                "$agent/harness/heckle-moderator/model.json" > model.json
              mv -f model.json home/harness/heckle-moderator/model.json
              cd home
              python3 ${./tests/heckle-moderator/verdicts.py} "$port"
              touch "$out"
            '';
          # Evaluation only: building the layer's browser takes about an hour.
          bundled-hunt-layer = pkgs.runCommand "rig-bundled-hunt-layer" { } ''
            test "${workspace.rig.layers.hunt.name}" = hunt
            test "${builtins.concatStringsSep "," workspace.rig.layers.hunt.compose}" = "node,agent-browser"
            test "${toString (builtins.length workspace.rig.layers.hunt.packages)}" = 2
            # agent-browser writes .mp4 through libx264 and .webm through libvpx.
            ffmpeg="${builtins.elemAt workspace.rig.layers.hunt.packages 1}/bin/ffmpeg"
            "$ffmpeg" -hide_banner -encoders > encoders
            grep -q ' libx264 ' encoders
            grep -q ' libvpx ' encoders
            test "${(builtins.head workspace.rig.layers.hunt.skills).name}" = hunt
            test -f "${(builtins.head workspace.rig.layers.hunt.skills).path}/SKILL.md"
            test -n "${workspace.rig.layers.hunt.secrets.HUNT_SDK.default}"
            touch "$out"
          '';
          bundled-marketing-skills-layer = pkgs.runCommand "rig-bundled-marketing-skills-layer" { } ''
            test "${marketingLayer.name}" = marketing-skills
            test "${builtins.concatStringsSep "," marketingLayer.compose}" = node
            test "${toString (builtins.length marketingLayer.packages)}" = 0
            test "${toString (builtins.length marketingLayer.hooks)}" = 0
            test "${toString (builtins.length (lib.attrNames marketingLayer.mcp))}" = 0
            test "${toString (builtins.length (lib.attrNames marketingLayer.secrets))}" = 0
            test "${toString (builtins.length (lib.attrNames marketingLayer.tools))}" = 0
            test "${toString (builtins.length marketingLayer.sandbox.networkAllow)}" = 0
            test "${toString (builtins.length marketingLayer.sandbox.networkDeny)}" = 0
            test "${toString (builtins.length marketingLayer.skills)}" = 8
            test ${lib.escapeShellArg (builtins.toJSON (map marketingSkillFields marketingLayer.skills))} = ${lib.escapeShellArg (builtins.toJSON expectedMarketingSkills)}

            test "${builtins.concatStringsSep "," catalog.agents.marketing-skills-demo.composeDeclared}" = "marketing-skills,opencode,openrouter"
            test "${builtins.concatStringsSep "," catalog.agents.marketing-skills-demo.compose}" = "base,node,marketing-skills,opencode,openrouter"
            test "${catalog.agents.marketing-skills-demo.models.default}" = "openrouter/z-ai/glm-5.3:free"
            test "${openrouterGlm.name}" = "GLM 5.3 (OpenRouter, free)"
            test "${toString (builtins.length marketingAgents)}" = 1
            test "${(builtins.head marketingAgents).name}" = marketing-skills-demo
            touch "$out"
          '';
          # Evaluation of the pinned decoy and jetlag sources; the packages
          # build in the sandbox (see the layers' pins).
          bundled-decoy-jetlag-layers = pkgs.runCommand "rig-bundled-decoy-jetlag-layers" { } ''
            test "${workspace.rig.layers.decoy.name}" = decoy
            test "${workspace.rig.layers.jetlag.name}" = jetlag
            test "${toString (builtins.length workspace.rig.layers.decoy.packages)}" = 1
            test "${toString (builtins.length workspace.rig.layers.jetlag.packages)}" = 1
            test -f "${builtins.head workspace.rig.layers.decoy.packages}/bin/decoy"
            test -f "${builtins.head workspace.rig.layers.jetlag.packages}/bin/jetlag"
            test -n "${workspace.rig.layers.decoy.secrets.DECOY_SDK.default}"
            test "${builtins.concatStringsSep "," catalog.agents.hunt.compose}" = "base,secret-guard,shell,git,node,chromium,agent-browser,hunt,decoy,jetlag"
            touch "$out"
          '';
          # T3's launch script against the t3-env layer's `t3` stand-in, and the
          # parts of the session view that need no T3.
          t3-env-launcher = pkgs.runCommand "rig-t3-env-launcher" { nativeBuildInputs = [ pkgs.curl pkgs.jq pkgs.nodejs-slim_26 pkgs.procps pkgs.python3 ]; } ''
            cp -r ${./layers/t3-env} t3-env
            bash t3-env/test-t3.sh
            node --test t3-env/test-view.mjs
            touch "$out"
          '';
        };
      lib = nixpkgs.lib;
      linuxSystems = [ "x86_64-linux" "aarch64-linux" ];
      # rig, rig-runtime and T3 Code for a box (nix/rig-box). Only the Rust
      # trees and VERSION go into the rig build, so a docs or layer edit does
      # not rebuild it.
      boxPackages = system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          rigPackages = pkgs.callPackage ./nix/rig.nix {
            version = lib.trim (builtins.readFile ./VERSION);
            src = lib.fileset.toSource {
              root = ./.;
              fileset = lib.fileset.unions [ ./VERSION ./rig-cli ./runtime-rs ./layers/t3-env/box ];
            };
          };
        in {
          rig = rigPackages.rig;
          rig-runtime = rigPackages.runtime;
          t3code = pkgs.callPackage ./layers/t3-env/box/t3code.nix { };
        };
      packages = builtins.mapAttrs
        (system: packages: packages // lib.optionalAttrs (builtins.elem system linuxSystems) (boxPackages system))
        workspace.packages;
      rigBoxModule = import ./nix/rig-box/module.nix { rigPackages = packages; };
      # The box with an add-on beside the runtime: T3 Code.
      rigBoxT3Module = {
        imports = [
          rigBoxModule
          (import ./layers/t3-env/box/module.nix { rigPackages = packages; })
        ];
      };
      # The VM test's agent workspace: this repo cut down to the echo agent.
      # Its echo outputs are the same store paths as this flake's.
      boxTestWorkspace = lib.fileset.toSource {
        root = ./.;
        fileset = lib.fileset.unions [
          ./flake.nix
          ./flake.lock
          ./VERSION
          ./modules
          ./nix
          ./layers/base
          ./layers/echo
          ./agents/echo
        ];
      };
      # The homes test runs the real T3 home beside echo. `rig` in it is built
      # from the Rust trees, so they come along.
      homesTestWorkspace = lib.fileset.toSource {
        root = ./.;
        fileset = lib.fileset.unions [
          ./flake.nix
          ./flake.lock
          ./VERSION
          ./modules
          ./nix
          ./layers/base
          ./layers/echo
          ./layers/fhs-loader
          ./layers/git
          ./layers/node
          ./layers/shell
          ./layers/t3-env
          ./layers/unix-tools
          ./agents/echo
          ./agents/t3-env
          ./rig-cli
          ./runtime-rs
        ];
      };
      boxChecks = {
        x86_64-linux.rig-box = import ./nix/rig-box/test.nix {
          pkgs = nixpkgs.legacyPackages.x86_64-linux;
          rigModule = rigBoxT3Module;
          nixpkgsSrc = nixpkgs.outPath;
          workspaceSrc = boxTestWorkspace;
          echoAgent = packages.x86_64-linux.agents-echo;
          echoRoot = packages.x86_64-linux.agents-echo-root;
        };
        x86_64-linux.homes = import ./nix/homes/test.nix {
          pkgs = nixpkgs.legacyPackages.x86_64-linux;
          runtime = packages.x86_64-linux.rig-runtime;
          nixpkgsSrc = nixpkgs.outPath;
          workspaceSrc = homesTestWorkspace;
          agents = with packages.x86_64-linux; [
            agents-echo
            agents-echo-root
            agents-t3-env
            agents-t3-env-root
          ];
        };
      };
    in {
      lib = engine.lib;
      modules = engine.modules;
      layers = workspace.layers;
      rig = workspace.rig;
      inherit packages;
      nixosModules.rig-box = rigBoxModule;
      nixosModules.rig-box-t3-env = rigBoxT3Module;
      cross = builtins.listToAttrs (map
        (target: {
          name = target;
          value = workspace.crossPackages "x86_64-linux" target;
        })
        (builtins.filter (target: target != "x86_64-linux") (builtins.attrNames crossTargets)));
      checks = builtins.mapAttrs
        (system: checks: checks // bundledChecks system // (boxChecks.${system} or { }))
        engine.checks;
    };
}
