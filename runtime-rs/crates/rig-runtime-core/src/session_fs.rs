//! Per-session volume tree: `home/`, `workdir/`, `root-path`, `meta.json`.
//!
//! Ported from `runtime/src/session-fs.ts`. The materialized agent tree is
//! copied into the session home (no `.agent` wrapper), `copies.json` dests are
//! reflinked from the dest store, and the home is made writable.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use regex::Regex;
use rig_core::core::error::RigError;
use rig_nix::process::failure_detail;
use serde::{Deserialize, Serialize};

use crate::bwrap::nix_store_source;
use crate::log::runtime_log;
use rig_core::session_wire::WorkdirSpec;

#[derive(Debug, Clone)]
pub struct SessionFsLayout {
    pub session_dir: PathBuf,
    pub home_dir: PathBuf,
    pub workdir_dir: PathBuf,
    pub root_path_file: PathBuf,
    pub meta_file: PathBuf,
}

impl SessionFsLayout {
    pub fn new(data_dir: &Path, session_id: &str) -> Self {
        let session_dir = data_dir.join("sessions").join(session_id);
        Self {
            home_dir: session_dir.join("home"),
            workdir_dir: session_dir.join("workdir"),
            root_path_file: session_dir.join("root-path"),
            meta_file: session_dir.join("meta.json"),
            session_dir,
        }
    }
}

/// The three mount points recorded on the session record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionFs {
    pub home_dir: String,
    pub workdir_host_path: String,
    /// Guest path the host workdir is bound onto. Sessions created without a
    /// client path keep [`crate::bwrap::GUEST_WORKDIR`].
    #[serde(default = "default_guest_workdir")]
    pub guest_workdir: String,
    pub root_store_path: String,
    /// Per-session overlay upper for `/nix/store` (host path).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nix_upper: Option<String>,
    /// Per-session overlay work dir (host path).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nix_work: Option<String>,
    /// Per-session state dir bound at `/nix/var/nix` (host path).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nix_state: Option<String>,
    /// `/nix/store/…/bin` holding the runtime-provided `nix`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nix_bin: Option<String>,
    /// Host path of the materialized home the session started from: the base
    /// an overlay export diffs `$HOME` against.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub materialize_path: Option<String>,
}

/// Older `meta.json` files carry no guest path; the default layout is still the
/// one they were created with.
fn default_guest_workdir() -> String {
    crate::bwrap::GUEST_WORKDIR.to_string()
}

impl SessionFs {
    /// Where the workdir appears inside the sandbox. Empty on a record read from
    /// an older store, hence the fallback rather than a bare field read.
    pub fn guest_workdir(&self) -> &str {
        if self.guest_workdir.is_empty() {
            crate::bwrap::GUEST_WORKDIR
        } else {
            &self.guest_workdir
        }
    }

    /// Whether the workdir is a T3 home mapping: a directory inside another
    /// session's home, bound at the same path inside this one
    /// ([`crate::bwrap::home_workdir_error`]). That session changes the path
    /// at will, so the runtime never resolves it: bwrap binds it by
    /// descriptor, the file routes read it through [`held_workdir`], and
    /// what would run a program on it by path (git, the dev-env evaluation,
    /// an overlay snapshot) skips it.
    pub fn is_home_mapped(&self) -> bool {
        crate::bwrap::is_inside_guest_home(self.guest_workdir())
    }

    /// Build the writable per-session Nix store mount, if it was prepared.
    pub fn nix_store_mount(&self) -> Option<crate::bwrap::NixStoreMount> {
        Some(crate::bwrap::NixStoreMount {
            lower: nix_store_source(&self.root_store_path),
            upper: self.nix_upper.clone()?,
            work: self.nix_work.clone()?,
            state: self.nix_state.clone()?,
            nix_bin: self.nix_bin.clone(),
        })
    }
}

/// Map a `/nix/store/…` path onto the dest store that holds this session root.
pub fn resolve_copied_store_path(root_store_path: &str, store_path: &str) -> String {
    match store_path.strip_prefix("/nix/store/") {
        Some(rest) => Path::new(&nix_store_source(root_store_path))
            .join(rest)
            .to_string_lossy()
            .into_owned(),
        None => store_path.to_string(),
    }
}

fn assert_safe_copy_dest(dest: &str) -> Result<(), RigError> {
    if dest.is_empty() || dest.starts_with('/') || dest.split('/').any(|s| s == "..") {
        return Err(RigError::new(format!("copies.json: invalid dest {dest}")));
    }
    Ok(())
}

/// Replace `copies.json` dests with a writable reflink (or full copy) from the
/// dest store.
pub fn apply_home_copies(home_dir: &Path, root_store_path: &str) -> Result<(), RigError> {
    let manifest = home_dir.join("copies.json");
    let Ok(text) = std::fs::read_to_string(&manifest) else {
        return Ok(());
    };
    let parsed: serde_json::Value =
        serde_json::from_str(&text).map_err(|_| RigError::new("copies.json: invalid JSON"))?;
    let Some(entries) = parsed.as_object() else {
        return Err(RigError::new("copies.json: expected an object"));
    };
    for (dest, store_path) in entries {
        let Some(store_path) = store_path.as_str().filter(|s| !s.is_empty()) else {
            return Err(RigError::new(format!(
                "copies.json: invalid source for {dest}"
            )));
        };
        assert_safe_copy_dest(dest)?;
        let src = resolve_copied_store_path(root_store_path, store_path);
        if !Path::new(&src).exists() {
            return Err(RigError::new(format!("copies.json: missing {src}")));
        }
        // By descriptor and without the store's hard links (an optimised
        // store shares inodes), so each copy is a file the session can own.
        let home = crate::beneath::Root::open(home_dir)
            .map_err(|e| RigError::new(format!("copies.json: {e}")))?;
        let _ = home.remove(Path::new(dest));
        let src = Path::new(&src);
        let (Some(src_dir), Some(src_name)) = (src.parent(), src.file_name()) else {
            return Err(RigError::new(format!(
                "copies.json: invalid source for {dest}"
            )));
        };
        let src_root = crate::beneath::Root::open(src_dir)
            .map_err(|e| RigError::new(format!("cp copies {dest}: {e}")))?;
        crate::beneath::copy_tree(&src_root, Path::new(src_name), &home, Path::new(dest))
            .map_err(|e| RigError::new(format!("cp copies {dest}: {e}")))?;
    }
    Ok(())
}

