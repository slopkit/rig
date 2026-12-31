//! What each listed session uses: its home and root on disk, its processes'
//! memory. Finding out walks every home and reads all of `/proc`, and every
//! open session list asks every 5 s, so all requests share one measurement.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rig_runtime_core::home_mounts::home_tail;
use rig_runtime_core::log::runtime_log;
use rig_runtime_core::session::SessionRecord;
use rig_runtime_core::web::{directory_size_bytes, sessions_rss_bytes};
use tokio::sync::watch;
use tokio::time::Instant;

/// The longest a request waits for a measurement.
const WAIT: Duration = Duration::from_millis(100);
/// The pause after a measurement, in times what it took: however many pages
/// are open, measuring takes at most a tenth of the time.
const PAUSE: u32 = 10;
/// How long after that pause numbers are still shown. Older ones are of a time
/// when nobody looked.
const KEEP: Duration = Duration::from_secs(60);

/// In bytes; `None` where there is nothing to measure.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct SessionUse {
    pub(super) home: Option<u64>,
    pub(super) root: Option<u64>,
    pub(super) memory: Option<u64>,
}

/// By session id. Numbers only: whoever reads them decides first which
/// sessions the visitor sees.
pub(crate) type SessionUses = HashMap<String, SessionUse>;

#[derive(Default)]
pub(crate) struct UseMeter {
    pace: Mutex<Pace>,
    known: watch::Sender<Arc<SessionUses>>,
}

#[derive(Default)]
struct Pace {
    running: bool,
    /// How long the last measurement took, and when it ended.
    took: Duration,
    ended: Option<Instant>,
}

impl UseMeter {
    /// The newest numbers, or none when they are old ([`KEEP`]). Starts
    /// `measure` when none runs and the pause after the last one is over, and
    /// waits a moment for the one that runs, unless the last one took longer.
    pub(super) async fn latest(
        self: &Arc<Self>,
        measure: impl FnOnce() -> SessionUses + Send + 'static,
    ) -> Arc<SessionUses> {
        let (mut known, wait, old) = {
            let mut pace = self.pace.lock().expect("session use pace");
            let pause = pace.took * PAUSE;
            let after = |time| pace.ended.is_none_or(|ended| ended.elapsed() >= time);
            let (due, old) = (after(pause), after(pause + KEEP));
            if due && !pace.running {
                pace.running = true;
                tokio::spawn(self.clone().run(measure, Instant::now()));
            }
            let wait = pace.running && pace.took <= WAIT;
            (self.known.subscribe(), wait, old)
        };
        let measured = wait && tokio::time::timeout(WAIT, known.changed()).await.is_ok();
        if old && !measured {
            return Default::default();
        }
        let uses = known.borrow().clone();
        uses
    }

    /// Whether nothing was ever measured.
    #[cfg(test)]
    pub(super) fn unused(&self) -> bool {
        let pace = self.pace.lock().expect("session use pace");
        !pace.running && pace.ended.is_none()
    }

    /// A task of its own: a visitor that leaves does not stop it.
    async fn run(
        self: Arc<Self>,
        measure: impl FnOnce() -> SessionUses + Send + 'static,
        started: Instant,
    ) {
        let uses = tokio::task::spawn_blocking(measure).await;
        let mut pace = self.pace.lock().expect("session use pace");
        *pace = Pace {
            running: false,
            took: started.elapsed(),
            ended: Some(Instant::now()),
        };
        match uses {
            Ok(uses) => {
                self.known.send_replace(Arc::new(uses));
            }
            Err(err) => runtime_log(format!("cannot measure what the sessions use: {err}")),
        }
    }
}

