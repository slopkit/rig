//! Git queries over a session workdir: porcelain status and a working-tree diff
//! against `HEAD` with untracked files listed.
//!
//! The runtime only reads; it never commits. Every command runs `git -C <workdir>`
//! with an explicit argument list (no shell) so a session path cannot inject flags.

use std::path::Path;
use std::process::Command;

use rig_core::core::error::RigError;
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

fn run_git(workdir: &Path, args: &[&str]) -> Result<String, RigError> {
    let output = Command::new("git")
        .arg("-C")
        .arg(workdir)
        .args(args)
        .output()
        .map_err(|e| RigError::new(format!("git {args:?} failed to start: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(RigError::new(format!(
            "git {args:?} failed: {}",
            stderr.trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Parse `git status --porcelain=v1` output (newline separated, one entry per
/// changed path). Rename entries read `XY OLD -> NEW`; the destination is kept.
pub fn parse_porcelain(output: &str) -> Vec<GitStatusEntry> {
    let mut entries = Vec::new();
    for line in output.lines() {
        if line.len() < 3 {
            continue;
        }
        let status = line[..2].to_string();
        let raw = line[3..].to_string();
        let path = raw
            .rsplit_once(" -> ")
            .map(|(_, new)| new.to_string())
            .unwrap_or(raw)
            .trim_matches('"')
            .to_string();
        entries.push(GitStatusEntry { status, path });
    }
    entries
}

/// Read the branch name, or `None` for a detached/unborn HEAD.
pub fn git_branch(workdir: &Path) -> Option<String> {
    run_git(workdir, &["rev-parse", "--abbrev-ref", "HEAD"])
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|name| !name.is_empty() && name != "HEAD")
}

pub fn git_status(workdir: &Path) -> Result<GitStatus, RigError> {
    let porcelain = run_git(
        workdir,
        &["status", "--porcelain=v1", "--untracked-files=all"],
    )?;
    let entries = parse_porcelain(&porcelain);
    Ok(GitStatus {
        branch: git_branch(workdir),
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
pub fn workdir_files(workdir: &Path, limit: usize) -> Vec<String> {
    if let Ok(output) = Command::new("git")
        .arg("-C")
        .arg(workdir)
        .args(["ls-files", "--cached", "--others", "--exclude-standard"])
        .output()
    {
        if output.status.success() {
            let mut files: Vec<String> = String::from_utf8_lossy(&output.stdout)
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_string)
                .collect();
            files.sort();
            files.dedup();
            files.truncate(limit);
            return files;
        }
    }
    let mut files = Vec::new();
    walk_files(workdir, workdir, limit, &mut files);
    files.sort();
    files.dedup();
    files
}

fn walk_files(root: &Path, dir: &Path, limit: usize, out: &mut Vec<String>) {
    if out.len() >= limit {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= limit {
            return;
        }
        if entry.file_name() == ".git" {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            walk_files(root, &path, limit, out);
        } else if meta.is_file() {
            if let Ok(rel) = path.strip_prefix(root) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
}

/// Untracked, non-ignored files, optionally restricted to `path`.
pub fn git_untracked(workdir: &Path, path: Option<&str>) -> Result<Vec<String>, RigError> {
    let mut args = vec!["ls-files", "--others", "--exclude-standard"];
    if let Some(path) = path {
        args.push("--");
        args.push(path);
    }
    let output = run_git(workdir, &args)?;
    Ok(output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect())
}

/// Working tree vs `HEAD`, with untracked files listed separately. A repository
/// with no commits yet falls back to the index diff so the endpoint still
/// answers.
pub fn git_diff(workdir: &Path, path: Option<&str>) -> Result<Value, RigError> {
    let mut head_args = vec!["diff", "--no-color", "HEAD", "--"];
    if let Some(path) = path {
        head_args.push(path);
    }
    let diff = match run_git(workdir, &head_args) {
        Ok(diff) => diff,
        Err(_) => {
            let mut index_args = vec!["diff", "--no-color", "--"];
            if let Some(path) = path {
                index_args.push(path);
            }
            run_git(workdir, &index_args).unwrap_or_default()
        }
    };
    let untracked = git_untracked(workdir, path)?;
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
        let entries = parse_porcelain("?? new.txt\n M src/a.rs\nR  old.txt -> new.txt\n");
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].status, "??");
        assert_eq!(entries[0].path, "new.txt");
        assert_eq!(entries[1].status, " M");
        assert_eq!(entries[1].path, "src/a.rs");
        assert_eq!(entries[2].status, "R ");
        assert_eq!(entries[2].path, "new.txt");
    }

    fn git_available() -> bool {
        Command::new("git").arg("--version").output().is_ok()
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

        let status = git_status(path).unwrap();
        assert!(!status.clean);
        assert!(status.entries.iter().any(|e| e.path == "tracked.txt"));
        assert!(status.entries.iter().any(|e| e.path == "untracked.txt"));

        let diff = git_diff(path, None).unwrap();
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

        let files = workdir_files(path, MAX_SESSION_PATHS);
        assert!(files.iter().any(|f| f == "tracked.txt"));
        assert!(files.iter().any(|f| f == "sub/untracked.txt"));
        assert!(!files.iter().any(|f| f == "ignored.txt"));
        assert!(!files.iter().any(|f| f.starts_with(".git/")));
    }

    #[test]
    fn workdir_files_walks_a_non_repository() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "a\n").unwrap();
        std::fs::create_dir_all(dir.path().join("nested")).unwrap();
        std::fs::write(dir.path().join("nested/b.txt"), "b\n").unwrap();

        let files = workdir_files(dir.path(), MAX_SESSION_PATHS);
        assert_eq!(files, vec!["a.txt".to_string(), "nested/b.txt".to_string()]);
    }
}
