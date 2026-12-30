//! Git queries over a session workdir: porcelain status and a working-tree diff
//! against `HEAD` with untracked files listed.
//!
//! The runtime only reads; it never commits. Every command runs `git -C <workdir>`
//! with an explicit argument list (no shell) so a session path cannot inject flags.
//!
//! The repository is the session's, and so is its config: `core.fsmonitor`,
//! filter drivers, `diff.external` and textconv all name programs git runs.
//! So git never runs as the runtime ([`git_output`]): it runs in a bwrap with
//! no network, a cleared environment, every capability dropped and only the
//! store, the host's system dirs and the workdir (read-only) in view. A root
//! runtime first drops to the session's user (the caller passes its
//! [`Identity`], from [`crate::session_ns::session_identity`]), so git reads
//! only what that session could read itself; without one it runs no git.

use std::path::Path;
use std::process::{Command, Output};

use rig_core::core::error::RigError;

use crate::session_ns::Identity;
use serde::Serialize;
use serde_json::{json, Value};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct GitStatusEntry {
    /// The two-column porcelain status code (`XY`), for example `??` or ` M`.
    pub status: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct GitStatus {
    pub branch: Option<String>,
    pub clean: bool,
    pub entries: Vec<GitStatusEntry>,
}

fn run_git(workdir: &Path, user: Option<Identity>, args: &[&str]) -> Result<String, RigError> {
    let output = git_output(workdir, user, args)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(RigError::new(format!(
            "git {args:?} failed: {}",
            stderr.trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Run `git -C <workdir> <args>` sandboxed (see the module docs) and collect
/// its output. Configured programs are switched off on the command line too.
pub fn git_output(
    workdir: &Path,
    user: Option<Identity>,
    args: &[&str],
) -> Result<Output, RigError> {
    let argv = git_argv(workdir, user, args)?;
    Command::new(&argv[0])
        .args(&argv[1..])
        .env_clear()
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| RigError::new(format!("git {args:?} failed to start: {e}")))
}

fn git_argv(
    workdir: &Path,
    user: Option<Identity>,
    args: &[&str],
) -> Result<Vec<String>, RigError> {
    let meta = std::fs::symlink_metadata(workdir)
        .map_err(|e| RigError::new(format!("cannot read {}: {e}", workdir.display())))?;
    if !meta.is_dir() {
        return Err(RigError::new(format!(
            "{} is not a directory",
            workdir.display()
        )));
    }
    if user.is_none() && crate::session_ns::runtime_is_root() {
        return Err(RigError::new(
            "a root runtime runs git only as the session's user",
        ));
    }
    let workdir = workdir.to_string_lossy().into_owned();
    let git = git_binary()?;
    let mut argv = vec![
        crate::bwrap::resolve_bwrap()?,
        "--unshare-all".into(),
        "--die-with-parent".into(),
        "--new-session".into(),
        "--cap-drop".into(),
        "ALL".into(),
        "--clearenv".into(),
    ];
    for dir in ["/nix/store", "/usr", "/bin", "/lib", "/lib64"] {
        argv.extend(["--ro-bind-try".into(), dir.into(), dir.into()]);
    }
    argv.extend([
        "--proc".into(),
        "/proc".into(),
        "--dev".into(),
        "/dev".into(),
        "--tmpfs".into(),
        "/tmp".into(),
        "--ro-bind".into(),
        workdir.clone(),
        workdir.clone(),
        "--setenv".into(),
        "HOME".into(),
        "/tmp".into(),
        "--setenv".into(),
        "LC_ALL".into(),
        "C".into(),
        "--setenv".into(),
        "GIT_CONFIG_NOSYSTEM".into(),
        "1".into(),
        "--setenv".into(),
        "GIT_OPTIONAL_LOCKS".into(),
        "0".into(),
        "--setenv".into(),
        "GIT_TERMINAL_PROMPT".into(),
        "0".into(),
        "--chdir".into(),
        workdir.clone(),
        git,
        "-C".into(),
        workdir,
        "-c".into(),
        "core.fsmonitor=false".into(),
        "-c".into(),
        "core.hooksPath=/dev/null".into(),
    ]);
    argv.extend(args.iter().map(|arg| (*arg).to_string()));
    crate::session_ns::wrap(argv, user, None)
}

/// Whether git runs in the session sandbox here: tests that read git output
/// skip on a host without git, bwrap or unprivileged user namespaces (a CI
/// runner), as [`git_output`] always runs git in a bwrap.
#[cfg(test)]
pub(crate) fn sandboxed_git_available() -> bool {
    let Ok(dir) = tempfile::tempdir() else {
        return false;
    };
    git_output(dir.path(), None, &["--version"])
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/// The host's git, resolved to its real path so the sandbox finds it in the
/// store or the system dirs it binds.
pub(crate) fn git_binary() -> Result<String, RigError> {
    let path = rig_core::core::env::var("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|dir| dir.join("git"))
        .find(|candidate| candidate.is_file())
        .and_then(|found| std::fs::canonicalize(found).ok())
        .map(|real| real.to_string_lossy().into_owned())
        .ok_or_else(|| RigError::new("git is not on PATH"))
}

/// Parse `git status --porcelain=v1 -z` output: NUL-separated `XY PATH` entries
/// with the paths unquoted. A rename or copy is followed by its old path, which
/// is dropped.
pub fn parse_porcelain(output: &str) -> Vec<GitStatusEntry> {
    let mut entries = Vec::new();
    let mut fields = output.split_terminator('\0');
    while let Some(field) = fields.next() {
        let Some((status, path)) = field.split_at_checked(3) else {
            continue;
        };
        let status = status[..2].to_string();
        if status.contains(['R', 'C']) {
            fields.next();
        }
        entries.push(GitStatusEntry {
            status,
            path: path.to_string(),
        });
    }
    entries
}

/// Read the branch name, or `None` for a detached/unborn HEAD.
pub fn git_branch(workdir: &Path, user: Option<Identity>) -> Option<String> {
    run_git(workdir, user, &["rev-parse", "--abbrev-ref", "HEAD"])
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|name| !name.is_empty() && name != "HEAD")
}

pub fn git_status(workdir: &Path, user: Option<Identity>) -> Result<GitStatus, RigError> {
    let porcelain = run_git(
        workdir,
        user,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )?;
    let entries = parse_porcelain(&porcelain);
    Ok(GitStatus {
        branch: git_branch(workdir, user),
        clean: entries.is_empty(),
        entries,
    })
}

/// Cap on the repository file list returned to the session view, so a large
/// tree cannot bloat the response.
pub const MAX_SESSION_PATHS: usize = 20_000;

/// Repository-relative files in the workdir: tracked files plus untracked,
/// non-ignored files, honoring `.gitignore`. Falls back to a directory walk
/// (skipping `.git`) when the workdir is not inside a git repository. Sorted,
/// de-duplicated, and bounded by [`MAX_SESSION_PATHS`].
pub fn workdir_files(workdir: &Path, user: Option<Identity>, limit: usize) -> Vec<String> {
    if let Ok(output) = git_output(
        workdir,
        user,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
    ) {
        if output.status.success() {
            let mut files: Vec<String> = String::from_utf8_lossy(&output.stdout)
                .split_terminator('\0')
                .map(str::to_string)
                .collect();
            files.sort();
            files.dedup();
            files.truncate(limit);
            return files;
        }
    }
    let Ok(root) = crate::beneath::Root::open(workdir) else {
        return Vec::new();
    };
    let mut files = root.files(limit, &|rel: &str| rel.rsplit('/').next() == Some(".git"));
    files.sort();
    files.dedup();
    files
}

pub fn git_untracked(
    workdir: &Path,
    user: Option<Identity>,
    path: Option<&str>,
) -> Result<Vec<String>, RigError> {
    let mut args = vec!["ls-files", "-z", "--others", "--exclude-standard"];
    if let Some(path) = path {
        args.push("--");
        args.push(path);
    }
    let output = run_git(workdir, user, &args)?;
    Ok(output.split_terminator('\0').map(str::to_string).collect())
}

/// Working tree vs `HEAD`, with untracked files listed separately. A repository
/// with no commits yet falls back to the index diff so the endpoint still
/// answers.
pub fn git_diff(
    workdir: &Path,
    user: Option<Identity>,
    path: Option<&str>,
) -> Result<Value, RigError> {
    let mut head_args = vec![
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "HEAD",
        "--",
    ];
    if let Some(path) = path {
        head_args.push(path);
    }
    let diff = match run_git(workdir, user, &head_args) {
        Ok(diff) => diff,
        Err(_) => {
            let mut index_args = vec!["diff", "--no-color", "--no-ext-diff", "--no-textconv", "--"];
            if let Some(path) = path {
                index_args.push(path);
            }
            run_git(workdir, user, &index_args).unwrap_or_default()
        }
    };
    let untracked = git_untracked(workdir, user, path)?;
    Ok(json!({
        "base": "HEAD",
        "path": path,
        "diff": diff,
        "untracked": untracked,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_porcelain_codes_and_renames() {
        let entries = parse_porcelain("?? new.txt\0 M src/a.rs\0R  new.txt\0old.txt\0");
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].status, "??");
        assert_eq!(entries[0].path, "new.txt");
        assert_eq!(entries[1].status, " M");
        assert_eq!(entries[1].path, "src/a.rs");
        assert_eq!(entries[2].status, "R ");
        assert_eq!(entries[2].path, "new.txt");
    }

    fn git_available() -> bool {
        super::sandboxed_git_available()
    }

    #[test]
    fn status_and_diff_roundtrip_in_a_temp_repo() {
        if !git_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let git = |args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(path)
                .args(args)
                .output()
                .unwrap();
            assert!(status.status.success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        git(&["config", "commit.gpgsign", "false"]);
        git(&["config", "user.email", "t@example.com"]);
        git(&["config", "user.name", "t"]);
        std::fs::write(path.join("tracked.txt"), "one\n").unwrap();
        git(&["add", "tracked.txt"]);
        git(&["commit", "-qm", "init"]);
        std::fs::write(path.join("tracked.txt"), "two\n").unwrap();
        std::fs::write(path.join("untracked.txt"), "new\n").unwrap();

        let status = git_status(path, None).unwrap();
        assert!(!status.clean);
        assert!(status.entries.iter().any(|e| e.path == "tracked.txt"));
        assert!(status.entries.iter().any(|e| e.path == "untracked.txt"));

        let diff = git_diff(path, None, None).unwrap();
        let text = diff["diff"].as_str().unwrap();
        assert!(text.contains("-one") && text.contains("+two"));
        let untracked = diff["untracked"].as_array().unwrap();
        assert!(untracked.iter().any(|v| v == "untracked.txt"));
    }

    #[test]
    fn workdir_files_lists_tracked_and_untracked_but_not_ignored() {
        if !git_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let git = |args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(path)
                .args(args)
                .output()
                .unwrap();
            assert!(status.status.success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        std::fs::write(path.join(".gitignore"), "ignored.txt\n").unwrap();
        std::fs::write(path.join("tracked.txt"), "one\n").unwrap();
        git(&["add", ".gitignore", "tracked.txt"]);
        std::fs::create_dir_all(path.join("sub")).unwrap();
        std::fs::write(path.join("sub/untracked.txt"), "new\n").unwrap();
        std::fs::write(path.join("ignored.txt"), "nope\n").unwrap();

        let files = workdir_files(path, None, MAX_SESSION_PATHS);
        assert!(files.iter().any(|f| f == "tracked.txt"));
        assert!(files.iter().any(|f| f == "sub/untracked.txt"));
        assert!(!files.iter().any(|f| f == "ignored.txt"));
        assert!(!files.iter().any(|f| f.starts_with(".git/")));
    }

    #[test]
    fn names_git_would_quote_come_back_as_they_are() {
        if !git_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        assert!(Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success());
        let names = [" a -> b", "café.txt", "say \"hi\".txt"];
        for name in names {
            std::fs::write(path.join(name), "x\n").unwrap();
        }
        let status = git_status(path, None).unwrap();
        let listed: Vec<&str> = status.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(listed, names);
        assert_eq!(workdir_files(path, None, MAX_SESSION_PATHS), names);
        assert_eq!(git_untracked(path, None, None).unwrap(), names);
    }

    #[test]
    fn configured_programs_never_run_outside_the_sandbox() {
        if !git_available() || crate::bwrap::resolve_bwrap().is_err() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let marker = outside.path().join("ran");
        let path = dir.path();
        let git = |args: &[&str]| {
            assert!(Command::new("git")
                .arg("-C")
                .arg(path)
                .args(args)
                .output()
                .unwrap()
                .status
                .success());
        };
        git(&["init", "-q"]);
        std::fs::write(path.join("a.txt"), "one\n").unwrap();
        std::fs::write(path.join(".gitattributes"), "*.txt filter=evil diff=evil\n").unwrap();
        let hook = format!("touch {}", marker.display());
        for key in [
            "core.fsmonitor",
            "filter.evil.clean",
            "diff.evil.textconv",
            "diff.external",
        ] {
            git(&["config", key, &hook]);
        }
        let _ = git_status(path, None);
        let _ = git_diff(path, None, None);
        let _ = workdir_files(path, None, MAX_SESSION_PATHS);
        assert!(!marker.exists(), "a repository program ran on the host");
    }

    #[test]
    fn workdir_files_walks_a_non_repository() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "a\n").unwrap();
        std::fs::create_dir_all(dir.path().join("nested")).unwrap();
        std::fs::write(dir.path().join("nested/b.txt"), "b\n").unwrap();

        let files = workdir_files(dir.path(), None, MAX_SESSION_PATHS);
        assert_eq!(files, vec!["a.txt".to_string(), "nested/b.txt".to_string()]);
    }
}
