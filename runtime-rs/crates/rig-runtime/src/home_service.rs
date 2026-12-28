//! Keeps the declared service of every used home running
//! ([`rig_runtime_core::homes::HomeService`]).
//!
//! The service is one process that enters the home like a command over SSH: it
//! shares the home's PID namespace and network with what logins start, and has
//! the home token. It starts with the first login, and again when it ends or the
//! runtime restarts. A home nobody was connected to for the declared time is
//! stopped with everything in it; the next login starts it. A home somebody
//! stopped by hand stays stopped until then too.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use futures_util::StreamExt as _;
use rig_runtime_core::homes::{HomeLogins, HomeService};
use rig_runtime_core::lines::next_line;
use rig_runtime_core::session::{SessionRecord, SessionStatus};
use rig_runtime_core::session_ns;

use crate::AppState;

/// How often homes are looked at when nobody logs in.
const TICK: Duration = Duration::from_secs(10);
/// How often the time of use is written while a client stays connected.
const NOTE_USE: Duration = Duration::from_secs(600);
/// The wait before a service that ended starts again: doubled each time it ends
/// within a minute, up to the maximum.
const RESTART_MIN: Duration = Duration::from_secs(1);
const RESTART_MAX: Duration = Duration::from_secs(300);
/// Lines of a service's stderr that reach the runtime log, per start, and how
/// much of each.
const LOG_LINES: usize = 50;
const LOG_LINE_BYTES: usize = 1024;
/// Homes looked after at the same time.
const AT_ONCE: usize = 8;

static LOGGED_IN: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Open connections by the name of the home they logged in to.
fn connections() -> &'static Mutex<HashMap<String, usize>> {
    static ALL: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();
    ALL.get_or_init(Default::default)
}

fn is_connected(home: &SessionRecord) -> bool {
    let all = connections().lock().unwrap_or_else(|e| e.into_inner());
    home.name
        .as_ref()
        .is_some_and(|name| all.contains_key(name))
}

/// One client connected to a home, for as long as this lives.
pub(crate) struct Connected {
    state: AppState,
    home: String,
}

/// Count a client that logged in to the home named `home`, which may not exist
/// yet.
pub(crate) fn connected(state: &AppState, home: String) -> Connected {
    *connections()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(home.clone())
        .or_default() += 1;
    LOGGED_IN.notify_one();
    Connected {
        state: state.clone(),
        home,
    }
}

impl Drop for Connected {
    fn drop(&mut self) {
        {
            let mut all = connections().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(count) = all.get_mut(&self.home) {
                *count -= 1;
                if *count > 0 {
                    return;
                }
                all.remove(&self.home);
            }
        }
        let registry = &self.state.registry;
        if let Ok(Some(home)) = registry.resolve(&self.home) {
            if registry.homes().is_home(&home) {
                note_use(&self.state, &home);
            }
        }
    }
}

fn note_use(state: &AppState, home: &SessionRecord) {
    if let Err(err) = state.registry.mark_home_used(&home.id) {
        tracing::warn!("home {}: {}", home.address(), err.message);
    }
}

/// How long ago somebody was connected to `home`; `None` when nobody noted it.
fn unused_for(home: &SessionRecord, now: DateTime<Utc>) -> Option<Duration> {
    let at = DateTime::parse_from_rfc3339(home.home_used_at.as_deref()?).ok()?;
    Some((now - at.to_utc()).to_std().unwrap_or_default())
}

/// Look after the homes once `recovered` ends: recovery starts the sessions of
/// the last run, and a home must not start over meanwhile.
pub(crate) fn start(state: &AppState, recovered: tokio::task::JoinHandle<()>) {
    if *state.registry.homes() == HomeLogins::default() {
        return;
    }
    let state = state.clone();
    tokio::spawn(async move {
        let _ = recovered.await;
        let mut homes = Homes::default();
        loop {
            homes.tend(&state).await;
            tokio::select! {
                () = LOGGED_IN.notified() => {}
                () = tokio::time::sleep(TICK) => {}
            }
        }
    });
}

