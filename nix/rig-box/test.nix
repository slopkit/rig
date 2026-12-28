# End-to-end NixOS VM test of services.rig-box with its t3-env add-on, and with it of the T3 box
# design's tracks (agents as models, session lifecycle, tokens and bags):
#
# - the runtime and `t3 serve` run as one user; the administrative token,
#   T3's scoped JWT and runtime.json follow the convention `rig box setup`
#   shares; T3's environment holds the JWT, never the administrative token;
#   `rig` in a shell reaches the box runtime with or without RIG_RUNTIME_URL;
# - T3's settings get the Rig provider (the user's other instances kept,
#   idempotent), and `[acp] agents` lands in the rig config;
# - `rig acp` offers those agents (echo, claude-code, codex) as the `model`
#   option;
# - a T3 thread turn (`t3 thread start --provider rig --model echo
#   --worktree main --wait`) runs echo in exactly one rig session bound to the
#   thread's worktree, owned by T3's token, and `rig shell .` in that worktree
#   enters it with the owner's administrative token and with T3's token;
# - a JWT minted on the box (acp, session:create, agents = [echo], a bag
#   secret) drives a second `rig acp --runtime http://127.0.0.1:7443` client:
#   codex is refused, echo binds, and the session has the bag value in its
#   environment;
# - revoking T3's token archives the thread's session; rerunning
#   rig-box-t3-token mints a replacement that owns it: T3 restarts with it,
#   the thread's next turn resumes and runs in the same session, and
#   `rig shell .` still reaches it.
#
# The VM has no network. The runtime builds agents from a workspace checkout
# (services.rig-box.runtime.workspace): a copy of this repo cut down to the
# echo agent, whose flake.lock pins the same nixpkgs as this flake. Its
# nixpkgs source and the echo agent's outputs are in the VM's store, so the
# runtime's `nix build` finds them valid and builds nothing. claude-code and
# codex are only listed: they would need their harness credentials and a
# network to run a turn.
{
  pkgs,
  rigModule,
  nixpkgsSrc,
  workspaceSrc,
  echoAgent,
  echoRoot,
}:
let
  python = pkgs.python3;
  acpClient = "${python}/bin/python3 -I ${./acp-client.py}";
  procEnv = "${python}/bin/python3 -I ${./proc-env.py}";
  fixtures = pkgs.writeShellScript "rig-box-test-fixtures" ''
    set -euo pipefail
    export PATH=${
      pkgs.lib.makeBinPath [
        pkgs.git
        pkgs.coreutils
      ]
    }
    git config --global user.email box@example.com
    git config --global user.name box
    git config --global init.defaultBranch main

    # The agent workspace the runtime builds from.
    if [ ! -d ~/agents/.git ]; then
      cp -r ${workspaceSrc} ~/agents
      chmod -R u+w ~/agents
      git -C ~/agents init -q
      git -C ~/agents add -A
      git -C ~/agents commit -qm workspace
    fi

    # A project for T3.
    if [ ! -d ~/demo/.git ]; then
      mkdir -p ~/demo
      echo demo > ~/demo/README.md
      git -C ~/demo init -q
      git -C ~/demo add -A
      git -C ~/demo commit -qm demo
    fi

    # The second client's project.
    if [ ! -d ~/client/.git ]; then
      mkdir -p ~/client
      echo client > ~/client/README.md
      git -C ~/client init -q
      git -C ~/client add -A
      git -C ~/client commit -qm client
    fi

    # A settings file the user already had: seeding must keep it.
    mkdir -p ~/.t3/userdata
    chmod 700 ~/.t3 ~/.t3/userdata
    if [ ! -e ~/.t3/userdata/settings.json ]; then
      printf '%s\n' '{"providerInstances": {"mine": {"driver": "acpRegistry", "displayName": "Mine", "config": {"source": "local", "commandPath": "/bin/true"}}}}' \
        > ~/.t3/userdata/settings.json
      chmod 600 ~/.t3/userdata/settings.json
    fi
  '';
