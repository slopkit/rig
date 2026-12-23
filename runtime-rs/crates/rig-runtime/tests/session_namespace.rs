//! The session sandbox against the real bwrap and the built `rig-runtime` as
//! its helper: no capability, a PID namespace per session that every entry
//! shares and that outlives one entry, and nothing of the runtime or another
//! session in view. Skips on a host without bwrap, bash and coreutils.

use std::path::Path;
use std::process::Command;

use rig_runtime_core::bwrap::{bwrap_enter_args, resolve_bwrap, BwrapOpts};
use rig_runtime_core::session_ns;

fn store_path(marker: &str, relative: &str) -> Option<String> {
    for entry in std::fs::read_dir("/nix/store").ok()?.flatten() {
        if !entry.file_name().to_string_lossy().contains(marker) {
            continue;
        }
        let candidate = entry.path().join(relative);
        if candidate.exists() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

/// A session root with bash and coreutils on `/bin`, and a home and workdir
/// under `<data>/sessions/<id>/`.
struct Fixture {
    _dir: tempfile::TempDir,
    root: String,
    path: String,
    data: std::path::PathBuf,
}

fn fixture() -> Option<Fixture> {
    let bash = store_path("-bash-", "bin/bash")?;
    let coreutils = store_path("-coreutils-", "bin/stty")?;
    let coreutils = Path::new(&coreutils)
        .parent()?
        .to_string_lossy()
        .into_owned();
    let bwrap = resolve_bwrap().ok()?;
    let works = Command::new(&bwrap)
        .args(["--ro-bind", "/", "/", &bash, "-c", "true"])
        .output()
        .ok()?
        .status
        .success();
    if !works {
        return None;
    }
    let dir = tempfile::tempdir().ok()?;
    let root = dir.path().join("root");
    for path in [
        "home/agent",
        "nix/store",
        "tmp",
        "dev",
        "proc",
        "etc",
        "bin",
    ] {
        std::fs::create_dir_all(root.join(path)).ok()?;
    }
    for path in ["etc/resolv.conf", "etc/hosts"] {
        std::fs::write(root.join(path), "").ok()?;
    }
    std::os::unix::fs::symlink(&bash, root.join("bin/bash")).ok()?;
    Some(Fixture {
        data: dir.path().join("data"),
        root: root.to_string_lossy().into_owned(),
        path: format!("{coreutils}:/bin"),
        _dir: dir,
    })
}

impl Fixture {
    fn run(&self, session: &str, script: &str) -> (i32, String, String) {
        let session_dir = self.data.join("sessions").join(session);
        let home = session_dir.join("home");
        let workdir = session_dir.join("workdir");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&workdir).unwrap();
        let argv = bwrap_enter_args(&BwrapOpts {
            root_store_path: self.root.clone(),
            home_dir: home.to_string_lossy().into_owned(),
            workdir_host_path: workdir.to_string_lossy().into_owned(),
            command: vec!["/bin/bash".into(), "-c".into(), script.into()],
            env: vec![("PATH".into(), self.path.clone())],
            session_id: Some(session.to_string()),
            new_session: true,
            ..Default::default()
        })
        .expect("argv");
        let out = Command::new(&argv[0])
            .args(&argv[1..])
            .env("RIG_RUNTIME_TOKEN", "the-administrative-secret")
            .output()
            .expect("run");
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }
}

#[test]
fn a_session_shares_one_pid_namespace_and_sees_nothing_else() {
    let Some(fx) = fixture() else { return };
    session_ns::enable_helper_at(env!("CARGO_BIN_EXE_rig-runtime"));

    // No capability and no way to gain one, PID 1 is the holder, only the
    // session's processes are in view, and none carries the runtime's token.
    let (code, out, err) = fx.run(
        "a",
        r#"while read -r k v; do case $k in CapPrm:|CapEff:|NoNewPrivs:) echo "$k $v";; esac; done < /proc/self/status
           tr '\0' ' ' < /proc/1/cmdline; echo
           n=0; for p in /proc/[0-9]*; do n=$((n+1)); done; echo $n
           t=0; for f in /proc/[0-9]*/environ; do
             while IFS= read -r -d '' l; do [[ $l == RIG_RUNTIME_TOKEN* ]] && t=$((t+1)); done < "$f" 2>/dev/null
           done; echo $t
           nohup sleep 600 >/dev/null 2>&1 </dev/null & echo bg=$!"#,
    );
    assert_eq!(code, 0, "{out}{err}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "CapPrm: 0000000000000000", "{out}");
    assert_eq!(lines[1], "CapEff: 0000000000000000", "{out}");
    assert_eq!(lines[2], "NoNewPrivs: 1", "{out}");
    assert!(lines[3].contains("bwrap"), "PID 1 is the holder: {out}");
    assert!(
        lines[4].parse::<usize>().unwrap() <= 5,
        "only the session's processes: {out}"
    );
    assert_eq!(lines[5], "0", "no runtime token in view: {out}");
    let bg = lines[6].strip_prefix("bg=").expect("bg pid").to_string();
    assert!(session_ns::has_session_namespace("a"));

    // The background process outlived its entry and the next one sees it.
    let (code, out, err) = fx.run(
        "a",
        &format!("kill -0 {bg} && tr '\\0' ' ' < /proc/{bg}/cmdline"),
    );
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.starts_with("sleep"), "{out}");

    // Another session does not.
    let (code, out, _) = fx.run("b", &format!("kill -0 {bg} 2>/dev/null && echo seen; true"));
    assert_eq!(code, 0);
    assert!(!out.contains("seen"), "{out}");

    // Stopping the session ends everything in its namespace.
    session_ns::stop_session_namespace("a");
    assert!(!session_ns::has_session_namespace("a"));
    let (_, out, _) = fx.run(
        "a",
        "for p in /proc/[0-9]*; do tr '\\0' ' ' < $p/cmdline; echo; done 2>/dev/null",
    );
    assert!(
        !out.contains("sleep 600"),
        "the old namespace's processes are gone: {out}"
    );
    session_ns::stop_session_namespace("a");
    session_ns::stop_session_namespace("b");
}