/// What this runtime does for its homes.
#[derive(Default)]
struct Homes {
    /// The task that keeps a home's service running, by session id.
    running: HashMap<String, tokio::task::JoinHandle<()>>,
    /// Deleted homes in which something may still run.
    leaving: HashSet<String>,
    /// Homes whose image was checked since this runtime started.
    checked: HashSet<String>,
}

impl Homes {
    async fn tend(&mut self, state: &AppState) {
        let sessions = match state.registry.list_without_secrets() {
            Ok(sessions) => sessions,
            Err(err) => {
                tracing::warn!("cannot look after the homes: {}", err.message);
                return;
            }
        };
        let homes: Vec<&SessionRecord> = sessions
            .iter()
            .map(AsRef::as_ref)
            .filter(|session| state.registry.homes().is_home(session))
            .collect();
        let deleted: Vec<String> = self
            .running
            .keys()
            .filter(|id| !homes.iter().any(|home| home.id == **id))
            .cloned()
            .collect();
        for id in deleted {
            if let Some(task) = self.running.remove(&id) {
                task.abort();
            }
            self.leaving.insert(id);
        }
        // Tried again until nothing is left.
        for id in self.leaving.clone() {
            if end_leftovers(state, &id).await {
                self.leaving.remove(&id);
            }
        }
        crate::homes::revoke_unheld_tokens(state);
        self.running.retain(|_, task| !task.is_finished());
        let mut work = Vec::new();
        for home in homes {
            let task = self.running.remove(&home.id);
            // After a restart of the runtime nothing runs in the home, so this
            // is when it takes a new image.
            let first = is_on(home) && task.is_none() && self.checked.insert(home.id.clone());
            work.push(async move { (home.id.clone(), tend_one(state, home, task, first).await) });
        }
        let tended: Vec<(String, Option<Task>)> = futures_util::stream::iter(work)
            .buffer_unordered(AT_ONCE)
            .collect()
            .await;
        self.running.extend(
            tended
                .into_iter()
                .filter_map(|(id, task)| Some((id, task?))),
        );
    }
}

type Task = tokio::task::JoinHandle<()>;

fn is_on(home: &SessionRecord) -> bool {
    matches!(home.status, SessionStatus::Running | SessionStatus::Idle)
}

/// Look after one home, whose service `task` keeps running. Answers that task,
/// if there is one now. `first` is whether its image was not checked yet.
async fn tend_one(
    state: &AppState,
    home: &SessionRecord,
    task: Option<Task>,
    first: bool,
) -> Option<Task> {
    let connected = is_connected(home);
    let unused = unused_for(home, Utc::now());
    // A home from before the time was kept starts its clock now.
    if unused.is_none() || (connected && unused.is_some_and(|unused| unused > NOTE_USE)) {
        note_use(state, home);
    }
    if !is_on(home) {
        if let Some(task) = task {
            task.abort();
        }
        // The service may have entered while the home was being stopped.
        if session_ns::has_session_namespace(&home.id) {
            end_leftovers(state, &home.id).await;
        }
        return None;
    }
    // Before the update the home may not even declare a service.
    if first && crate::homes::is_outdated(state, home).await {
        if let Err(err) = crate::homes::update(state, home).await {
            tracing::warn!("{}", err.message);
        }
        return None;
    }
    let Some(service) = state
        .registry
        .homes()
        .declaration(home)
        .and_then(|declared| declared.service)
    else {
        return task;
    };
    let limit = Duration::from_millis(service.stop_unused_after_ms);
    // Again: somebody may have logged in while the image was looked up.
    if !connected && !is_connected(home) && unused.is_some_and(|unused| unused > limit) {
        if let Some(task) = task {
            task.abort();
        }
        tracing::info!("home {}: nobody uses it, stopping it", home.address());
        if let Err(err) = state.registry.stop(&home.id).await {
            tracing::warn!("home {}: {}", home.address(), err.message);
        }
        return None;
    }
    Some(
        task.unwrap_or_else(|| tokio::spawn(keep_running(state.clone(), home.id.clone(), service))),
    )
}

