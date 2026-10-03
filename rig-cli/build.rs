use std::path::Path;
use std::process::Command;
use std::{env, fs};

fn json_string_field(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = text.find(&needle)? + needle.len();
    let rest = &text[start..];
    let colon = rest.find(':')?;
    let after = &rest[colon + 1..];
    let q1 = after.find('"')?;
    let after_q = &after[q1 + 1..];
    let q2 = after_q.find('"')?;
    Some(after_q[..q2].to_string())
}

fn git(cwd: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8(out.stdout).ok()?.trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn env_nonempty(key: &str) -> Option<String> {
    env::var(key).ok().filter(|s| !s.is_empty())
}

fn main() {
    for key in [
        "RIG_RELEASE_VERSION",
        "RIG_BUILD_DATE",
        "RIG_BUILD_SHA",
        "CI_COMMIT_SHA",
    ] {
        println!("cargo:rerun-if-env-changed={key}");
    }

    let manifest = env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    // rig-cli/ lives one level below the repo root.
    let root = Path::new(&manifest)
        .parent()
        .expect("repo root")
        .to_path_buf();

    let version_file = root.join("VERSION");
    println!("cargo:rerun-if-changed={}", version_file.display());
    let runtime_pkg = root.join("runtime/package.json");
    println!("cargo:rerun-if-changed={}", runtime_pkg.display());

    let version = env_nonempty("RIG_RELEASE_VERSION")
        .or_else(|| fs::read_to_string(&version_file).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());

    let date = env_nonempty("RIG_BUILD_DATE")
        .or_else(|| git(&root, &["show", "-s", "--format=%cI", "HEAD"]))
        .unwrap_or_else(|| "unknown".to_string());

    let sha = env_nonempty("RIG_BUILD_SHA")
        .or_else(|| env_nonempty("CI_COMMIT_SHA"))
        .or_else(|| git(&root, &["rev-parse", "HEAD"]))
        .unwrap_or_else(|| "dirty".to_string());

    let runtime_version = fs::read_to_string(&runtime_pkg)
        .ok()
        .and_then(|text| json_string_field(&text, "version"))
        .unwrap_or_else(|| "unknown".to_string());

    // Baked at build time so a CI/MR build of the CLI pulls the matching
    // runtime artifact (set by the MR pipeline); empty for local builds, which
    // fall back to the version-keyed release URL.
    println!("cargo:rerun-if-env-changed=RIG_RUNTIME_DOWNLOAD_URL");
    let runtime_download_url = env_nonempty("RIG_RUNTIME_DOWNLOAD_URL").unwrap_or_default();

    println!("cargo:rustc-env=RIG_RELEASE_VERSION={version}");
    println!("cargo:rustc-env=RIG_BUILD_DATE={date}");
    println!("cargo:rustc-env=RIG_BUILD_SHA={sha}");
    println!("cargo:rustc-env=RIG_RUNTIME_VERSION={runtime_version}");
    println!("cargo:rustc-env=RIG_RUNTIME_DOWNLOAD_URL={runtime_download_url}");
}
