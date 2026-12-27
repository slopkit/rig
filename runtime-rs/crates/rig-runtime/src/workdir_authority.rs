//! The home mapping that lets a session work in a directory of its owner's
//! personal home.
//!
//! An editor whose server runs in the home keeps its worktrees there, so the
//! ACP `cwd` it sends is a path inside `/home/agent`. When the caller owns a
//! home that declares `workspace`, that cwd becomes a `host` workdir on the
//! home's directory, which the runtime computes and checks itself: who may ask for
//! any other `host` workdir stays `session_ns::host_workdir_refusal`'s call.

use std::path::Path;

use rig_runtime_core::bwrap::GUEST_HOME;
use rig_runtime_core::homes::{is_own_home_token, HomeLogins};
use rig_runtime_core::session::{SessionRecord, SessionStatus};
use rig_runtime_core::sessions::SessionRegistry;
use rig_runtime_core::tokens::Token;

/// A session's workdir inside its owner's home session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MappedWorkdir {
    /// The home session `H`.
    pub home_session: String,
    /// `$RIG_DATA_DIR/sessions/<H>/home/<rel>`, or for `workdir[/<rel>]` the
    /// persistent workdir `H` has mounted there, `workdirs/<name>[/<rel>]`.
    pub host_path: String,
}

/// The home mapping for a `session/new` whose `cwd` lies inside the agent
/// home: `Ok(None)` when none applies (the usual cwd rules decide), an error
/// when one applies and the path is not usable.
///
/// It applies when `cwd` is `/home/agent/<rel>` with `<rel>` not empty and
/// `token` has a home ([`home_of`]). The workdir becomes the directory `H`
/// sees at that path: `home/<rel>`, or below `~/workdir` a directory of `H`'s
/// own workdir, which is a mount and not in the home on disk. It must exist
/// and be reached without a symlink or `..`.
pub(crate) fn home_mapping(
    token: &Token,
    registry: &SessionRegistry,
    cwd: &str,
) -> Result<Option<MappedWorkdir>, String> {
    let Some(rel) = cwd
        .strip_prefix(&format!("{GUEST_HOME}/"))
        .filter(|rel| !rel.is_empty())
    else {
        return Ok(None);
    };
    let Some(home) = home_of(token, registry)? else {
        return Ok(None);
    };
    map_into(&home, rel, cwd).map(Some)
}

/// The home session `token` works from: the one home with a `workspace` it
/// owns. Several are ambiguous, so none is picked.
///
/// A home token resolves to the home that holds it. Any other token
/// resolves to the home its owner id owns ([`HomeLogins::owns`]),
/// so the administrative token, which reaches every session, owns only the
/// homes it created. A home token delegating to the same owner counts as that
/// owner.
pub(crate) fn home_of(
    token: &Token,
    registry: &SessionRegistry,
) -> Result<Option<SessionRecord>, String> {
    let homes = registry.homes();
    let sessions = registry.list().map_err(|err| err.message)?;
    if token.delegate_of().is_some() {
        if let Some(own) = sessions
            .iter()
            .find(|session| is_own_home_token(token, session) && is_workspace(homes, session))
        {
            return Ok(Some(own.clone()));
        }
    }
    let mut owned = sessions
        .into_iter()
        .filter(|session| homes.owns(token, session) && is_workspace(homes, session));
    let Some(home) = owned.next() else {
        return Ok(None);
    };
    if owned.next().is_some() {
        return Err(format!(
            "this token owns more than one home session, so a cwd in {GUEST_HOME} names no \
             single home; pass _meta.rig.workdir"
        ));
    }
    Ok(Some(home))
}

fn is_workspace(homes: &HomeLogins, session: &SessionRecord) -> bool {
    !matches!(
        session.status,
        SessionStatus::Recycled | SessionStatus::Unbound | SessionStatus::Failed
    ) && homes
        .declaration(session)
        .is_some_and(|home| home.workspace)
}