/// Lay a forked session's home files over the fresh home, then remove what
/// the source session had deleted. Paths are home-relative; one that climbs
/// out is refused.
fn apply_home_seed(home: &Path, seed: &crate::session::HomeSeed) -> Result<(), RigError> {
    let seed_dir = Path::new(&seed.dir);
    let home_root = crate::beneath::Root::open(home)
        .map_err(|e| RigError::new(format!("cannot open the home: {e}")))?;
    if seed_dir.is_dir() {
        // By descriptor, links copied as links, and neither the source's
        // owner nor its hard links: every file is the new session's own once
        // its files are handed over.
        let seed_root = crate::beneath::Root::open(seed_dir)
            .map_err(|e| RigError::new(format!("cannot restore the home: {e}")))?;
        crate::beneath::copy_tree(&seed_root, Path::new(""), &home_root, Path::new(""))
            .map_err(|e| RigError::new(format!("cannot restore the home: {e}")))?;
    }
    for rel in &seed.deleted {
        let safe = !rel.is_empty()
            && Path::new(rel)
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)));
        if !safe {
            return Err(RigError::new(format!(
                "overlay: invalid deleted path {rel}"
            )));
        }
        let _ = home_root.remove(Path::new(rel));
    }
    make_writable(home).map_err(|e| RigError::new(format!("cannot make home writable: {e}")))
}

fn make_writable(path: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = meta.permissions();
        perms.set_mode(perms.mode() | 0o200);
        std::fs::set_permissions(path, perms)?;
    }
    if !meta.is_dir() {
        return Ok(());
    }
    for entry in std::fs::read_dir(path)? {
        make_writable(&entry?.path())?;
    }
    Ok(())
}

fn clone_url_schemes() -> &'static [&'static str] {
    &["http", "https", "ssh", "git", "git+ssh", "file"]
}

fn scheme_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^([A-Za-z][A-Za-z0-9+.-]*)://").expect("scheme regex"))
}

fn scp_like_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // No look-ahead: `scheme://…` is claimed by `scheme_re` first, so the
        // scp-like branch only sees scheme-less `[user@]host:path` values.
        Regex::new(r"^[A-Za-z0-9._~-]+(@[A-Za-z0-9._-]+)?:[^\s]+$").expect("scp regex")
    })
}