in
pkgs.testers.runNixOSTest {
  name = "rig-box";

  nodes.box =
    { lib, ... }:
    {
      imports = [ rigModule ];

      virtualisation = {
        memorySize = 4096;
        cores = 2;
        diskSize = 4096;
      };

      users.users.alice = {
        isNormalUser = true;
        uid = 1000;
      };

      services.rig-box = {
        enable = true;
        user = "alice";
        agents = [
          "echo"
          "claude-code"
          "codex"
        ];
        runtime.workspace = "/home/alice/agents";
        # Fast unbound-session reaping is not under test; keep logs readable.
        runtime.environment.RUST_LOG = "info";
      };

      systemd.services.rig-box-test-fixtures = {
        wantedBy = [ "multi-user.target" ];
        before = [
          "rig-box-runtime.service"
          "rig-box-t3.service"
        ];
        requiredBy = [
          "rig-box-runtime.service"
          "rig-box-t3.service"
        ];
        environment.HOME = "/home/alice";
        serviceConfig = {
          Type = "oneshot";
          RemainAfterExit = true;
          User = "alice";
          Group = "users";
          ExecStart = fixtures;
        };
      };

      # Offline: everything the runtime's `nix build` needs is already here.
      system.extraDependencies = [
        nixpkgsSrc
        workspaceSrc
        echoAgent
        echoRoot
      ];
      nix.settings = {
        substituters = lib.mkForce [ ];
        flake-registry = "";
      };

      environment.systemPackages = [
        pkgs.curl
        pkgs.jq
      ];
    };

  testScript = ''
    import json
    import shlex

    def as_alice(command):
        return box.succeed(f"su - alice -c {shlex.quote(command)}")

    def admin_get(path):
        return json.loads(
            box.succeed(
                "curl -sf -H \"Authorization: Bearer $(cat /home/alice/.config/rig/box-admin-token)\""
                f" http://127.0.0.1:7443{path}"
            )
        )

    def sessions():
        return admin_get("/v1/sessions")["sessions"]

    def t3_env_token():
        pid = box.succeed("systemctl show -p MainPID --value rig-box-t3").strip()
        environ = box.succeed(f"cat /proc/{pid}/environ").split("\0")
        found = [e.split("=", 1)[1] for e in environ if e.startswith("RIG_RUNTIME_TOKEN=")]
        assert len(found) == 1, f"T3 has {len(found)} RIG_RUNTIME_TOKEN entries"
        return found[0]

    def t3_tokens():
        return [
            t for t in admin_get("/v1/tokens")["tokens"]
            if t.get("label") == "t3 on box" and not t.get("revoked")
        ]

    def wait_t3():
        box.wait_for_unit("rig-box-t3.service")
        box.wait_until_succeeds(
            "curl -sf http://127.0.0.1:3773/.well-known/t3/environment", timeout=120
        )

    box.wait_for_unit("rig-box-runtime.service")
    box.wait_for_unit("rig-box-t3.service")
    box.wait_until_succeeds("curl -sf http://127.0.0.1:7443/healthz", timeout=60)
    box.wait_until_succeeds(
        "curl -sf http://127.0.0.1:3773/.well-known/t3/environment", timeout=120
    )

    with subtest("both services run as the box user"):
        for unit in ["rig-box-runtime", "rig-box-t3"]:
            pid = box.succeed(f"systemctl show -p MainPID --value {unit}").strip()
            owner = box.succeed(f"stat -c %U /proc/{pid}").strip()
            assert owner == "alice", f"{unit} runs as {owner}"

    with subtest("T3 settings carry the Rig provider and keep the user's own"):
        settings = json.loads(box.succeed("cat /home/alice/.t3/userdata/settings.json"))
        instances = settings["providerInstances"]
        assert instances["rig"] == {
            "driver": "acpRegistry",
            "displayName": "Rig",
            "config": {
                "source": "local",
                "commandPath": "/run/current-system/sw/bin/rig",
                "commandArgs": ["acp"],
            },
        }, instances["rig"]
        assert instances["mine"]["displayName"] == "Mine", instances

    with subtest("seeding is idempotent"):
        before = box.succeed("sha256sum /home/alice/.t3/userdata/settings.json")
        box.succeed("systemctl restart rig-box-t3.service")
        box.wait_until_succeeds(
            "curl -sf http://127.0.0.1:3773/.well-known/t3/environment", timeout=120
        )
        after = box.succeed("sha256sum /home/alice/.t3/userdata/settings.json")
        assert before == after, (before, after)

    with subtest("the rig config lists the box's agents"):
        agents = box.succeed(
            "${pkgs.python3}/bin/python3 -c "
            + shlex.quote(
                "import tomllib; print(tomllib.load(open('/home/alice/.config/rig/config.toml', 'rb'))['acp']['agents'])"
            )
        ).strip()
        assert agents == "['echo', 'claude-code', 'codex']", agents

    with subtest("the runtime tokens and record follow the box convention"):
        admin = box.succeed("cat /home/alice/.config/rig/box-admin-token")
        assert len(admin) == 64 and all(c in "0123456789abcdef" for c in admin), repr(admin)
        t3_token = box.succeed("cat /home/alice/.config/rig/box-runtime-token")
        assert t3_token.startswith("rigjwt1."), t3_token[:12]
        for name in ["box-admin-token", "box-runtime-token"]:
            mode = box.succeed(f"stat -c %a /home/alice/.config/rig/{name}").strip()
            assert mode == "600", (name, mode)
        # The owner's shell holds the administrative token...
        record = json.loads(box.succeed("cat /home/alice/.config/rig/runtime.json"))
        assert record["url"] == "http://127.0.0.1:7443" and record["token"] == admin, record
        # ...and T3's server the scoped JWT, never the administrative token.
        assert t3_env_token() == t3_token
        assert admin not in box.succeed(
            "cat /proc/$(systemctl show -p MainPID --value rig-box-t3)/environ"
        )
        minted = t3_tokens()
        assert len(minted) == 1, minted
        assert minted[0]["scopes"] == ["acp", "session:create", "upload"], minted
        assert "agents" not in minted[0], minted
        t3_token_id = minted[0]["id"]
        # The oneshot is idempotent: a valid token is kept, T3 restarts with it.
        box.succeed("systemctl restart rig-box-t3-token.service")
        wait_t3()
        assert box.succeed("cat /home/alice/.config/rig/box-runtime-token") == t3_token
        assert len(t3_tokens()) == 1

    with subtest("rig in the user's shell reaches the box runtime"):
        as_alice("rig session list --json")
        # Without RIG_RUNTIME_URL too: runtime.json names the box runtime.
        as_alice("env -u RIG_RUNTIME_URL rig session list --json")
        # Neither started a background runtime of its own.
        runtimes = box.succeed("pgrep -u alice -f 'bin/rig-runtime$'").split()
        assert len(runtimes) == 1, runtimes

    with subtest("rig acp offers the configured agents as the model option"):
        # (a) and (d): the box's [acp] agents, claude-code and codex included
        # (listed, not built: no credentials, no turn).
        report = json.loads(as_alice(
            "${acpClient} /home/alice/client -- rig acp"
        ))
        assert report["models"][:3] == ["echo", "claude-code", "codex"], report

    as_alice("t3 project add /home/alice/demo")

    with subtest("a T3 thread turn runs the echo agent in a rig session on its worktree"):
        # T3 probes the provider at startup; the picker lists the box's
        # agents once the probe finished.
        out = box.wait_until_succeeds(
            "su - alice -c 't3 thread start /home/alice/demo hello"
            " --provider rig --model echo --worktree main --wait --json'",
            timeout=300,
        )
        print(out)
        turn = json.loads(out)
        assert turn["status"] == "completed" and turn["reply"], turn
        thread_id = turn.get("threadId") or turn.get("thread", {}).get("id")
        assert thread_id, turn
        bound = [s for s in sessions() if s.get("agent") == "echo"]
        print(json.dumps(bound, indent=2))
        assert len(bound) == 1, bound
        thread_session = bound[0]
        workdir = thread_session["workdir"]
        worktree = workdir["path"]
        # The thread's worktree, bound in place: same path on the host and
        # in the sandbox, no copy.
        assert workdir["kind"] == "host", workdir
        assert worktree.startswith("/home/alice/.t3/worktrees/demo/"), worktree
        assert thread_session["fs"]["guestWorkdir"] == worktree, thread_session["fs"]
        # T3's token created it, so the JWT's ownership rules apply.
        assert thread_session.get("tokenJti") == t3_token_id, thread_session
        as_alice(f"git -C {shlex.quote(worktree)} rev-parse --is-inside-work-tree")

    with subtest("rig shell . in the thread's worktree enters that thread's session"):
        # (c)
        out = as_alice(
            f"cd {shlex.quote(worktree)} && rig shell . --script 'echo id=$RIG_SESSION_ID; pwd'"
        )
        print(out)
        assert f"id={thread_session['id']}" in out, out
        assert worktree in out, out
        # A T3 terminal inherits T3's token, which owns the session.
        out = as_alice(
            f"cd {shlex.quote(worktree)} && RIG_RUNTIME_TOKEN={t3_token}"
            " rig shell . --script 'echo id=$RIG_SESSION_ID'"
        )
        assert f"id={thread_session['id']}" in out, out

    with subtest("a JWT client gets its bag and only its agents"):
        # (b) A token minted on the box for a second client: acp and
        # session:create, the echo agent only, a secret in its bag.
        minted = json.loads(as_alice(
            "rig token mint --json --label client --scope acp --scope session:create --agent echo"
        ))
        print(json.dumps({k: v for k, v in minted.items() if k != "token"}))
        jwt = minted["token"]
        token_id = minted["id"]
        as_alice(f"printf box-bag-value | rig token secrets set {token_id} BOX_BAG_SECRET")
        # The client binds echo and prompts it with a script that holds the
        # turn open, so its harness is alive while the test reads its env.
        # A shell does not carry the bag (only the harness and the session's
        # processes do), so the check reads the harness's /proc environ.
        hold = json.dumps({"chunks": [{"message": "bag check"}, {"delay": 45000}]})
        box.succeed(
            "su - alice -c " + shlex.quote(
                f"RIG_RUNTIME_TOKEN={jwt} setsid ${acpClient} /home/alice/client"
                f" --refuse codex --bind echo --prompt {shlex.quote(hold)}"
                " -- rig acp --runtime http://127.0.0.1:7443"
                " >/tmp/client.json 2>/tmp/client.err </dev/null &"
            )
        )
        box.wait_until_succeeds(
            "${procEnv} BOX_BAG_SECRET=box-bag-value | jq -e 'length > 0'",
            timeout=180,
        )
        holders = json.loads(box.succeed("${procEnv} BOX_BAG_SECRET=box-bag-value"))
        print(json.dumps(holders))
        box.wait_until_succeeds("jq -e .stopReason /tmp/client.json", timeout=180)
        report = json.loads(box.succeed("cat /tmp/client.json"))
        print(json.dumps(report))
        # The agents claim filters the picker and the bind.
        assert report["models"][:1] == ["echo"], report
        assert not any(m.startswith(("codex", "claude-code")) for m in report["models"]), report
        assert report["refused"]["codex"], report
        assert report["bound"]["echo"] is True, report
        assert report["stopReason"] == "end_turn", report
        client_id = report["sessionId"]
        # Every process holding the bag runs in the client's session, none in
        # the thread's.
        for holder in holders:
            chain = " ".join(holder["chain"])
            assert client_id in chain, holder
            assert thread_session["id"] not in chain, holder
        record = admin_get(f"/v1/sessions/{client_id}")
        assert record["agent"] == "echo", record

    with subtest("a revoked T3 token is re-minted and keeps T3's threads"):
        # Revoking retires what the token created: the thread's session is
        # stopped and archived, its files stay.
        out = as_alice(f"rig token revoke {t3_token_id}")
        print(out)
        box.fail(
            f"curl -sf -H 'Authorization: Bearer {t3_token}' http://127.0.0.1:7443/v1/tokens"
        )
        record = admin_get(f"/v1/sessions/{thread_session['id']}")
        assert record["status"] == "archived", record["status"]
        box.succeed("systemctl restart rig-box-t3-token.service")
        wait_t3()
        journal = box.succeed("journalctl -u rig-box-t3-token.service -o cat")
        print(journal)
        assert f"replaces token {t3_token_id}" in journal, journal
        new_token = box.succeed("cat /home/alice/.config/rig/box-runtime-token")
        assert new_token.startswith("rigjwt1.") and new_token != t3_token
        box.wait_until_succeeds(
            "tr '\\0' '\\n' < /proc/$(systemctl show -p MainPID --value rig-box-t3)/environ"
            f" | grep -qx RIG_RUNTIME_TOKEN={shlex.quote(new_token)}",
            timeout=60,
        )
        minted = t3_tokens()
        assert len(minted) == 1 and minted[0]["id"] != t3_token_id, minted
        new_id = minted[0]["id"]
        # The replacement owns the archived session; it does not wake it.
        record = admin_get(f"/v1/sessions/{thread_session['id']}")
        assert record.get("tokenJti") == new_id, record
        assert record["status"] == "archived", record["status"]
        # The thread's next turn loads (and so resumes) its session under the
        # new token.
        out = box.wait_until_succeeds(
            f"su - alice -c 't3 thread send {thread_id} again --wait --json'",
            timeout=300,
        )
        print(out)
        turn = json.loads(out)
        assert turn["status"] == "completed" and turn["reply"], turn
        bound = [s for s in sessions() if s.get("agent") == "echo" and s.get("tokenJti") == new_id]
        assert [s["id"] for s in bound] == [thread_session["id"]], bound
        assert bound[0]["status"] != "archived", bound
        out = as_alice(
            f"cd {shlex.quote(worktree)} && RIG_RUNTIME_TOKEN={new_token}"
            " rig shell . --script 'echo id=$RIG_SESSION_ID'"
        )
        assert f"id={thread_session['id']}" in out, out
  '';
}
