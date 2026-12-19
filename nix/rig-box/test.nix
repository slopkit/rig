# NixOS VM test of services.rig-box: the runtime and `t3 serve` come up as
# one user, T3's settings get the Rig provider (and keep the user's other
# instances), `[acp] agents` lands in the rig config, and a T3 thread turn
# runs the `echo` agent in a rig session whose workdir is the thread's
# worktree.
#
# The VM has no network. The runtime builds agents from a workspace checkout
# (services.rig-box.runtime.workspace): a copy of this repo cut down to the
# echo agent, whose flake.lock pins the same nixpkgs as this flake. Its
# nixpkgs source and the echo agent's outputs are in the VM's store, so the
# runtime's `nix build` finds them valid and builds nothing.
#
# `agentModels` is whether this checkout's runtime offers agents as ACP
# models (`rig acp` without `--agent`, track M1). Without it T3's Rig
# provider has no models, and the test stops after checking that T3 sees the
# provider.
{
  pkgs,
  rigModule,
  nixpkgsSrc,
  workspaceSrc,
  echoAgent,
  echoRoot,
  agentModels,
}:
let
  fixtures = pkgs.writeShellScript "rig-box-test-fixtures" ''
    set -euo pipefail
    export PATH=${pkgs.lib.makeBinPath [ pkgs.git pkgs.coreutils ]}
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
        agents = [ "echo" ];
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
        assert agents == "['echo']", agents

    with subtest("rig in the user's shell reaches the box runtime"):
        as_alice("rig session list --json")
        # It must not have started a background runtime of its own.
        runtimes = box.succeed("pgrep -u alice -x rig-runtime || pgrep -u alice -f bin/rig-runtime").split()
        assert len(runtimes) == 1, runtimes

    as_alice("t3 project add /home/alice/demo")

    ${
      if agentModels then
        ''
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
              sessions = json.loads(
                  box.succeed(
                      "curl -sf -H \"Authorization: Bearer $(cat /home/alice/.config/rig/box-runtime-token)\""
                      " http://127.0.0.1:7443/v1/sessions"
                  )
              )["sessions"]
              print(json.dumps(sessions, indent=2))
              bound = [s for s in sessions if s.get("agent") == "echo"]
              assert len(bound) == 1, sessions
              workdir = bound[0]["workdir"]
              path = workdir["path"]
              # The thread's worktree, bound in place: same path on the host
              # and in the sandbox, no copy.
              assert workdir["kind"] == "host", workdir
              assert path.startswith("/home/alice/.t3/worktrees/demo/"), path
              assert bound[0]["fs"]["guestWorkdir"] == path, bound[0]["fs"]
              as_alice(f"git -C {shlex.quote(path)} rev-parse --is-inside-work-tree")
        ''
      else
        ''
          with subtest("T3 probes the Rig provider through the box runtime"):
              # T3 starts `rig acp` and its probe's session/new reaches the
              # box runtime. Without agents as models (track M1) that
              # session/new is refused for want of an agent, the provider
              # offers no model, and a thread cannot pick the echo agent.
              box.wait_until_succeeds(
                  "journalctl -u rig-box-runtime --no-pager | grep -q 'method=\"session/new\"'",
                  timeout=120,
              )
        ''
    }
  '';
}
