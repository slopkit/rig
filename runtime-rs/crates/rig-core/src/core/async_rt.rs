use std::future::Future;
use std::sync::OnceLock;

use tokio::runtime::{Builder, Runtime};
use tokio::task::JoinHandle;

/// The process-wide tokio runtime.
///
/// A fresh runtime per `block_on` call drops the I/O driver out from under
/// pooled `reqwest` connections created during an earlier call, so a later
/// request that reuses one fails with "error sending request". One runtime per
/// process keeps those connections alive. `Runtime::block_on` may be called
/// concurrently from several plain threads (the publish layer workers).
fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("build tokio runtime")
    })
}

/// Run a future on the shared runtime. Called only by commands that need I/O so
/// trivial commands never pay tokio startup.
pub fn block_on<F: Future>(future: F) -> F::Output {
    runtime().block_on(future)
}

/// Start a future on the shared runtime and return at once. It stops where it
/// is when the process exits, so wait on the handle for work that has to finish.
pub fn spawn<F>(future: F) -> JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    runtime().spawn(future)
}
