use assert_cmd::Command;
use std::path::{Path, PathBuf};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rig-secrets-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A `rig` invocation hermetic to the temp dir: its own config/data, no
/// inherited `RIG_ROOT`, and a cwd inside the temp dir.
fn rig(dir: &Path) -> Command {
    let mut cmd = Command::cargo_bin("rig").unwrap();
    cmd.env("RIG_CONFIG_DIR", dir.join("config"))
        .env("RIG_DATA_DIR", dir.join("data"))
        .env("RIG_CACHE_DIR", dir.join("cache"))
        .env_remove("RIG_ROOT")
        .env_remove("KIT_ROOT")
        .env_remove("AGENTFILE_ROOT")
        .env_remove("RIG_RUNTIME_URL")
        .env_remove("RIG_RUNTIME_TOKEN")
        .current_dir(dir);
    cmd
}

const AGENT_JSON: &str = r#"{
  "name": "demo",
  "description": "",
  "composeDeclared": ["base", "git"],
  "compose": ["base", "git"],
  "layers": {
    "base": {
      "name": "base",
      "secrets": {
        "DEMO_OPTIONAL": { "description": "", "required": false },
        "DEMO_TOKEN": { "description": "token", "required": true }
      }
    },
    "git": {
      "name": "git",
      "secrets": {
        "DEMO_GITLAB": { "description": "gitlab", "required": true }
      }
    }
  }
}"#;

/// Write a workspace skeleton (`agents/` + `layers/` make `is_kit_root` true),
/// an agent manifest, a `.env`, and a fake `nix` that returns `AGENT_JSON`.
fn workspace(tag: &str) -> (PathBuf, PathBuf) {
    let dir = temp_dir(tag);
    std::fs::create_dir_all(dir.join("agents/demo")).unwrap();
    std::fs::create_dir_all(dir.join("layers")).unwrap();
    std::fs::write(
        dir.join("agents/demo/secretspec.toml"),
        r#"[project]
name = "agent-demo"
revision = "1.0"

[providers]
dotenv = "dotenv://.env"
env = "env://"

[defaults]
providers = ["dotenv", "env"]

[profiles.default]
DEMO_TOKEN = { description = "token", required = true }
DEMO_OPTIONAL = { description = "optional", required = false }
DEMO_GITLAB = { description = "gitlab", required = true }

[profiles.development]
DEMO_TOKEN = { description = "token", required = true }
DEMO_OPTIONAL = { description = "optional", required = false }
DEMO_GITLAB = { description = "gitlab", required = true }
"#,
    )
    .unwrap();
    std::fs::write(dir.join(".env"), "DEMO_TOKEN=from-dotenv\n").unwrap();

    let json_path = dir.join("agent.json");
    std::fs::write(&json_path, AGENT_JSON).unwrap();
    let nix = dir.join("fake-nix");
    std::fs::write(
        &nix,
        format!("#!/usr/bin/env bash\nexec cat '{}'\n", json_path.display()),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&nix).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&nix, perms).unwrap();
    }
    (dir, nix)
}

#[test]
fn check_prints_found_and_missing_with_required_suffix() {
    let (dir, nix) = workspace("rows");
    let assert = rig(&dir)
        .env("NIX", &nix)
        .args(["secrets", "check", "demo"])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert_eq!(
        stdout,
        "secrets demo\n  DEMO_OPTIONAL\tmissing\n  DEMO_TOKEN\tfound required\n  DEMO_GITLAB\tmissing required\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn check_unknown_agent_errors() {
    let (dir, _) = workspace("unknown");
    let nix = dir.join("failing-nix");
    std::fs::write(
        &nix,
        "#!/usr/bin/env bash\necho 'no such attr' >&2\nexit 1\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&nix).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&nix, perms).unwrap();
    }

    let assert = rig(&dir)
        .env("NIX", &nix)
        .args(["secrets", "check", "ghost"])
        .assert()
        .failure()
        .code(1);
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(
        stderr.contains("agent 'ghost' not found (agents/ghost)"),
        "got: {stderr:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn check_requires_a_workspace() {
    let dir = temp_dir("nokit");
    let assert = rig(&dir)
        .args(["secrets", "check", "demo"])
        .assert()
        .failure()
        .code(1);
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(stderr.contains("needs a rig workspace"), "got: {stderr:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