pub(super) fn measure(sessions: &[impl AsRef<SessionRecord>], proc_root: &Path) -> SessionUses {
    let memory = sessions_rss_bytes(proc_root);
    // Sessions of one image share their root.
    let mut roots: HashMap<&str, Option<u64>> = HashMap::new();
    sessions
        .iter()
        .map(AsRef::as_ref)
        .filter_map(|session| {
            let fs = session.fs.as_ref()?;
            let root = roots
                .entry(&fs.root_store_path)
                .or_insert_with(|| directory_size_bytes(Path::new(&fs.root_store_path)));
            let uses = SessionUse {
                home: directory_size_bytes(Path::new(&fs.home_dir)),
                root: *root,
                memory: home_tail(&fs.home_dir).and_then(|home| memory.get(&home).copied()),
            };
            Some((session.id.clone(), uses))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    fn uses(bytes: u64) -> SessionUses {
        let one = SessionUse {
            home: Some(bytes),
            ..Default::default()
        };
        [("s1".to_string(), one)].into()
    }

    /// A measurement that ends when the test sends its result.
    fn held() -> (mpsc::Sender<u64>, impl FnOnce() -> SessionUses + Send) {
        let (end, ended) = mpsc::channel();
        (end, move || uses(ended.recv().expect("a result")))
    }

    async fn settled(meter: &UseMeter) {
        while meter.pace.lock().unwrap().running {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn requests_share_one_measurement_and_the_pause_after_it() {
        let meter = Arc::new(UseMeter::default());
        let runs = Arc::new(AtomicUsize::new(0));
        let ask = |bytes| {
            let runs = runs.clone();
            meter.latest(move || {
                runs.fetch_add(1, Ordering::SeqCst);
                uses(bytes)
            })
        };
        // The first one takes 50 ms, and the others that come meanwhile wait
        // for it.
        let (end, first) = held();
        let (first, second, third, ()) = tokio::join!(meter.latest(first), ask(8), ask(9), async {
            tokio::time::advance(Duration::from_millis(50)).await;
            end.send(1).unwrap();
        });
        assert_eq!([&*first, &*second, &*third], [&uses(1); 3]);

        tokio::time::advance(Duration::from_millis(499)).await;
        assert_eq!(*ask(2).await, uses(1));
        assert_eq!(runs.load(Ordering::SeqCst), 0, "within 10 times 50 ms");
        tokio::time::advance(Duration::from_millis(1)).await;
        assert_eq!(*ask(3).await, uses(3));
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_measurement_holds_nobody_up_for_long() {
        let meter = Arc::new(UseMeter::default());
        let (end, slow) = held();
        let mut asked = Box::pin(meter.latest(slow));
        assert!((&mut asked).now_or_never().is_none(), "it waits at first");
        tokio::time::advance(Duration::from_millis(150)).await;
        let known = asked.now_or_never().expect("the wait is over");
        assert!(known.is_empty(), "nothing is known yet");
        end.send(1).unwrap();
        settled(&meter).await;

        // The next one is expected to be as slow: the last numbers at once.
        tokio::time::advance(Duration::from_secs(2)).await;
        let (end, slow) = held();
        let known = meter.latest(slow).now_or_never().expect("no wait");
        assert_eq!(*known, uses(1));
        tokio::time::advance(Duration::from_millis(150)).await;
        end.send(2).unwrap();
        settled(&meter).await;

        // Nobody looks for a while: what was known says nothing any more. The
        // measurement that the first look starts goes on until the test ends:
        // one that ended would make the last numbers new again.
        let pause = Duration::from_millis(1500);
        tokio::time::advance(pause + KEEP - WAIT).await;
        let (_end, slow) = held();
        let known = meter.latest(slow).now_or_never().expect("no wait");
        assert_eq!(*known, uses(2));
        tokio::time::advance(WAIT).await;
        let known = meter.latest(|| unreachable!("one is running"));
        assert!(known.now_or_never().expect("no wait").is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_measurement_that_panics_is_tried_again() {
        let meter = Arc::new(UseMeter::default());
        let known = meter.latest(|| panic!("a test")).await;
        assert!(known.is_empty());
        settled(&meter).await;
        assert_eq!(*meter.latest(|| uses(1)).await, uses(1));
    }
}
