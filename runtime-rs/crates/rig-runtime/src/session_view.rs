//! Keeps the session view of every running home up to date: which sessions it
//! shows. How they are mounted is [`rig_runtime_core::homes::views`].
//!
//! A home shows the workdirs its home token reaches
//! ([`rig_runtime_core::tokens::Token::reaches_session`]), so the view ends
//! when that token does.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use rig_runtime_core::homes::views::{is_entry_name, View, Views, GUEST_SESSIONS, HOME_ENTRY};
use rig_runtime_core::homes::HomeLogins;
use rig_runtime_core::session::{SessionRecord, SessionStatus};
use rig_runtime_core::session_ns;
use rig_runtime_core::tokens::Token;

use crate::AppState;

static VIEWS: OnceLock<Views> = OnceLock::new();
static ENTERED: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// How long a change to a session waits for the ones that follow it.
const SETTLE: Duration = Duration::from_millis(300);
/// How often views are checked without a change: a revoked token changes no
/// session.
const RECHECK: Duration = Duration::from_secs(30);
/// How long a home without a running process keeps its view. An entry opens the
/// view a moment before its process starts.
const LINGER: Duration = Duration::from_secs(60);

/// Mount the views directory and follow the sessions. A runner without homes,
/// or whose runtime is not root, has no views.
pub(crate) fn start(state: &AppState) {
    if *state.registry.homes() == HomeLogins::default() {
        return;
    }
    match Views::prepare(&state.data_dir) {
        Ok(Some(views)) => {
            let _ = VIEWS.set(views);
        }
        Ok(None) => return,
        Err(err) => {
            tracing::warn!("homes have no session view: {}", err.message);
            return;
        }
    }
    let state = state.clone();
    let mut changes = state.registry.changes();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                changed = changes.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
                () = ENTERED.notified() => {}
                () = tokio::time::sleep(RECHECK) => {}
            }
            tokio::time::sleep(SETTLE).await;
            changes.mark_unchanged();
            let state = state.clone();
            if let Err(err) = tokio::task::spawn_blocking(move || update(&state)).await {
                tracing::warn!("session view update failed: {err}");
            }
        }
    });
}

/// The bind that shows the view in an entry into `home`.
pub(crate) fn entry_bind(home: &SessionRecord) -> Option<(String, String)> {
    let views = VIEWS.get()?;
    let on_disk = Path::new(&home.fs.as_ref()?.home_dir).join(HOME_ENTRY);
    // The mount point belongs to the home, which may have put something else
    // there. It then goes without the view instead of failing to start.
    match std::fs::symlink_metadata(&on_disk) {
        Ok(meta) if !meta.is_dir() => {
            tracing::warn!(
                "home {}: no session view, ~/{HOME_ENTRY} is not a directory",
                home.address()
            );
            return None;
        }
        _ => {}
    }
    match views.open(&home.id) {
        Ok(dir) => {
            ENTERED.notify_one();
            Some((dir.to_string_lossy().into_owned(), GUEST_SESSIONS.into()))
        }
        Err(err) => {
            tracing::warn!("home {}: no session view: {}", home.address(), err.message);
            None
        }
    }
}

fn update(state: &AppState) {
    let Some(views) = VIEWS.get() else { return };
    let open = views.open_homes();
    if open.is_empty() {
        return;
    }
    let sessions = match state.registry.list() {
        Ok(sessions) => sessions,
        Err(err) => {
            tracing::warn!("cannot update the session views: {}", err.message);
            return;
        }
    };
    let homes = state.registry.homes();
    for (id, idle) in open {
        let home = sessions.iter().find(|session| session.id == id);
        let running = idle < LINGER || session_ns::has_session_namespace(&id);
        let Some(home) = home.filter(|_| running) else {
            views.close(&id);
            continue;
        };
        let seen_as = home
            .fs
            .as_ref()
            .and_then(|fs| session_ns::session_identity(fs).ok().flatten());
        let Some(seen_as) = seen_as else {
            continue;
        };
        // Without a valid token the view is there and empty.
        let wanted = home
            .home_token
            .as_deref()
            .and_then(|token| state.tokens.validate(token))
            .map(|token| {
                wanted(homes, &state.data_dir, &token, &sessions, |session| {
                    session_ns::session_identity(session.fs.as_ref()?)
                        .ok()
                        .flatten()
                })
            })
            .unwrap_or_default();
        if let Err(err) = views.sync(&id, seen_as, &wanted) {
            tracing::warn!("{}", err.message);
        }
    }
}