/// End every process of the home `id` if it is gone or off. `false` when
/// something is starting or stopping it right now.
async fn end_leftovers(state: &AppState, id: &str) -> bool {
    let Ok(starting) = state.registry.runtime_lock(id).try_lock_owned() else {
        return false;
    };
    let (state, id) = (state.clone(), id.to_string());
    // It gives the processes time to end: not on the async threads.
    tokio::task::spawn_blocking(move || {
        let _starting = starting;
        let over = match state.registry.get(&id) {
            Ok(None) => true,
            Ok(Some(home)) => matches!(
                home.status,
                SessionStatus::Stopped
                    | SessionStatus::Archived
                    | SessionStatus::Recycled
                    | SessionStatus::Failed
            ),
            Err(_) => return false,
        };
        if over {
            session_ns::stop_session_namespace(&id);
        }
        true
    })
    .await
    .unwrap_or(false)
}

/// Run `service` in the home `id` again and again, until the home is gone, off
/// or has no valid owner.
async fn keep_running(state: AppState, id: String, service: HomeService) {
    let mut wait = RESTART_MIN;
    loop {
        let Ok(Some(home)) = state.registry.get(&id) else {
            return;
        };
        if !is_on(&home) || crate::homes::home_token(&state, &id).is_none() {
            return;
        }
        let started = Instant::now();
        match run_once(&state, &home, &service).await {
            Ok(status) => tracing::info!("home {}: its service ended: {status}", home.address()),
            Err(err) => tracing::warn!("home {}: its service: {}", home.address(), err.message),
        }
        if started.elapsed() > Duration::from_secs(60) {
            wait = RESTART_MIN;
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(RESTART_MAX);
    }
}

async fn run_once(
    state: &AppState,
    home: &SessionRecord,
    service: &HomeService,
) -> Result<std::process::ExitStatus, rig_core::core::error::RigError> {
    use rig_core::core::error::RigError;
    let argv = {
        // Entering starts the home's namespaces when it has none, so it takes
        // turns with what stops or deletes the home.
        let starting = state.registry.runtime_lock(&home.id).lock_owned().await;
        let (state, id, command) = (state.clone(), home.id.clone(), service.command.clone());
        // Preparing the entry mounts and mints: not on the async threads.
        tokio::task::spawn_blocking(move || {
            let _starting = starting;
            let home = state
                .registry
                .get(&id)?
                .filter(is_on)
                .ok_or_else(|| RigError::new("the home is off"))?;
            let mut env = crate::ws::shell_env(&home, &crate::ws::session_shell());
            env.extend(crate::homes::runtime_env(&state, &home));
            let binds = crate::homes::entry_binds(&state, &home);
            crate::ws::enter_session(&home, command, env, false, binds)
        })
        .await
        .map_err(|err| RigError::new(format!("cannot enter the home: {err}")))??
        .0
    };
    let mut child = EndWithTask(crate::ws::spawn_piped(&argv)?);
    let child = &mut child.0;
    drop(child.stdin.take());
    if let Some(mut stdout) = child.stdout.take() {
        tokio::spawn(async move {
            let _ = tokio::io::copy(&mut stdout, &mut tokio::io::sink()).await;
        });
    }
    if let Some(stderr) = child.stderr.take() {
        let name = home.address().to_string();
        tokio::spawn(log_lines(stderr, name));
    }
    child
        .wait()
        .await
        .map_err(|err| RigError::new(format!("cannot wait for it: {err}")))
}

/// The entry goes when the task that waits for it does.
struct EndWithTask(tokio::process::Child);

impl Drop for EndWithTask {
    fn drop(&mut self) {
        let _ = self.0.start_kill();
    }
}

/// Copy the first lines a service writes to the runtime log, and read the rest
/// away so it never blocks. The home writes them: they are cut and carry no
/// control characters.
async fn log_lines(stderr: tokio::process::ChildStderr, home: String) {
    let mut stderr = tokio::io::BufReader::new(stderr);
    for _ in 0..LOG_LINES {
        let Ok(Some(line)) = next_line(&mut stderr, LOG_LINE_BYTES).await else {
            return;
        };
        let line: String = String::from_utf8_lossy(&line.bytes)
            .chars()
            .filter(|c| !c.is_control())
            .take(300)
            .collect();
        tracing::info!("home {home}: {line}");
    }
    let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{seed_session_with_fs, tempdir, test_state};

    /// A home of the mapped agent that declares a service, last used at `used`.
    fn seed_home(state: &AppState, name: &str, used: Option<Duration>) -> String {
        let dir = state.data_dir.join(name);
        let (root, home, workdir) = (dir.join("root"), dir.join("home"), dir.join("workdir"));
        for path in [&root, &home, &workdir] {
            std::fs::create_dir_all(path).unwrap();
        }
        std::fs::write(
            root.join("runtime.json"),
            r#"{"home":{"runtimeAccess":true,"service":{"command":["serve"],"stopUnusedAfterMs":3600000}}}"#,
        )
        .unwrap();
        let id = seed_session_with_fs(state, &state.data_dir, &home, &workdir);
        let store = rig_runtime_core::store::SessionStore::open(&state.data_dir).unwrap();
        let mut record = store.get(&id).unwrap().unwrap();
        record.name = Some(name.into());
        record.agent = "desk-env".into();
        record.fs.as_mut().unwrap().materialize_path = Some(root.to_string_lossy().into_owned());
        store.upsert(&record).unwrap();
        if let Some(ago) = used {
            let at = Utc::now() - chrono::Duration::from_std(ago).unwrap();
            let at = at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            store.set_home_used_at(&id, &at).unwrap();
        }
        id
    }

    fn store_delete(state: &AppState, id: &str) {
        let store = rig_runtime_core::store::SessionStore::open(&state.data_dir).unwrap();
        assert!(store.delete(id).unwrap());
    }

    fn status(state: &AppState, id: &str) -> SessionStatus {
        state.registry.get(id).unwrap().unwrap().status
    }

    #[tokio::test]
    async fn a_service_runs_while_its_home_is_used() {
        const LONG: Duration = Duration::from_secs(7200);
        let dir = tempdir().unwrap();
        let state = test_state(dir.path());
        let recent = seed_home(&state, "desk-recent", Some(Duration::from_secs(60)));
        let unknown = seed_home(&state, "desk-unknown", None);
        let old = seed_home(&state, "desk-old", Some(LONG));
        let open = seed_home(&state, "desk-open", Some(LONG));
        let off = seed_home(&state, "desk-off", Some(Duration::from_secs(60)));
        state.registry.stop(&off).await.unwrap();
        let client = connected(&state, "desk-open".into());
        let second = connected(&state, "desk-open".into());

        let mut homes = Homes::default();
        homes
            .checked
            .extend([&recent, &unknown, &old, &open, &off].map(String::clone));
        homes.tend(&state).await;
        let runs = |homes: &Homes, id: &str| homes.running.contains_key(id);
        assert!(runs(&homes, &recent));
        assert!(runs(&homes, &unknown));
        assert!(!runs(&homes, &old));
        assert_eq!(status(&state, &old), SessionStatus::Stopped);
        assert!(runs(&homes, &open), "somebody is connected");
        assert!(!runs(&homes, &off), "stopped by hand");

        let used = |id: &str| {
            let home = state.registry.get(id).unwrap().unwrap();
            unused_for(&home, Utc::now()).is_some_and(|unused| unused < Duration::from_secs(60))
        };
        assert!(used(&unknown), "its clock starts now");
        assert!(used(&open));

        // The service of a deleted home ends.
        store_delete(&state, &recent);
        homes.tend(&state).await;
        assert!(!runs(&homes, &recent));
        assert!(runs(&homes, &unknown));

        // Also when something is starting in it at that moment.
        let starting = state.registry.runtime_lock(&unknown).lock_owned().await;
        store_delete(&state, &unknown);
        for _ in 0..2 {
            homes.tend(&state).await;
            assert!(!runs(&homes, &unknown));
            assert!(homes.leaving.contains(&unknown), "tried again");
        }
        drop(starting);
        homes.tend(&state).await;
        assert!(homes.leaving.is_empty());

        // The last client that leaves starts the clock.
        let store = rig_runtime_core::store::SessionStore::open(&state.data_dir).unwrap();
        let record = store.get(&open).unwrap().unwrap();
        store
            .set_home_used_at(&open, "2020-01-01T00:00:00.000Z")
            .unwrap();
        drop(client);
        assert!(!used(&open));
        assert!(is_connected(&record));
        drop(second);
        assert!(used(&open));
        assert!(!is_connected(&record));
    }
}