fn map_into(home: &SessionRecord, rel: &str, cwd: &str) -> Result<MappedWorkdir, String> {
    if rel
        .split('/')
        .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(format!("cwd must be a normalized path: {cwd}"));
    }
    let fs = home
        .fs
        .as_ref()
        .ok_or_else(|| format!("home session {} has no filesystem", home.id))?;
    // `~/workdir` in the home is the bind of its workdir; the directory of
    // that name in the home on disk is only the empty mount point.
    let (tree, below) = match rel.split_once('/') {
        Some(("workdir", below)) => (&fs.workdir_host_path, below),
        // The mount itself: a directory only the runtime creates and names.
        None if rel == "workdir" => {
            return Ok(MappedWorkdir {
                home_session: home.id.clone(),
                host_path: fs.workdir_host_path.clone(),
            })
        }
        _ => (&fs.home_dir, rel),
    };
    // The home's processes change its tree at will: walk it by descriptor,
    // refusing a link at any component, and never resolve the path.
    let root = rig_runtime_core::beneath::Root::open(Path::new(tree))
        .map_err(|err| format!("home session {} has no {tree}: {err}", home.id))?;
    root.open_dir(Path::new(below))
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => format!("cwd {cwd} does not exist in the home session"),
            _ => format!(
                "cwd {cwd} is not a directory of the home session reached without a link: {err}"
            ),
        })?;
    Ok(MappedWorkdir {
        home_session: home.id.clone(),
        host_path: Path::new(tree).join(below).to_string_lossy().into_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rig_runtime_core::store::SessionStore;

    fn registry(dir: &Path) -> std::sync::Arc<SessionRegistry> {
        let registry = SessionRegistry::new(
            dir,
            dir,
            rig_runtime_core::sessions::LifecycleDefaults {
                idle_timeout_ms: 0,
                recycle_after_ms: 0,
            },
        )
        .expect("registry");
        registry.set_homes(HomeLogins::parse("desk=desk-env").expect("logins"));
        registry
    }

    fn seed(dir: &Path, record: &SessionRecord) {
        SessionStore::open(dir)
            .expect("store")
            .upsert(record)
            .expect("seed");
    }

    /// An opaque, non-administrative token with `session:create` and `acp`.
    fn holder(id: &str) -> Token {
        Token {
            scopes: vec!["session:create".to_string(), "acp".to_string()],
            opaque_id: Some(id.to_string()),
            ..Token::default()
        }
    }

    fn record(id: &str, agent: &str, home: &Path) -> SessionRecord {
        let mut record = SessionRecord::new(
            id.to_string(),
            Some(id.to_string()),
            agent.to_string(),
            "nix".to_string(),
            "2026-12-23T00:00:00.000Z".to_string(),
        );
        record.status = SessionStatus::Running;
        record.fs = Some(rig_runtime_core::session_fs::SessionFs {
            home_dir: home.to_string_lossy().into_owned(),
            workdir_host_path: home.join("workdir").to_string_lossy().into_owned(),
            guest_workdir: rig_runtime_core::bwrap::GUEST_WORKDIR.to_string(),
            root_store_path: "/nix/store/root".to_string(),
            nix_upper: None,
            nix_work: None,
            nix_state: None,
            nix_bin: None,
            // What the image declares, beside the home the session writes.
            materialize_path: Some(home.with_extension("agent").to_string_lossy().into_owned()),
        });
        let agent_dir = home.with_extension("agent");
        std::fs::create_dir_all(&agent_dir).expect("agent dir");
        std::fs::write(
            agent_dir.join("runtime.json"),
            r#"{"home":{"workspace":true}}"#,
        )
        .expect("runtime.json");
        record
    }

    #[test]
    fn a_cwd_inside_the_home_maps_onto_the_home_session() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("sessions/h1/home");
        std::fs::create_dir_all(home.join(".t3/worktrees/p/t1")).unwrap();
        let home_record = record("h1", "desk-env", &home);
        let mapped = map_into(
            &home_record,
            ".t3/worktrees/p/t1",
            "/home/agent/.t3/worktrees/p/t1",
        )
        .expect("mapped");
        assert_eq!(mapped.home_session, "h1");
        assert_eq!(
            mapped.host_path,
            home.join(".t3/worktrees/p/t1").to_string_lossy()
        );
    }

    /// `~/workdir`, where an SSH login lands, is a mount of the home's
    /// persistent workdir: a project there is not in the home on disk.
    #[test]
    fn a_cwd_below_the_homes_workdir_maps_onto_that_workdir() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("sessions/h1/home");
        // The empty mount point the home has on disk.
        std::fs::create_dir_all(home.join("workdir")).unwrap();
        std::fs::create_dir_all(home.join("workdir-2")).unwrap();
        let workdir = dir.path().join("workdirs/h1");
        std::fs::create_dir_all(workdir.join("test")).unwrap();
        std::os::unix::fs::symlink(&home, workdir.join("link")).unwrap();
        let mut home_record = record("h1", "desk-env", &home);
        home_record.fs.as_mut().unwrap().workdir_host_path = workdir.to_string_lossy().into_owned();
        let map = |rel: &str| map_into(&home_record, rel, &format!("/home/agent/{rel}"));
        let host = |rel: &str| map(rel).expect(rel).host_path;
        assert_eq!(host("workdir/test"), workdir.join("test").to_string_lossy());
        assert_eq!(host("workdir"), workdir.to_string_lossy());
        // Only the component `workdir` is the mount.
        assert_eq!(host("workdir-2"), home.join("workdir-2").to_string_lossy());
        for rel in ["workdir/missing", "workdir/link", "workdir/../.."] {
            assert!(map(rel).is_err(), "{rel} must be refused");
        }
    }

    #[test]
    fn a_mapping_cannot_escape_the_home() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("sessions/h1/home");
        std::fs::create_dir_all(home.join(".t3")).unwrap();
        std::fs::create_dir_all(dir.path().join("elsewhere")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("elsewhere"), home.join(".t3/out")).unwrap();
        std::os::unix::fs::symlink(home.join(".t3"), home.join("inside")).unwrap();
        let home_record = record("h1", "desk-env", &home);
        for (rel, why) in [
            (".t3/../..", "dot-dot"),
            (".t3/out", "symlink out"),
            ("inside", "symlink inside the home"),
            (".t3/missing", "missing"),
            (".t3//x", "empty segment"),
        ] {
            assert!(
                map_into(&home_record, rel, &format!("/home/agent/{rel}")).is_err(),
                "{why} must be refused"
            );
        }
    }

    #[test]
    fn a_token_maps_only_into_a_home_it_reaches() {
        let dir = tempfile::tempdir().unwrap();
        let registry = registry(dir.path());
        let home = dir.path().join("sessions/h1/home");
        std::fs::create_dir_all(home.join(".t3/w")).unwrap();
        let mut home_record = record("h1", "desk-env", &home);
        home_record.creator_token = Some("owner".to_string());
        seed(dir.path(), &home_record);

        let owner = holder("owner");
        let stranger = holder("stranger");
        let mapped = home_mapping(&owner, &registry, "/home/agent/.t3/w")
            .expect("ok")
            .expect("mapped");
        assert_eq!(mapped.home_session, "h1");
        assert_eq!(
            home_mapping(&stranger, &registry, "/home/agent/.t3/w").expect("ok"),
            None
        );
        // Outside the home, or the home itself: the usual rules decide.
        assert_eq!(
            home_mapping(&owner, &registry, "/home/dev/p").expect("ok"),
            None
        );
        assert_eq!(
            home_mapping(&owner, &registry, "/home/agent/").expect("ok"),
            None
        );
    }

    #[test]
    fn a_session_of_another_agent_is_no_home() {
        let dir = tempfile::tempdir().unwrap();
        let registry = registry(dir.path());
        let home = dir.path().join("sessions/s1/home");
        std::fs::create_dir_all(home.join(".t3/w")).unwrap();
        let mut other = record("s1", "claude", &home);
        other.creator_token = Some("owner".to_string());
        seed(dir.path(), &other);
        let owner = holder("owner");
        assert_eq!(
            home_mapping(&owner, &registry, "/home/agent/.t3/w").expect("ok"),
            None
        );
    }

    /// The home token `rig acp` holds inside the home maps into that home; a
    /// token that merely reaches every session (the administrative one, or a
    /// home token of the administrative owner) owns no other holder's home.
    #[test]
    fn a_home_token_maps_into_its_own_home() {
        let dir = tempfile::tempdir().unwrap();
        let registry = registry(dir.path());
        for (id, owner, home_jti) in [("h1", "j-one", "j-home-1"), ("h2", "j-two", "j-home-2")] {
            let home = dir.path().join(format!("sessions/{id}/home"));
            std::fs::create_dir_all(home.join(".t3/w")).unwrap();
            let mut record = record(id, "desk-env", &home);
            record.token_jti = Some(owner.to_string());
            record.home_token_jti = Some(home_jti.to_string());
            seed(dir.path(), &record);
        }
        let delegate = Token {
            scopes: vec!["session:create".into(), "acp".into()],
            jti: Some("j-home-2".into()),
            delegate_of: Some("j-two".into()),
            ..Token::default()
        };
        let mapped = home_mapping(&delegate, &registry, "/home/agent/.t3/w")
            .expect("ok")
            .expect("mapped");
        assert_eq!(mapped.home_session, "h2");
        let admin = Token::administrative();
        assert_eq!(
            home_mapping(&admin, &registry, "/home/agent/.t3/w").expect("ok"),
            None
        );
    }
}