/// The workdirs `token`'s home shows, by session name (its id when the name is
/// no file name). Not a home's, and not one inside a home: a session of a
/// program in that home, which has the directory already.
fn wanted(
    homes: &HomeLogins,
    data_dir: &Path,
    token: &Token,
    sessions: &[SessionRecord],
    owner: impl Fn(&SessionRecord) -> Option<session_ns::Identity>,
) -> BTreeMap<String, View> {
    let inside_a_home = |workdir: &Path| {
        sessions
            .iter()
            .filter(|session| homes.is_home(session))
            .filter_map(|home| home.fs.as_ref())
            .any(|fs| {
                workdir.starts_with(&fs.home_dir) || workdir.starts_with(&fs.workdir_host_path)
            })
    };
    sessions
        .iter()
        .filter(|session| {
            !matches!(
                session.status,
                SessionStatus::Creating | SessionStatus::Recycled | SessionStatus::Unbound
            ) && !homes.is_home(session)
                && token.reaches_session(session)
        })
        .filter_map(|session| {
            let workdir = Path::new(&session.fs.as_ref()?.workdir_host_path);
            if !workdir.starts_with(data_dir) || workdir == data_dir || inside_a_home(workdir) {
                return None;
            }
            let name = Some(session.address())
                .filter(|name| is_entry_name(name))
                .unwrap_or(&session.id);
            let view = View {
                workdir: workdir.to_path_buf(),
                owner: owner(session)?,
            };
            Some((name.to_string(), view))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rig_runtime_core::session_fs::SessionFs;
    use session_ns::Identity;

    fn session(id: &str, owner: &str, agent: &str, workdir: &str) -> SessionRecord {
        SessionRecord {
            id: id.into(),
            agent: agent.into(),
            status: SessionStatus::Stopped,
            token_jti: Some(owner.into()),
            fs: Some(SessionFs {
                home_dir: format!("/data/sessions/{id}/home"),
                workdir_host_path: workdir.into(),
                guest_workdir: "/home/agent/workdir".into(),
                root_store_path: String::new(),
                nix_upper: None,
                nix_work: None,
                nix_state: None,
                nix_bin: None,
                materialize_path: None,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn a_home_shows_its_owners_sessions_and_nothing_else() {
        const ME: &str = "0123456789abcdef0123456789abcdef";
        let mut named = session("s1", ME, "dev", "/data/workdirs/one");
        named.name = Some("dev-12".into());
        let mut odd = session("s2", ME, "dev", "/data/workdirs/two");
        odd.name = Some("../x y".into());
        let mut recycled = session("s3", ME, "dev", "/data/workdirs/three");
        recycled.status = SessionStatus::Recycled;
        let sessions = [
            session("home", ME, "desk-env", "/data/workdirs/home"),
            named,
            odd,
            recycled,
            session("s4", "someone-else", "dev", "/data/workdirs/four"),
            session("s5", ME, "dev", "/data/sessions/home/home/.t3/worktrees/a"),
            session("s6", ME, "dev", "/data/workdirs/home/project"),
            session("s7", ME, "dev", "/home/wito/project"),
            session("s8", ME, "dev", "/data"),
        ];
        let token = Token {
            jti: Some("the-home-token".into()),
            delegate_of: Some(ME.into()),
            ..Default::default()
        };
        let homes = HomeLogins::parse("desk=desk-env").unwrap();
        let owner = Identity {
            uid: 2001,
            gid: 2001,
        };
        let shown = wanted(&homes, Path::new("/data"), &token, &sessions, |_| {
            Some(owner)
        });
        let names: Vec<(&str, &str)> = shown
            .iter()
            .map(|(name, view)| (name.as_str(), view.workdir.to_str().unwrap()))
            .collect();
        assert_eq!(
            names,
            [
                ("dev-12", "/data/workdirs/one"),
                ("s2", "/data/workdirs/two")
            ]
        );
    }
}
