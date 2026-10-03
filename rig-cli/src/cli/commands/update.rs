//! `rig update` — download the published installer and run it with bash.
//!
//! Mirrors `rig/src/lib/update.ts`: fetch
//! [`INSTALL_SH_URL`], require a `#!/usr/bin/env bash` shebang, write it to a
//! temp `install.sh`, then run `bash <path>` with inherited stdio and return
//! the child's exit code. The network and process spawn sit behind the
//! [`run_with`] seam so tests never touch either.

use std::path::{Path, PathBuf};

use crate::core::error::RigError;

pub const INSTALL_SH_URL: &str = "https://rig.slopkit.dev/install.sh";
pub const BASH_SHEBANG: &str = "#!/usr/bin/env bash";

/// A fetched installer body plus its HTTP status.
#[derive(Debug, Clone)]
pub struct Fetched {
    pub status: u16,
    pub body: String,
}

pub fn run() -> Result<i32, RigError> {
    let tmp_root = create_temp_dir()?;
    let result = run_with(http_fetch, spawn_bash, &tmp_root);
    let _ = std::fs::remove_dir_all(&tmp_root);
    result
}

/// Injectable seam: `fetch` returns the installer, `exec` runs the written
/// script and yields the exit code. Tests replace both.
pub fn run_with<F, E>(fetch: F, exec: E, tmp_root: &Path) -> Result<i32, RigError>
where
    F: Fn(&str) -> Result<Fetched, RigError>,
    E: Fn(&Path) -> Result<i32, RigError>,
{
    let response = fetch(INSTALL_SH_URL)?;
    if !(200..300).contains(&response.status) {
        return Err(RigError::new(format!(
            "rig: failed to download installer ({})",
            response.status
        )));
    }
    if !response.body.starts_with(BASH_SHEBANG) {
        return Err(RigError::new(
            "rig: downloaded installer is not a bash script",
        ));
    }

    std::fs::create_dir_all(tmp_root)
        .map_err(|e| RigError::new(format!("rig: cannot create temp dir: {e}")))?;
    let path = tmp_root.join("install.sh");
    std::fs::write(&path, &response.body)
        .map_err(|e| RigError::new(format!("rig: cannot write installer: {e}")))?;

    exec(&path)
}

fn http_fetch(url: &str) -> Result<Fetched, RigError> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(10))
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|e| RigError::new(format!("rig: cannot build HTTP client: {e}")))?;
    crate::core::async_rt::block_on(async {
        let response = client
            .get(url)
            .send()
            .await
            .map_err(|e| RigError::new(format!("rig: failed to download installer: {e}")))?;
        let status = response.status().as_u16();
        let body = response
            .text()
            .await
            .map_err(|e| RigError::new(format!("rig: failed to read installer: {e}")))?;
        Ok(Fetched { status, body })
    })
}

fn spawn_bash(path: &Path) -> Result<i32, RigError> {
    let status = std::process::Command::new("bash")
        .arg(path)
        .status()
        .map_err(|e| RigError::new(format!("rig: failed to run installer: {e}")))?;
    Ok(status.code().unwrap_or(1))
}

/// Create a private (0700) temp directory, failing if the path already exists
/// (`create_dir` is the directory equivalent of `O_EXCL`). The caller removes
/// it after `bash` exits.
fn create_temp_dir() -> Result<PathBuf, RigError> {
    let base = std::env::temp_dir();
    for attempt in 0..1024u32 {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let candidate = base.join(format!(
            "rig-update-{}-{nanos}-{attempt}",
            std::process::id()
        ));
        match std::fs::create_dir(&candidate) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(
                        &candidate,
                        std::fs::Permissions::from_mode(0o700),
                    );
                }
                return Ok(candidate);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(RigError::new(format!("rig: cannot create temp dir: {err}"))),
        }
    }
    Err(RigError::new("rig: cannot create a unique temp dir"))
}

#[cfg(test)]
fn temp_dir_has_mode_0700(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|meta| meta.permissions().mode() & 0o777 == 0o700)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn tmp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rig-update-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn fetch_ok(body: &'static str) -> impl Fn(&str) -> Result<Fetched, RigError> {
        move |_| {
            Ok(Fetched {
                status: 200,
                body: body.to_string(),
            })
        }
    }

    fn exec_ok(_: &Path) -> Result<i32, RigError> {
        Ok(0)
    }

    #[test]
    fn create_temp_dir_is_private_and_unique() {
        let first = create_temp_dir().unwrap();
        let second = create_temp_dir().unwrap();
        assert_ne!(first, second);
        assert!(first.is_dir());
        assert!(second.is_dir());
        assert!(temp_dir_has_mode_0700(&first), "mode was not 0700");
        let _ = std::fs::remove_dir_all(&first);
        let _ = std::fs::remove_dir_all(&second);
    }

    #[test]
    fn rejects_body_without_bash_shebang() {
        let err = run_with(fetch_ok("echo hi\n"), exec_ok, &tmp_root("shebang")).unwrap_err();
        assert_eq!(
            err.message,
            "rig: downloaded installer is not a bash script"
        );
    }

    #[test]
    fn reports_download_error_status() {
        let fetch = |_: &str| {
            Ok(Fetched {
                status: 503,
                body: String::new(),
            })
        };
        let err = run_with(fetch, exec_ok, &tmp_root("download")).unwrap_err();
        assert_eq!(err.message, "rig: failed to download installer (503)");
    }

    #[test]
    fn writes_script_and_propagates_exec_exit_code() {
        let dir = tmp_root("exit");
        let seen = Mutex::new(None);
        let exec = |path: &Path| {
            *seen.lock().unwrap() = Some(path.to_path_buf());
            Ok(7)
        };
        let code = run_with(fetch_ok("#!/usr/bin/env bash\necho hi\n"), exec, &dir).unwrap();
        assert_eq!(code, 7);

        let path = seen.into_inner().unwrap().expect("exec saw a path");
        assert_eq!(path, dir.join("install.sh"));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "#!/usr/bin/env bash\necho hi\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