/// A clone URL reaches `git` as argv, so reject anything git could read as an
/// option and restrict transports.
pub fn assert_safe_clone_url(url: &str) -> Result<(), RigError> {
    if url.starts_with('-') {
        return Err(RigError::new(format!(
            "refusing clone url that looks like an option: {url}"
        )));
    }
    if url.is_empty() || url.chars().any(char::is_whitespace) {
        return Err(RigError::new(format!("invalid clone url: {url:?}")));
    }
    if let Some(caps) = scheme_re().captures(url) {
        let scheme = caps[1].to_ascii_lowercase();
        if !clone_url_schemes().contains(&scheme.as_str()) {
            return Err(RigError::new(format!(
                "unsupported clone url scheme '{scheme}' (allowed: {})",
                clone_url_schemes().join(", ")
            )));
        }
        return Ok(());
    }
    if !scp_like_re().is_match(url) {
        return Err(RigError::new(format!(
            "unsupported clone url '{url}' (expected {} or [user@]host:path)",
            clone_url_schemes()
                .iter()
                .map(|s| format!("{s}://"))
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    Ok(())
}

/// A root runtime clones for tenants, so it fetches over `https` only: no
/// local path (`file://` would copy runtime data into the workdir), no `ext::`
/// or `fd::` transport, no ssh with the runtime's keys.
pub fn assert_https_clone_url(url: &str) -> Result<(), RigError> {
    let https = url
        .get(..8)
        .is_some_and(|head| head.eq_ignore_ascii_case("https://"));
    if !https || url.contains("::") {
        return Err(RigError::new(format!(
            "a hosted runtime clones only https:// urls, got {url:?}"
        )));
    }
    Ok(())
}

/// The transports git may use for a clone (`GIT_ALLOW_PROTOCOL`): only
/// `https` on a root runtime; the user's own transports on a runtime that is
/// not root. `ext` and `fd` run a program or read a descriptor: never.
fn clone_protocols(root: bool) -> &'static str {
    if root {
        "https"
    } else {
        "https:http:ssh:git:file"
    }
}

/// `-c` settings that deny every transport but [`clone_protocols`].
fn clone_protocol_args(root: bool) -> Vec<String> {
    let mut args = vec!["-c".to_string(), "protocol.allow=never".to_string()];
    for protocol in clone_protocols(root).split(':') {
        args.extend([
            "-c".to_string(),
            format!("protocol.{protocol}.allow=always"),
        ]);
    }
    if root {
        args.extend(["-c".to_string(), "protocol.file.allow=never".to_string()]);
    }
    args
}

/// The bwrap argv a root runtime clones with: as the session's user, inside
/// the session's network namespace (its firewall, and its `/etc/hosts` with
/// the public names), with an empty environment, no system or global git
/// config, no hooks, no LFS smudge and `https` alone. The workdir is the only
/// writable path; the store, the system dirs and the CA bundle are read-only.
/// The holder is started here when the session has none yet, and the session
/// start reuses it.
fn sandboxed_clone_argv(
    session_id: &str,
    workdir: &Path,
    identity: crate::session_ns::Identity,
    git_args: &[String],
    auth: &[(String, String)],
) -> Result<Vec<String>, RigError> {
    let bwrap = crate::bwrap::resolve_bwrap()?;
    if !crate::session_net::enabled() {
        return Err(RigError::new(
            "a root runtime clones only inside the session's own network",
        ));
    }
    crate::session_ns::session_namespace(session_id, &bwrap, Some(identity))?;
    let net = crate::session_ns::session_net(session_id)
        .ok_or_else(|| RigError::new(format!("session {session_id} has no network of its own")))?;
    let git = crate::session_git::git_binary()?;
    let workdir = workdir.to_string_lossy().into_owned();
    let mut argv = vec![
        bwrap,
        "--unshare-all".to_string(),
        "--share-net".to_string(),
        // No `--die-with-parent`: the clone is spawned from a blocking-pool
        // thread, and PDEATHSIG fires when that thread exits, killing a
        // clone that outlives it. A failed create aborts it instead.
        "--new-session".to_string(),
        "--cap-drop".to_string(),
        "ALL".to_string(),
        "--clearenv".to_string(),
    ];
    for dir in ["/nix/store", "/usr", "/bin", "/lib", "/lib64"] {
        argv.extend([
            "--ro-bind-try".to_string(),
            dir.to_string(),
            dir.to_string(),
        ]);
    }
    argv.extend(crate::bwrap::host_resolver_binds());
    let mut env: Vec<(String, String)> = vec![
        ("HOME".into(), "/tmp".into()),
        ("LC_ALL".into(), "C".into()),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
        ("GIT_ALLOW_PROTOCOL".into(), clone_protocols(true).into()),
        ("GIT_LFS_SKIP_SMUDGE".into(), "1".into()),
    ];
    if let Some(ca) = rig_core::core::env::var("SSL_CERT_FILE")
        .ok()
        .and_then(|path| std::fs::canonicalize(path).ok())
    {
        let ca = ca.to_string_lossy().into_owned();
        if !ca.starts_with("/nix/store/") {
            argv.extend(["--ro-bind".to_string(), ca.clone(), ca.clone()]);
        }
        env.push(("GIT_SSL_CAINFO".into(), ca.clone()));
        env.push(("SSL_CERT_FILE".into(), ca));
    }
    env.extend(auth.iter().cloned());
    argv.extend([
        "--proc".to_string(),
        "/proc".to_string(),
        "--dev".to_string(),
        "/dev".to_string(),
        "--tmpfs".to_string(),
        "/tmp".to_string(),
        "--bind".to_string(),
        workdir.clone(),
        workdir.clone(),
    ]);
    for (key, value) in env {
        argv.extend(["--setenv".to_string(), key, value]);
    }
    argv.extend(["--chdir".to_string(), workdir, git]);
    argv.extend(clone_protocol_args(true));
    argv.extend(
        [
            "core.hooksPath=/dev/null",
            "core.fsmonitor=false",
            "submodule.recurse=false",
        ]
        .into_iter()
        .flat_map(|setting| ["-c".to_string(), setting.to_string()]),
    );
    argv.extend(git_args.iter().cloned());
    crate::session_ns::wrap_net(argv, Some(identity), None, Some(net))
}

/// Refs also become argv, and `--branch` is not the only way git reads them.
pub fn assert_safe_clone_ref(git_ref: &str) -> Result<(), RigError> {
    if git_ref.starts_with('-') {
        return Err(RigError::new(format!(
            "refusing clone ref that looks like an option: {git_ref}"
        )));
    }
    if git_ref.is_empty() || git_ref.chars().any(char::is_whitespace) {
        return Err(RigError::new(format!("invalid clone ref: {git_ref:?}")));
    }
    Ok(())
}

/// Git env for private clones: Basic auth header, never a token on argv,
/// sent only to `host` (`https://<host>/`, [`clone_credential`]). No host, no
/// credential.
pub fn clone_git_env(token: Option<&str>, host: Option<&str>) -> Vec<(String, String)> {
    let (Some(token), Some(host)) = (token, host) else {
        return Vec::new();
    };
    // GitHub takes an installation or personal token as the password of any
    // user; GitLab's documented user for a token is `oauth2`.
    let user = if host_without_port(host) == "github.com" {
        "x-access-token"
    } else {
        "oauth2"
    };
    let basic = base64_encode(format!("{user}:{token}").as_bytes());
    vec![
        ("GIT_CONFIG_COUNT".to_string(), "1".to_string()),
        (
            "GIT_CONFIG_KEY_0".to_string(),
            format!("http.https://{host}/.extraHeader"),
        ),
        (
            "GIT_CONFIG_VALUE_0".to_string(),
            format!("Authorization: Basic {basic}"),
        ),
    ]
}

/// The `host[:port]` of an `https://` clone URL, lowercase; `None` for any
/// other URL or one with user info.
pub fn clone_url_host(url: &str) -> Option<String> {
    let head = url.get(..8)?;
    if !head.eq_ignore_ascii_case("https://") {
        return None;
    }
    let rest = &url[8..];
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = &rest[..end];
    if host.is_empty() || host.contains('@') || host.contains('\\') {
        return None;
    }
    Some(host.to_ascii_lowercase())
}

fn host_without_port(host: &str) -> &str {
    host.rsplit_once(':')
        .filter(|(_, port)| port.bytes().all(|b| b.is_ascii_digit()))
        .map_or(host, |(name, _)| name)
}

/// Which credential a clone of `url` sends, and to which host: always the
/// URL's own host, and only a credential meant for it.
///
/// - `github.com`: `GITHUB_TOKEN` from the caller (`caller`: the create or
///   trigger env, then the creating token's bag), else the layer's.
/// - Any other host: the caller's `GITLAB_TOKEN`, whose sender chose the URL
///   too; else the layer's `GITLAB_TOKEN` (`layer`: the operator's grant) only
///   when the host is the layer's `GITLAB_HOST` (else the runtime's, else
///   `gitlab.techtailors.net`), so a URL a client names never receives the
///   operator's token.
pub fn clone_credential(
    url: &str,
    caller: &std::collections::BTreeMap<String, String>,
    layer: &[(String, String)],
) -> (Option<String>, Option<String>) {
    let Some(host) = clone_url_host(url) else {
        return (None, None);
    };
    let from_caller = |name: &str| {
        caller
            .get(name)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let from_layer = |name: &str| {
        layer
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, v)| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let token = if host_without_port(&host) == "github.com" {
        from_caller("GITHUB_TOKEN").or_else(|| from_layer("GITHUB_TOKEN"))
    } else if let Some(token) = from_caller("GITLAB_TOKEN") {
        Some(token)
    } else {
        let operator_host = from_layer("GITLAB_HOST")
            .or_else(|| rig_core::core::env::var("GITLAB_HOST").ok())
            .unwrap_or_else(|| "gitlab.techtailors.net".to_string())
            .to_ascii_lowercase();
        from_layer("GITLAB_TOKEN").filter(|_| operator_host == host)
    };
    match token {
        Some(token) => (Some(token), Some(host)),
        None => (None, None),
    }
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Clone depth for a workdir: the request wins, then `RIG_CLONE_DEPTH`, then
/// one commit. `0` means the full history.
fn clone_depth(requested: Option<u32>, env: Option<&str>) -> u32 {
    requested
        .or_else(|| env.and_then(|value| value.trim().parse().ok()))
        .unwrap_or(1)
}

/// A persistent workdir name is one directory under
/// `$RIG_DATA_DIR/workdirs`, so it must not be able to reach outside it.
pub fn validate_workdir_name(name: &str) -> Result<(), RigError> {
    let unsafe_name = name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0');
    if unsafe_name {
        return Err(RigError::new(format!(
            "persistent workdir name must be one path segment, got {name:?}"
        )));
    }
    Ok(())
}

fn prepare_workdir(
    session_id: &str,
    workdir: &WorkdirSpec,
    layout: &SessionFsLayout,
    data_dir: &Path,
    clone_token: Option<&str>,
    gitlab_host: Option<&str>,
) -> Result<(String, Option<PendingClone>), RigError> {
    match workdir {
        WorkdirSpec::Host { path } => {
            if !Path::new(path).exists() {
                return Err(RigError::new(format!(
                    "host workdir does not exist: {path}"
                )));
            }
            Ok((path.clone(), None))
        }
        WorkdirSpec::Persistent { name } => {
            validate_workdir_name(name)?;
            let workdir_host = data_dir.join("workdirs").join(name);
            std::fs::create_dir_all(&workdir_host).map_err(|e| {
                RigError::new(format!("cannot create {}: {e}", workdir_host.display()))
            })?;
            Ok((workdir_host.to_string_lossy().into_owned(), None))
        }
        WorkdirSpec::Clone {
            url,
            git_ref,
            depth,
        } => {
            if crate::session_ns::runtime_is_root() {
                assert_https_clone_url(url)?;
            }
            assert_safe_clone_url(url)?;
            if let Some(git_ref) = git_ref {
                assert_safe_clone_ref(git_ref)?;
            }
            std::fs::create_dir_all(&layout.workdir_dir).map_err(|e| {
                RigError::new(format!(
                    "cannot create {}: {e}",
                    layout.workdir_dir.display()
                ))
            })?;
            let depth = clone_depth(
                *depth,
                rig_core::core::env::var("RIG_CLONE_DEPTH").ok().as_deref(),
            );
            let mut git_args = vec!["clone".to_string()];
            // Depth 0 is the full history, which a reviewer needs for a merge
            // base. The flag is omitted rather than passed as `--depth 0`,
            // which git rejects.
            if depth > 0 {
                git_args.extend(["--depth".to_string(), depth.to_string()]);
            }
            if let Some(git_ref) = git_ref {
                git_args.extend(["--branch".to_string(), git_ref.clone()]);
            }
            git_args.extend(["--".to_string(), url.clone(), ".".to_string()]);
            let auth = clone_git_env(clone_token, gitlab_host);
            let mut cmd = if crate::session_ns::runtime_is_root() {
                let identity = crate::session_ns::identity_at(
                    &layout.home_dir.to_string_lossy(),
                    &layout.workdir_dir.to_string_lossy(),
                )?
                .ok_or_else(|| RigError::new("a root runtime clones only as the session's user"))?;
                crate::session_ns::own_new_dir(data_dir, &layout.workdir_dir, identity)?;
                let argv = sandboxed_clone_argv(
                    session_id,
                    &layout.workdir_dir,
                    identity,
                    &git_args,
                    &auth,
                )?;
                crate::bwrap::sandbox_command(&argv)?
            } else {
                let mut cmd = Command::new("git");
                cmd.args(clone_protocol_args(false))
                    .args(&git_args)
                    .current_dir(&layout.workdir_dir)
                    .env("GIT_ALLOW_PROTOCOL", clone_protocols(false))
                    .envs(auth);
                cmd
            };
            runtime_log(format!(
                "git clone start url={url} ref={} token={} host={}",
                git_ref.as_deref().unwrap_or("(default)"),
                if clone_token.is_some() {
                    "set"
                } else {
                    "missing"
                },
                gitlab_host.unwrap_or("(default)")
            ));
            cmd.stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let started = std::time::Instant::now();
            let child = cmd
                .spawn()
                .map_err(|e| RigError::new(format!("git clone failed: {e}")))?;
            Ok((
                layout.workdir_dir.to_string_lossy().into_owned(),
                Some(PendingClone {
                    child,
                    started,
                    workdir: layout.workdir_dir.clone(),
                }),
            ))
        }
    }
}

/// A `git clone` still running into the session workdir.
///
/// The clone is the slowest step of a create and needs nothing the rest of the
/// session setup produces, so it runs while the home is copied, the store DB is
/// seeded and the agent server boots. The workdir is read per turn, not at
/// boot, so the server may start over an empty directory, but no turn may: the
/// create path waits for the clone before it returns the session.
#[derive(Debug)]
pub struct PendingClone {
    child: std::process::Child,
    started: std::time::Instant,
    workdir: PathBuf,
}

impl PendingClone {
    /// Block until the clone exits; an error carries git's stderr. A clone
    /// that runs past `RIG_CLONE_TIMEOUT_MS` (default 10 minutes) or grows
    /// the workdir past `RIG_CLONE_MAX_BYTES` (default 10 GiB) is killed, so
    /// a slow or endless server cannot hold a create (and its session slot)
    /// forever.
    pub fn wait(mut self) -> Result<(), RigError> {
        let timeout = std::time::Duration::from_millis(env_limit("RIG_CLONE_TIMEOUT_MS", 600_000));
        let max_bytes = env_limit("RIG_CLONE_MAX_BYTES", 10 << 30);
        let mut next_size_check = std::time::Instant::now();
        // Drain both pipes while waiting, so a chatty git never blocks on a
        // full pipe.
        let drain = |pipe: Option<Box<dyn std::io::Read + Send>>| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                if let Some(mut pipe) = pipe {
                    let _ = std::io::Read::read_to_end(&mut pipe, &mut buf);
                }
                buf
            })
        };
        let stdout = drain(self.child.stdout.take().map(|p| Box::new(p) as _));
        let stderr = drain(self.child.stderr.take().map(|p| Box::new(p) as _));
        let status = loop {
            match self.child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {}
                Err(e) => return Err(RigError::new(format!("git clone failed: {e}"))),
            }
            let why = if self.started.elapsed() >= timeout {
                Some(format!("it ran past {} s", timeout.as_secs()))
            } else if std::time::Instant::now() >= next_size_check {
                next_size_check = std::time::Instant::now() + std::time::Duration::from_secs(2);
                (tree_bytes(&self.workdir, max_bytes) > max_bytes)
                    .then(|| format!("it grew past {max_bytes} bytes"))
            } else {
                None
            };
            if let Some(why) = why {
                let _ = self.child.kill();
                let _ = self.child.wait();
                runtime_log(format!(
                    "git clone killed ms={}: {why}",
                    self.started.elapsed().as_millis()
                ));
                return Err(RigError::new(format!("git clone stopped: {why}")));
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        let _ = stdout.join();
        let stderr = stderr.join().unwrap_or_default();
        if !status.success() {
            let stderr = String::from_utf8_lossy(&stderr);
            runtime_log(format!(
                "git clone failed ms={} stderr={}",
                self.started.elapsed().as_millis(),
                stderr.trim().chars().take(500).collect::<String>()
            ));
            return Err(RigError::new(format!(
                "git clone failed: {}",
                stderr.trim()
            )));
        }
        runtime_log(format!(
            "git clone ok ms={} path={}",
            self.started.elapsed().as_millis(),
            self.workdir.display()
        ));
        Ok(())
    }

    /// Stop a clone whose session failed before it was needed.
    pub fn abort(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A positive integer setting, else `default`.
fn env_limit(name: &str, default: u64) -> u64 {
    rig_core::core::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(default)
}

/// Bytes under `dir` (no link followed), counting stops once past `cap`.
fn tree_bytes(dir: &Path, cap: u64) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.path().symlink_metadata() else {
                continue;
            };
            if meta.is_dir() {
                stack.push(entry.path());
            } else {
                total = total.saturating_add(meta.len());
            }
            if total > cap {
                return total;
            }
        }
    }
    total
}

/// Recursively copy the *contents* of `src` into `dest`, preserving symlinks.
/// Create session `session_id`'s nix overlay (`sessions/<id>/nix/{upper,work,state}`)
/// before the session exists, its database seeded from the shared store's, so
/// a fork can install its store paths there rather than into the shared
/// store. Returns (lower, upper, state). Session setup keeps what it finds.
pub fn seed_session_store(
    data_dir: &Path,
    session_id: &str,
) -> std::io::Result<(PathBuf, PathBuf, PathBuf)> {
    let nix_dir = SessionFsLayout::new(data_dir, session_id)
        .session_dir
        .join("nix");
    let (upper, work, state) = (
        nix_dir.join("upper"),
        nix_dir.join("work"),
        nix_dir.join("state"),
    );
    for dir in [&upper, &work, &state] {
        std::fs::create_dir_all(dir)?;
    }
    let shared = data_dir.join("store");
    let shared_db = shared.join("nix/var/nix/db");
    let dest_db = state.join("db");
    if shared_db.exists() && !dest_db.exists() {
        copy_dir_contents(&shared_db, &dest_db)?;
    }
    Ok((shared.join("nix/store"), upper, state))
}

fn copy_dir_contents(src: &Path, dest: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dest)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dest.join(entry.file_name());
        let meta = std::fs::symlink_metadata(&from)?;
        let file_type = meta.file_type();
        if file_type.is_symlink() {
            let target = std::fs::read_link(&from)?;
            let _ = std::fs::remove_file(&to);
            #[cfg(unix)]
            std::os::unix::fs::symlink(&target, &to)?;
        } else if file_type.is_dir() {
            copy_dir_contents(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct PrepareInput {
    pub session_id: String,
    pub workdir: WorkdirSpec,
    /// Guest path for the workdir (the client's `cwd`). Validated here; `None`
    /// keeps the default layout.
    pub guest_workdir: Option<String>,
    pub root_store_path: String,
    pub materialize_store_path: String,
    pub clone_token: Option<String>,
    pub gitlab_host: Option<String>,
    pub home_seed: Option<crate::session::HomeSeed>,
}

/// Why a guest workdir inside the agent home cannot be this session's, or
/// `None`: it must be a home mapping ([`crate::bwrap::home_workdir_error`]),
/// and its first component under `/home/agent` must not be an entry of the
/// session's materialized home, so the mount never hides `.config`, `.claude`
/// or another file the harness brought. `workdir` is the exception: a mount
/// covers it in every layout.
pub fn home_mapping_error(guest: &str, workdir_host_path: &str, home: &Path) -> Option<String> {
    if let Some(reason) =
        crate::bwrap::home_workdir_error(guest, workdir_host_path, &home.to_string_lossy())
    {
        return Some(reason);
    }
    // The mapped directory exists and no link leads to it, by descriptor.
    match crate::bwrap::held_dirs::open_mapped(workdir_host_path, &home.to_string_lossy()) {
        Ok(fd) => crate::bwrap::held_dirs::release(&["--bind-fd".to_string(), fd.to_string()]),
        Err(err) => return Some(err.message),
    }
    let rel = guest.strip_prefix(&format!("{}/", crate::bwrap::GUEST_HOME))?;
    let first = rel.split('/').next().unwrap_or_default();
    if first == "workdir" {
        return None;
    }
    // Anything there but a missing entry (a file, a directory, a link) is
    // the harness's and stays visible.
    let taken = match crate::beneath::Root::open(home) {
        Ok(root) => !matches!(
            root.open_at(Path::new(first), libc::O_PATH, false),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound
        ),
        Err(_) => true,
    };
    taken.then(|| {
        format!(
            "guest workdir {guest} would hide {first} of the agent home; \
             only a path the agent's home does not carry can be mapped"
        )
    })
}

/// A session's workdir as the runtime may open it by path. For a home
/// mapping ([`SessionFs::is_home_mapped`]) that is `/proc/self/fd/<n>` of a
/// descriptor opened without following a link, valid while this lives;
/// otherwise the recorded path.
pub struct HeldWorkdir {
    _fd: Option<std::os::fd::OwnedFd>,
    path: PathBuf,
}

impl HeldWorkdir {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Open `fs`'s workdir for runtime reads ([`HeldWorkdir`]).
pub fn held_workdir(fs: &SessionFs) -> Result<HeldWorkdir, RigError> {
    use std::os::fd::AsRawFd as _;
    if !fs.is_home_mapped() {
        return Ok(HeldWorkdir {
            _fd: None,
            path: PathBuf::from(&fs.workdir_host_path),
        });
    }
    let fd = crate::bwrap::held_dirs::open_mapped_fd(&fs.workdir_host_path, &fs.home_dir)?;
    let path = PathBuf::from(format!("/proc/self/fd/{}", fd.as_raw_fd()));
    Ok(HeldWorkdir {
        _fd: Some(fd),
        path,
    })
}

/// The exact `nix copy --to local?root=<root> <store-path>` argv.
pub fn store_copy_argv(nix: &Path, package: &str, dest_root: &Path) -> Vec<String> {
    let mut argv = rig_nix::command::prefix(nix);
    argv.push("copy".to_string());
    argv.push("--to".to_string());
    argv.push(format!("local?root={}", dest_root.display()));
    argv.push(package.to_string());
    argv
}

/// Realize the runtime's `nix` into the shared store and return its
/// `/nix/store/…/bin` dir. `None` on nix-portable or when the copy fails.
///
/// A failed copy is not a session failure: the session runs without the store's
/// nix. The reason still reaches the runtime log, which is the diagnostic the
/// inherited stderr used to carry.
fn ensure_store_nix(root_store_path: &str) -> Option<String> {
    let nix = std::fs::canonicalize(rig_nix::bin::resolve_nix().ok()?).ok()?;
    let s = nix.to_string_lossy();
    let name = s
        .strip_prefix("/nix/store/")?
        .split('/')
        .next()?
        .to_string();
    let store_dir = nix_store_source(root_store_path);
    let root = Path::new(&store_dir).parent()?.parent()?;
    let pkg = format!("/nix/store/{name}");
    if !Path::new(&store_dir).join(&name).exists() {
        let argv = store_copy_argv(&nix, &pkg, root);
        match rig_nix::command::run(&argv, &rig_nix::command::cache_dir(), None) {
            Ok(output) if output.status.success() => {}
            Ok(output) => {
                runtime_log(format!(
                    "nix copy into the session store failed: {}",
                    failure_detail(&output)
                ));
                return None;
            }
            Err(err) => {
                runtime_log(format!(
                    "nix copy into the session store failed: {}",
                    err.message
                ));
                return None;
            }
        }
    }
    Some(format!("/nix/store/{name}/bin"))
}

pub fn prepare_session_fs(data_dir: &Path, input: &PrepareInput) -> Result<SessionFs, RigError> {
    let (fs, clone) = prepare_session_fs_deferred(data_dir, input)?;
    if let Some(clone) = clone {
        clone.wait()?;
    }
    Ok(fs)
}

/// [`prepare_session_fs`] without waiting for a `clone` workdir: the clone runs
/// alongside the rest of the setup and the caller must [`PendingClone::wait`]
/// (or [`PendingClone::abort`]) before the session takes a turn.
pub fn prepare_session_fs_deferred(
    data_dir: &Path,
    input: &PrepareInput,
) -> Result<(SessionFs, Option<PendingClone>), RigError> {
    let layout = SessionFsLayout::new(data_dir, &input.session_id);
    std::fs::create_dir_all(&layout.session_dir).map_err(|e| {
        RigError::new(format!(
            "cannot create {}: {e}",
            layout.session_dir.display()
        ))
    })?;
    std::fs::create_dir_all(&layout.home_dir)
        .map_err(|e| RigError::new(format!("cannot create {}: {e}", layout.home_dir.display())))?;

    let guest_workdir = match input.guest_workdir.as_deref() {
        Some(path) => {
            // A path inside the home is a home mapping or nothing; that needs
            // the host workdir and the materialized home, checked below.
            if !crate::bwrap::is_inside_guest_home(path) {
                if let Some(reason) = crate::bwrap::guest_workdir_error(path) {
                    return Err(RigError::new(reason));
                }
            }
            path.to_string()
        }
        None => crate::bwrap::GUEST_WORKDIR.to_string(),
    };

    let (workdir_host_path, clone) = prepare_workdir(
        &input.session_id,
        &input.workdir,
        &layout,
        data_dir,
        input.clone_token.as_deref(),
        input.gitlab_host.as_deref(),
    )?;
    // Any early return below must not leave the clone running.
    let mut clone_guard = CloneGuard(clone);

    copy_dir_contents(Path::new(&input.materialize_store_path), &layout.home_dir)
        .map_err(|e| RigError::new(format!("cannot copy materialized home: {e}")))?;
    make_writable(&layout.home_dir)
        .map_err(|e| RigError::new(format!("cannot make home writable: {e}")))?;
    apply_home_copies(&layout.home_dir, &input.root_store_path)?;
    make_writable(&layout.home_dir)
        .map_err(|e| RigError::new(format!("cannot make home writable: {e}")))?;
    if let Some(seed) = &input.home_seed {
        apply_home_seed(&layout.home_dir, seed)?;
    }
    if crate::bwrap::is_inside_guest_home(&guest_workdir) {
        home_mapping_error(&guest_workdir, &workdir_host_path, &layout.home_dir)
            .map_or(Ok(()), |reason| Err(RigError::new(reason)))?;
    }
    // The client-path layout points `$HOME/workdir` at the guest path. bwrap
    // cannot create that link: `/home/agent` is a writable bind of this home, so
    // what bwrap symlinks there persists, and the next spawn fails with
    // "destination exists and is not a symlink". Create it here, where the link
    // is a host-side fact the mounts can rely on.
    crate::bwrap::ensure_workdir_link(&layout.home_dir, &guest_workdir)?;
    std::fs::write(&layout.root_path_file, &input.root_store_path)
        .map_err(|e| RigError::new(format!("cannot write root-path: {e}")))?;

    // Per-session writable Nix store: overlay over the shared store plus a
    // seeded per-session DB. On any failure the session falls back to the
    // read-only shared-store bind (`nix_store_mount` returns `None`).
    let nix_dir = layout.session_dir.join("nix");
    let nix_upper = nix_dir.join("upper");
    let nix_work = nix_dir.join("work");
    let nix_state = nix_dir.join("state");
    let nix_dirs_ok = std::fs::create_dir_all(&nix_upper).is_ok()
        && std::fs::create_dir_all(&nix_work).is_ok()
        && std::fs::create_dir_all(&nix_state).is_ok();
    let (mut nix_upper_s, mut nix_work_s, mut nix_state_s) = (None, None, None);
    if nix_dirs_ok {
        // Seed the session store DB from the shared store's DB (a snapshot).
        let shared_store = nix_store_source(&input.root_store_path);
        if let Some(shared_nix) = Path::new(&shared_store).parent() {
            let shared_db = shared_nix.join("var/nix/db");
            let dest_db = nix_state.join("db");
            if shared_db.exists() && !dest_db.exists() {
                let _ = copy_dir_contents(&shared_db, &dest_db);
            }
        }
        nix_upper_s = Some(nix_upper.to_string_lossy().into_owned());
        nix_work_s = Some(nix_work.to_string_lossy().into_owned());
        nix_state_s = Some(nix_state.to_string_lossy().into_owned());
    }

    let fs = SessionFs {
        home_dir: layout.home_dir.to_string_lossy().into_owned(),
        workdir_host_path,
        guest_workdir,
        root_store_path: input.root_store_path.clone(),
        nix_upper: nix_upper_s,
        nix_work: nix_work_s,
        nix_state: nix_state_s,
        nix_bin: ensure_store_nix(&input.root_store_path),
        materialize_path: Some(input.materialize_store_path.clone()),
    };

    let meta = serde_json::json!({
        "sessionId": input.session_id,
        "workdir": input.workdir,
        "homeDir": fs.home_dir,
        "workdirHostPath": fs.workdir_host_path,
        "guestWorkdir": fs.guest_workdir,
        "rootStorePath": fs.root_store_path,
    });
    std::fs::write(&layout.meta_file, format!("{meta:#}"))
        .map_err(|e| RigError::new(format!("cannot write meta.json: {e}")))?;

    Ok((fs, clone_guard.0.take()))
}

/// Kills a pending clone that was never handed to the caller.
struct CloneGuard(Option<PendingClone>);

impl Drop for CloneGuard {
    fn drop(&mut self) {
        if let Some(clone) = self.0.take() {
            clone.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    #[test]
    fn a_clone_credential_goes_only_to_the_clone_urls_host() {
        let layer = vec![
            ("GITLAB_TOKEN".to_string(), "operator-pat".to_string()),
            ("GITLAB_HOST".to_string(), "gitlab.example.net".to_string()),
        ];
        let none = BTreeMap::new();
        // The operator's token reaches only the operator's GitLab.
        assert_eq!(
            clone_credential("https://gitlab.example.net/g/p.git", &none, &layer),
            (
                Some("operator-pat".into()),
                Some("gitlab.example.net".into())
            )
        );
        assert_eq!(
            clone_credential("https://evil.example/g/p.git", &none, &layer),
            (None, None)
        );
        assert_eq!(
            clone_credential(
                "https://gitlab.example.net@evil.example/p.git",
                &none,
                &layer
            ),
            (None, None)
        );
        // A caller's GitHub token goes to github.com, whatever GITLAB_HOST says.
        let caller: BTreeMap<String, String> = [
            ("GITHUB_TOKEN".to_string(), "gh-pat".to_string()),
            ("GITLAB_TOKEN".to_string(), "caller-pat".to_string()),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            clone_credential("https://github.com/acme/private.git", &caller, &layer),
            (Some("gh-pat".into()), Some("github.com".into()))
        );
        // The caller's own GitLab token goes where the caller points it.
        assert_eq!(
            clone_credential("https://gitlab.com/acme/p.git", &caller, &layer),
            (Some("caller-pat".into()), Some("gitlab.com".into()))
        );
        let env = clone_git_env(Some("gh-pat"), Some("github.com"));
        assert_eq!(env[1].1, "http.https://github.com/.extraHeader");
        assert!(clone_git_env(Some("pat"), None).is_empty());
    }

    use super::*;

    #[test]
    fn clone_url_hardening() {
        for ok in [
            "https://gitlab.com/g/r.git",
            "ssh://git@host/repo",
            "git+ssh://host/repo",
            "file:///tmp/repo",
            "git@host:group/repo.git",
        ] {
            assert!(assert_safe_clone_url(ok).is_ok(), "{ok} should be allowed");
        }
        for bad in ["--upload-pack=evil", "ftp://host/x", "-o", "a b", ""] {
            assert!(
                assert_safe_clone_url(bad).is_err(),
                "{bad} should be rejected"
            );
        }
    }

    #[test]
    fn store_copy_argv_carries_both_feature_tokens() {
        assert_eq!(
            store_copy_argv(
                Path::new("/nix/store/abc-nix/bin/nix"),
                "/nix/store/abc-nix",
                Path::new("/data/store")
            ),
            {
                let mut expected =
                    rig_nix::command::prefix(Path::new("/nix/store/abc-nix/bin/nix"));
                expected.extend(
                    [
                        "copy",
                        "--to",
                        "local?root=/data/store",
                        "/nix/store/abc-nix",
                    ]
                    .into_iter()
                    .map(String::from),
                );
                expected
            }
        );
    }

    #[test]
    fn clone_depth_prefers_the_request_then_the_env() {
        assert_eq!(clone_depth(Some(0), Some("1")), 0);
        assert_eq!(clone_depth(Some(50), None), 50);
        assert_eq!(clone_depth(None, Some("0")), 0);
        assert_eq!(clone_depth(None, Some(" 25 ")), 25);
        assert_eq!(clone_depth(None, Some("nope")), 1);
        assert_eq!(clone_depth(None, None), 1);
    }

    #[test]
    fn clone_ref_hardening() {
        assert!(assert_safe_clone_ref("main").is_ok());
        assert!(assert_safe_clone_ref("--upload-pack=evil").is_err());
        assert!(assert_safe_clone_ref("a b").is_err());
        assert!(assert_safe_clone_ref("").is_err());
    }

    #[test]
    fn resolves_copied_store_paths() {
        assert_eq!(
            resolve_copied_store_path(
                "/data/store/nix/store/aaaa-root",
                "/nix/store/bbbb-tool/bin/tool"
            ),
            "/data/store/nix/store/bbbb-tool/bin/tool"
        );
        assert_eq!(
            resolve_copied_store_path("/nix/store/aaaa-root", "./local"),
            "./local"
        );
    }

    fn prepare(dir: &Path, workdir: &Path) -> PrepareInput {
        PrepareInput {
            session_id: "s1".to_string(),
            workdir: WorkdirSpec::Host {
                path: workdir.to_string_lossy().into_owned(),
            },
            guest_workdir: Some("/home/dev/project".to_string()),
            root_store_path: "/nix/store/root".to_string(),
            materialize_store_path: dir.join("materialize").to_string_lossy().into_owned(),
            clone_token: None,
            gitlab_host: None,
            home_seed: None,
        }
    }

    fn git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .current_dir(dir)
            .status()
            .expect("git");
        assert!(status.success(), "git {args:?}");
    }

    fn clone_input(dir: &Path, url: String) -> PrepareInput {
        std::fs::create_dir_all(dir.join("materialize/workdir")).unwrap();
        PrepareInput {
            workdir: WorkdirSpec::Clone {
                url,
                git_ref: None,
                depth: None,
            },
            ..prepare(dir, dir)
        }
    }

    #[test]
    fn a_root_runtime_clones_https_only() {
        assert!(assert_https_clone_url("https://gitlab.techtailors.net/a/b.git").is_ok());
        for bad in [
            "file:///data/rigdb.sqlite",
            "/data/workdirs/other",
            "http://169.254.169.254/latest",
            "ssh://git@gitlab.techtailors.net/a/b.git",
            "git@gitlab.techtailors.net:a/b.git",
            "ext::sh -c id",
            "fd::3",
            "https::x",
        ] {
            assert!(
                assert_https_clone_url(bad).is_err(),
                "{bad} must be refused"
            );
        }
    }

    #[test]
    fn a_clone_allows_no_transport_but_the_listed_ones() {
        let root = clone_protocol_args(true);
        for setting in [
            "protocol.allow=never",
            "protocol.https.allow=always",
            "protocol.file.allow=never",
        ] {
            assert!(
                root.iter().any(|arg| arg == setting),
                "{setting} in {root:?}"
            );
        }
        assert_eq!(clone_protocols(true), "https");
        for protocols in [clone_protocols(true), clone_protocols(false)] {
            assert!(
                !protocols.split(':').any(|p| p == "ext" || p == "fd"),
                "{protocols}"
            );
        }
    }

    #[test]
    fn a_deferred_clone_finishes_into_the_workdir_on_wait() {
        let dir = tempfile::tempdir().expect("tempdir");
        let origin = dir.path().join("origin");
        std::fs::create_dir_all(&origin).unwrap();
        git(&origin, &["init", "-q"]);
        std::fs::write(origin.join("README.md"), "hi").unwrap();
        git(&origin, &["add", "."]);
        git(&origin, &["commit", "-qm", "init"]);

        let input = clone_input(dir.path(), format!("file://{}", origin.display()));
        let (fs, clone) = prepare_session_fs_deferred(dir.path(), &input).expect("prepare");
        clone
            .expect("a clone workdir hands back its clone")
            .wait()
            .expect("clone");
        assert_eq!(
            std::fs::read_to_string(Path::new(&fs.workdir_host_path).join("README.md")).unwrap(),
            "hi"
        );
    }

    #[test]
    fn a_failed_deferred_clone_fails_on_wait() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = format!("file://{}", dir.path().join("nope").display());
        let input = clone_input(dir.path(), missing.clone());
        let (_, clone) = prepare_session_fs_deferred(dir.path(), &input).expect("prepare");
        let err = clone.expect("clone").wait().expect_err("missing repo");
        assert!(err.message.contains("git clone failed"), "{}", err.message);
        // The blocking entry point reports the same failure.
        let dir2 = tempfile::tempdir().expect("tempdir");
        let input = clone_input(dir2.path(), missing);
        assert!(prepare_session_fs(dir2.path(), &input).is_err());
    }

    #[test]
    fn a_guest_workdir_reaches_the_record_and_the_meta_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        std::fs::create_dir_all(dir.path().join("materialize")).unwrap();
        // The materialized tree always carries the default layout's workdir.
        std::fs::create_dir_all(dir.path().join("materialize/workdir")).unwrap();

        let fs = prepare_session_fs(dir.path(), &prepare(dir.path(), &workdir)).expect("prepare");
        assert_eq!(fs.guest_workdir(), "/home/dev/project");
        assert_eq!(fs.workdir_host_path, workdir.to_string_lossy());
        assert_eq!(
            std::fs::read_link(dir.path().join("sessions/s1/home/workdir")).unwrap(),
            std::path::Path::new("/home/dev/project"),
            "the client-path layout points $HOME/workdir at the guest path"
        );

        let meta: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join("sessions/s1/meta.json")).unwrap(),
        )
        .expect("meta json");
        assert_eq!(meta["guestWorkdir"], "/home/dev/project");
    }

    #[test]
    fn the_default_layout_keeps_the_workdir_placeholder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        std::fs::create_dir_all(dir.path().join("materialize/workdir")).unwrap();
        let mut input = prepare(dir.path(), &workdir);
        input.guest_workdir = None;

        prepare_session_fs(dir.path(), &input).expect("prepare");
        let home_workdir = dir.path().join("sessions/s1/home/workdir");
        assert!(home_workdir.is_dir());
        assert!(
            std::fs::symlink_metadata(&home_workdir)
                .unwrap()
                .file_type()
                .is_dir(),
            "the default layout binds onto a real directory, not a link"
        );
    }

    #[test]
    fn the_workdir_link_is_idempotent_and_replaces_a_placeholder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join("workdir")).unwrap();

        crate::bwrap::ensure_workdir_link(&home, "/home/dev/one").expect("replace the dir");
        assert_eq!(
            std::fs::read_link(home.join("workdir")).unwrap(),
            std::path::Path::new("/home/dev/one")
        );
        // Every spawn calls this; an unchanged link must not be touched.
        crate::bwrap::ensure_workdir_link(&home, "/home/dev/one").expect("idempotent");
        crate::bwrap::ensure_workdir_link(&home, "/home/dev/two").expect("replace the link");
        assert_eq!(
            std::fs::read_link(home.join("workdir")).unwrap(),
            std::path::Path::new("/home/dev/two")
        );
        // The default layout keeps the directory.
        let default_home = dir.path().join("default");
        std::fs::create_dir_all(default_home.join("workdir")).unwrap();
        crate::bwrap::ensure_workdir_link(&default_home, crate::bwrap::GUEST_WORKDIR)
            .expect("default");
        assert!(default_home.join("workdir").is_dir());
    }

    #[test]
    fn a_persistent_workdir_name_is_one_safe_segment() {
        for bad in ["", ".", "..", "a/b", "../escape", "a\\b"] {
            let err = validate_workdir_name(bad).expect_err(bad);
            assert!(
                err.message.contains("one path segment"),
                "{bad}: {}",
                err.message
            );
        }
        assert!(validate_workdir_name("editor").is_ok());
        assert!(validate_workdir_name("t3 slopkit-rig").is_ok());
    }

    #[test]
    fn a_session_without_a_client_path_keeps_the_default_guest_workdir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        std::fs::create_dir_all(dir.path().join("materialize")).unwrap();
        let mut input = prepare(dir.path(), &workdir);
        input.guest_workdir = None;

        let fs = prepare_session_fs(dir.path(), &input).expect("prepare");
        assert_eq!(fs.guest_workdir(), crate::bwrap::GUEST_WORKDIR);
    }

    #[test]
    fn echoing_the_default_guest_workdir_is_accepted() {
        let dir = tempfile::tempdir().expect("tempdir");
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        std::fs::create_dir_all(dir.path().join("materialize")).unwrap();
        let mut input = prepare(dir.path(), &workdir);
        input.guest_workdir = Some(crate::bwrap::GUEST_WORKDIR.to_string());
        let fs = prepare_session_fs(dir.path(), &input).expect("the default path is legal");
        assert_eq!(fs.guest_workdir(), crate::bwrap::GUEST_WORKDIR);
    }

    #[test]
    fn an_unsafe_guest_workdir_is_refused_before_any_mount() {
        let dir = tempfile::tempdir().expect("tempdir");
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        std::fs::create_dir_all(dir.path().join("materialize")).unwrap();
        for bad in ["/etc/rig", "/home/agent/x", "relative", "/"] {
            let mut input = prepare(dir.path(), &workdir);
            input.guest_workdir = Some(bad.to_string());
            let err = prepare_session_fs(dir.path(), &input).expect_err("must refuse");
            assert!(
                err.message.contains("guest workdir"),
                "{bad}: {}",
                err.message
            );
        }
    }

    #[test]
    fn a_home_mapping_may_not_hide_an_entry_of_the_materialized_home() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data = std::fs::canonicalize(dir.path()).unwrap();
        let other = data.join("sessions/h1/home");
        for path in [".t3/w", ".claude/w"] {
            std::fs::create_dir_all(other.join(path)).unwrap();
        }
        // The harness's own home brings `.claude`.
        std::fs::create_dir_all(data.join("materialize/.claude")).unwrap();
        let mapped = |rel: &str| {
            let mut input = prepare(&data, &other.join(rel));
            input.guest_workdir = Some(format!("/home/agent/{rel}"));
            prepare_session_fs(&data, &input)
        };
        let fs = mapped(".t3/w").expect("a path the home does not carry");
        assert_eq!(fs.guest_workdir(), "/home/agent/.t3/w");
        let err = mapped(".claude/w").expect_err("shadows the harness");
        assert!(
            err.message.contains("would hide .claude"),
            "{}",
            err.message
        );
    }

    #[test]
    fn base64_matches_standard_encoding() {
        assert_eq!(base64_encode(b"oauth2:t"), "b2F1dGgyOnQ=");
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"abc"), "YWJj");
    }
}
