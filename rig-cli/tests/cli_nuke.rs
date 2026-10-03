use std::path::{Path, PathBuf};

use assert_cmd::Command;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rig-nuke-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn touch(path: &Path) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, b"x").unwrap();
}

/// Disable analytics so the post-command install-id write cannot recreate a
/// removed data dir.
fn user_config(base: &Path) -> PathBuf {
    let path = base.join("user-config.toml");
    std::fs::write(&path, "[analytics]\nenabled = false\n").unwrap();
    path
}

/// Analytics enabled with an unreachable collector: if `nuke` is correctly
/// skipped, no install id is written back into the removed data dir.
fn user_config_enabled(base: &Path) -> PathBuf {
    let path = base.join("user-config-enabled.toml");
    std::fs::write(
        &path,
        "[analytics]\nenabled = true\ningest_url = \"http://127.0.0.1:1\"\nwrite_key = \"test-key\"\n",
    )
    .unwrap();
    path
}

#[test]
fn confirm_removes_isolated_rig_paths_and_prints_each() {
    let base = temp_dir("confirm");
    let home = base.join("home");

    let data = base.join("data");
    let config = base.join("config");
    let xdg_cache = base.join("xdg-cache");
    let cache = xdg_cache.join("rig");
    let bin = base.join("bin");
    let rig_bin = bin.join("rig");
    let nix_bin = bin.join("nix");
    let nix_home = base.join("nix-home");
    let nix_cache = base.join("nix-cache");
    let rig_cache = base.join("rig-cache");
    let np = base.join("np");

    for dir in [
        &data, &config, &cache, &nix_home, &nix_cache, &rig_cache, &np,
    ] {
        std::fs::create_dir_all(dir).unwrap();
    }
    for file in [
        &rig_bin,
        &nix_bin,
        &bin.join("nix-store"),
        &bin.join("nix-build"),
        &bin.join("nix-instantiate"),
    ] {
        touch(file);
    }

    let cfg = user_config(&base);

    let output = Command::cargo_bin("rig")
        .unwrap()
        .args(["nuke", "--confirm"])
        .env("HOME", &home)
        .env("RIG_DATA_DIR", &data)
        .env("RIG_CONFIG_DIR", &config)
        .env("XDG_CACHE_HOME", &xdg_cache)
        .env("RIG_BIN", &rig_bin)
        .env("RIG_NIX_BIN", &nix_bin)
        .env("RIG_NIX_HOME", &nix_home)
        .env("RIG_NIX_CACHE_DIR", &nix_cache)
        .env("RIG_CACHE_DIR", &rig_cache)
        .env("NP_LOCATION", &np)
        .env("RIG_USER_CONFIG", &cfg)
        .env_remove("KIT_DATA_DIR")
        .env_remove("KIT_CONFIG_DIR")
        .env_remove("KIT_CACHE_DIR")
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout.clone()).unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    for path in [
        &data,
        &config,
        &cache,
        &rig_bin,
        &nix_bin,
        &bin.join("nix-store"),
        &bin.join("nix-build"),
        &bin.join("nix-instantiate"),
        &nix_home,
        &nix_cache,
        &rig_cache,
        &np,
    ] {
        assert!(!path.exists(), "expected removed: {}", path.display());
        assert!(
            stdout.contains(&format!("removed {}", path.display())),
            "stdout missing `removed {}`: {stdout:?}",
            path.display()
        );
    }

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn confirm_with_analytics_enabled_leaves_the_data_dir_absent() {
    let base = temp_dir("analytics-enabled");
    let home = base.join("home");
    let data = base.join("data");
    let config = base.join("config");
    let rig_cache = base.join("rig-cache");
    for dir in [&home, &data, &config, &rig_cache] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let cfg = user_config_enabled(&base);

    let output = Command::cargo_bin("rig")
        .unwrap()
        .args(["nuke", "--confirm"])
        .env("HOME", &home)
        .env("RIG_DATA_DIR", &data)
        .env("RIG_CONFIG_DIR", &config)
        .env("RIG_CACHE_DIR", &rig_cache)
        .env("RIG_BIN", base.join("bin/rig"))
        .env("RIG_NIX_BIN", base.join("bin/nix"))
        .env("RIG_NIX_HOME", base.join("nix-home"))
        .env("RIG_NIX_CACHE_DIR", base.join("nix-cache"))
        .env("NP_LOCATION", base.join("np"))
        .env("XDG_CACHE_HOME", base.join("xdg-cache"))
        .env("RIG_USER_CONFIG", &cfg)
        .env_remove("KIT_DATA_DIR")
        .env_remove("KIT_CONFIG_DIR")
        .env_remove("KIT_CACHE_DIR")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !data.exists(),
        "nuke recreated the data dir; analytics ran for a state-destroying command"
    );
    assert!(
        !data.join("analytics-install-id").exists(),
        "nuke wrote an analytics install id back into the removed data dir"
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn without_confirm_errors_and_removes_nothing() {
    let base = temp_dir("no-confirm");
    let data = base.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let cfg = user_config(&base);

    let output = Command::cargo_bin("rig")
        .unwrap()
        .args(["nuke"])
        .env("RIG_DATA_DIR", &data)
        .env("RIG_USER_CONFIG", &cfg)
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("rig nuke requires --confirm"),
        "got: {stderr:?}"
    );
    assert!(data.exists(), "data dir must survive a non-confirmed nuke");

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn refuses_system_paths() {
    let base = temp_dir("system");
    let home = base.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let cfg = user_config(&base);

    let output = Command::cargo_bin("rig")
        .unwrap()
        .args(["nuke", "--confirm"])
        .env("HOME", &home)
        .env("RIG_DATA_DIR", "/nix")
        .env("RIG_CONFIG_DIR", "/usr")
        .env("RIG_CACHE_DIR", "/etc")
        .env("RIG_NIX_BIN", "/nix/store/abc-nix/bin/nix")
        .env("RIG_NIX_HOME", "/nix/var/nix")
        .env("RIG_NIX_CACHE_DIR", "/etc/nix")
        .env("XDG_CACHE_HOME", base.join("xdg"))
        .env("NP_LOCATION", "/usr/local/nix-portable")
        .env("RIG_USER_CONFIG", &cfg)
        .output()
        .unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stdout.contains("nothing to remove"),
        "got: {stdout:?} {stderr:?}"
    );
    assert!(!stdout.contains("removed /nix"), "got: {stdout:?}");
    assert!(!stdout.contains("removed /usr"), "got: {stdout:?}");
    assert!(!stdout.contains("removed /etc"), "got: {stdout:?}");

    let _ = std::fs::remove_dir_all(&base);
}
