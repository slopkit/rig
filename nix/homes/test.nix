# End-to-end NixOS VM test of personal homes on a runtime that is root, as the
# hosted one is: users, networks and mounts only exist there.
#
# Two tenants and the administrator log in as `t3` with a key of their own and
# land in the `t3-env` agent. For each home:
#
# - `~/sessions` shows the workdirs of exactly the sessions its token reaches,
#   and the API lists and deletes the same ones. The administrator's home
#   reaches the tenants in RIG_ADMIN_HOME_TENANTS only;
# - a session created or deleted meanwhile appears in and leaves a process that
#   already runs;
# - each side sees the other's files as its own, set-id bits do nothing, and
#   the home cannot take the mount away;
# - a revoked token empties the view;
# - git in ~/sessions runs a session's programs without the owner's access
#   (layers/t3-env/test-git.sh);
# - the layer's service runs, runs again after it ends, and comes back with the
#   runtime.
#
# The VM has no network. Its agents come from a workspace cut down to them,
# as in nix/rig-box/test.nix.
{
  pkgs,
  runtime,
  nixpkgsSrc,
  workspaceSrc,
  agents,
}:
pkgs.testers.runNixOSTest {
  name = "homes";

  nodes.runner =
    { lib, config, ... }:
    {
      virtualisation = {
        memorySize = 4096;
        cores = 4;
        diskSize = 8192;
      };
      security.allowUserNamespaces = true;
      nix.settings = {
        experimental-features = [
          "nix-command"
          "flakes"
        ];
        substituters = lib.mkForce [ ];
        flake-registry = "";
      };
      system.extraDependencies = [
        nixpkgsSrc
        workspaceSrc
      ]
      ++ agents;
      environment.systemPackages = [
        pkgs.curl
        pkgs.jq
        pkgs.git
      ];
      systemd.services.rig-runtime = {
        wantedBy = [ "multi-user.target" ];
        after = [ "nix-daemon.socket" ];
        path = [
          pkgs.bubblewrap
          pkgs.git
          pkgs.coreutils
          pkgs.passt
          pkgs.nftables
          config.nix.package
        ];
        environment = {
          HOME = "/root";
          RIG_DATA_DIR = "/data";
          RIG_RUNTIME_PLAIN = "1";
          RIG_RUNTIME_PORT = "7443";
          RIG_RUNTIME_TOKEN = "admin-token-of-the-test";
          RIG_SSH_LISTEN = "127.0.0.1:2222";
          RIG_HOME_LOGINS = "t3=t3-env";
          RIG_ADMIN_HOME_TENANTS = "operator;label:agency";
        };
        preStart = ''
          mkdir -p /data
          if [ ! -d /srv/agents ]; then
            cp -r ${workspaceSrc} /srv/agents
            chmod -R u+w /srv/agents
            cd /srv/agents
            git init -q
            git add -A
            git -c user.name=t -c user.email=t@example.com commit -qm workspace
          fi
        '';
        script = ''
          cd /srv/agents
          exec ${pkgs.lib.getExe runtime}
        '';
      };
    };

  testScript = ''
    import hashlib
    import json
    import shlex

    ADMIN = "admin-token-of-the-test"

    def api(method, path, token, body=None, status=False):
        data = f"-d {shlex.quote(json.dumps(body))} -H 'content-type: application/json'" if body is not None else ""
        out = "-o /dev/null -w '%{http_code}'" if status else "--fail-with-body"
        text = runner.succeed(
            f"curl -s {out} -X {method} -H 'Authorization: Bearer {token}' {data} http://127.0.0.1:7443/v1{path}"
        )
        return text if status or not text else json.loads(text)

    def mint(label):
        return api("POST", "/tokens", ADMIN, {"label": label, "scopes": ["acp", "session:create", "upload"]})["token"]

    def key(name, token):
        runner.succeed(f"ssh-keygen -q -t ed25519 -N ''' -f /root/{name}")
        public = runner.succeed(f"cat /root/{name}.pub").strip()
        api("POST", "/ssh-keys", token, {"key": public, "label": name})

    def session(name, token):
        api("POST", "/sessions", token, {"agent": "echo", "name": name})
        runner.wait_until_succeeds(
            f"curl -sf -H 'Authorization: Bearer {ADMIN}' http://127.0.0.1:7443/v1/sessions/by-name/{name}"
            " | jq -e '.status == \"idle\" or .status == \"running\"'",
            timeout=300,
        )
        return api("GET", f"/sessions/by-name/{name}", ADMIN)["id"]

    def ssh(who, command):
        return (
            "ssh -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR"
            f" -i /root/{who} -p 2222 t3@127.0.0.1 {shlex.quote(command)}"
        )

    def home(who, command):
        return runner.succeed(ssh(who, command))

    def shown(who):
        return home(who, "ls ~/sessions").split()

    def listed(who):
        rows = json.loads(home(who, 'curl -sf -H "Authorization: Bearer $RIG_RUNTIME_TOKEN" "$RIG_RUNTIME_URL/v1/sessions"'))
        return sorted(row["name"] for row in rows["sessions"])

    def workdir(name):
        rows = runner.succeed("find /data/workdirs -maxdepth 2 -name marker-" + name).split()
        assert len(rows) == 1, rows
        return rows[0].rsplit("/", 1)[0]

    runner.wait_for_unit("rig-runtime.service")
    runner.wait_for_open_port(7443)
    runner.wait_for_open_port(2222)
    tokens = {name: mint(name) for name in ["alice", "bob", "agency"]}
    key("alice", tokens["alice"])
    key("bob", tokens["bob"])
    key("admin", ADMIN)

    ids = {}
    with subtest("sessions of two tenants, agency and the operator"):
        for name, token in [
            ("alice-1", tokens["alice"]),
            ("bob-1", tokens["bob"]),
            ("role-1", tokens["agency"]),
            ("op-1", ADMIN),
        ]:
            ids[name] = session(name, token)
            runner.succeed(
                f"ssh -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR"
                f" -i /root/admin -p 2222 {name}@127.0.0.1 'touch marker-{name}; echo from-the-session > file'"
            )

    owns = {"alice": ["alice-1"], "bob": ["bob-1"], "admin": ["op-1", "role-1"]}
    with subtest("each home shows, lists and enters its owner's sessions only"):
        for who, names in owns.items():
            runner.wait_until_succeeds(ssh(who, f"test -e ~/sessions/{names[0]}/file"), timeout=300)
            assert shown(who) == names, (who, shown(who))
            assert listed(who) == names, (who, listed(who))
        delete = 'curl -s -o /dev/null -w "%{http_code}" -X DELETE -H "Authorization: Bearer $RIG_RUNTIME_TOKEN" "$RIG_RUNTIME_URL/v1/sessions/ID"'
        for who, other in [("alice", "bob-1"), ("bob", "alice-1"), ("admin", "alice-1"), ("alice", "op-1")]:
            assert home(who, delete.replace("ID", ids[other])).strip() == "404", (who, other)

    with subtest("nobody takes the name of the administrator's home"):
        taken = "t3-" + hashlib.sha256(b"admin").hexdigest()[:12]
        assert api("GET", f"/sessions/by-name/{taken}", ADMIN)["agent"] == "t3-env"
        for name in [taken, "t3-0123456789ab"]:
            code = api("POST", "/sessions", tokens["alice"], {"agent": "echo", "name": name}, status=True)
            assert int(code) >= 400, (name, code)
        runner.fail(f"curl -sf -H 'Authorization: Bearer {ADMIN}' http://127.0.0.1:7443/v1/sessions/by-name/t3-0123456789ab")

    with subtest("files belong to both sides"):
        disk = workdir("alice-1")
        owner = runner.succeed(f"stat -c %u {disk}").strip()
        assert int(owner) >= 1 << 30, owner
        home("alice", "cd ~/sessions/alice-1 && test \"$(stat -c %u file)\" = \"$(id -u)\" && echo from-the-home > new && mkdir d && grep -q session file")
        assert runner.succeed(f"stat -c %u {disk}/new {disk}/d").split() == [owner, owner]
        runner.succeed(f"cp /run/current-system/sw/bin/id {disk}/id; chown {owner} {disk}/id; chmod 4755 {disk}/id")
        flags = home("alice", "grep sessions/alice-1 /proc/self/mountinfo")
        assert "nosuid" in flags and "nodev" in flags and "idmapped" in flags, flags
        for attack in ["umount ~/sessions/alice-1", "mount -o remount,suid ~/sessions/alice-1", "rmdir ~/sessions/alice-1", "touch ~/sessions/x"]:
            runner.fail(ssh("alice", attack))

    with subtest("git and glab in a session's files run nothing with the owner's access"):
        runner.copy_from_host("${../../layers/t3-env/test-git.sh}", "/root/test-git.sh")
        home("alice", "mkdir -p ~/projects")
        out = runner.succeed(ssh("alice", "bash -s ~/sessions/alice-1") + " < /root/test-git.sh || true")
        assert "FAIL" not in out and out.count("ok   ") > 20, out

    with subtest("the layer's service runs as long as the home is used"):
        status = "cat ~/.t3/rig-view/status"
        runner.wait_until_succeeds(ssh("alice", f"{status} | grep -q '^off: no T3 server runs here'"), timeout=60)
        service = "pgrep -f lib/rig-t3/service.mjs"
        first = home("alice", service).split()
        assert len(first) == 1, first
        home("alice", f"kill {first[0]}")
        runner.wait_until_succeeds(ssh("alice", f"{service} | grep -vqx {first[0]}"), timeout=60)
        # A server that a login of T3 started, as its launcher leaves it. The
        # restart of the runtime below ends it, and the service starts it again.
        home(
            "alice",
            "d=~/.t3/ssh-launch/one; mkdir -p $d; echo managed > $d/managed; echo 3999 > $d/port; echo 999999 > $d/pid;"
            " printf '#!/bin/sh\\ntouch ~/started; sleep 60\\n' > $d/run-t3.sh; chmod +x $d/run-t3.sh",
        )

    with subtest("a running process sees sessions come and go"):
        home("alice", "nohup sh -c 'while :; do ls ~/sessions > ~/seen.tmp; mv ~/seen.tmp ~/seen; sleep 0.2; done' >/dev/null 2>&1 &")
        ids["alice-2"] = session("alice-2", tokens["alice"])
        runner.wait_until_succeeds(ssh("alice", "grep -qx alice-2 ~/seen"), timeout=30)
        runner.fail(ssh("bob", "ls ~/sessions/alice-2"))
        assert home("alice", delete.replace("ID", ids["alice-2"])).strip() == "204"
        runner.wait_until_succeeds(ssh("alice", "! grep -qx alice-2 ~/seen"), timeout=30)
        runner.fail("grep alice-2 /proc/self/mountinfo")
        # The runtime's own mounts, and no other session's process, see views.
        runner.fail(
            "ssh -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR"
            " -i /root/admin -p 2222 op-1@127.0.0.1 'grep -e idmapped -e /home/agent/sessions /proc/self/mountinfo'"
        )

    with subtest("a revoked token takes the view and the open connections with it"):
        runner.succeed("(" + ssh("bob", "echo in > ~/sessions/bob-1/in; sleep 3000") + ") >/dev/null 2>&1 &")
        runner.wait_until_succeeds("pgrep -f 'ssh .*/root/[b]ob '")
        runner.wait_until_succeeds("ls /data/workdirs/*/in")
        jti = [t["id"] for t in api("GET", "/tokens", ADMIN)["tokens"] if t["label"] == "bob"][0]
        before = runner.succeed("grep -c ' /data/views/.*/bob-1 ' /proc/self/mountinfo").strip()
        assert before == "1", before
        api("DELETE", f"/tokens/{jti}", ADMIN)
        runner.wait_until_fails("grep -q ' /data/views/.*/bob-1 ' /proc/self/mountinfo", timeout=60)
        runner.wait_until_fails("pgrep -f 'ssh .*/root/[b]ob '", timeout=20)

    with subtest("a restarted runtime starts with clean views"):
        runner.succeed("systemctl restart rig-runtime")
        runner.wait_for_open_port(2222)
        runner.wait_until_succeeds(ssh("alice", "test -e ~/sessions/alice-1/new"), timeout=120)
        assert runner.succeed("grep -c ' /data/views ' /proc/self/mountinfo").strip() == "1"

    with subtest("and brings a used home's service back without a login"):
        runner.succeed("systemctl stop rig-runtime; find /data/sessions -path '*/home/started' -delete; systemctl start rig-runtime")
        runner.wait_until_succeeds("find /data/sessions -path '*/home/started' | grep -q .", timeout=180)

    with subtest("nothing runs in a home that was stopped or deleted"):
        rows = api("GET", "/sessions", ADMIN)["sessions"]
        jti = [t["id"] for t in api("GET", "/tokens", ADMIN)["tokens"] if t["label"] == "alice"][0]
        name = "t3-" + hashlib.sha256(jti.encode()).hexdigest()[:12]
        alice = [row["id"] for row in rows if row["name"] == name][0]
        uid = runner.succeed(f"stat -c %u /data/sessions/{alice}/home").strip()
        runner.succeed(f"pgrep -u {uid}")
        api("POST", f"/sessions/{alice}/stop", ADMIN)
        runner.wait_until_fails(f"pgrep -u {uid}", timeout=60)
        # Longer than the runtime takes to look after its homes again.
        runner.sleep(15)
        runner.fail(f"pgrep -u {uid}")
        runner.wait_until_succeeds(ssh("alice", "pgrep -f lib/rig-t3/service.mjs"), timeout=120)
        api("DELETE", f"/sessions/{alice}", ADMIN)
        runner.wait_until_fails(f"pgrep -u {uid}", timeout=60)
        runner.sleep(15)
        runner.fail(f"pgrep -u {uid}")
  '';
}
