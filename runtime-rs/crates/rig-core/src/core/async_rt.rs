use std::future::Future;

/// Run a future on a fresh current-thread runtime. Called only by commands
/// that need I/O so trivial commands never pay tokio startup.
pub fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime")
        .block_on(future)
}
