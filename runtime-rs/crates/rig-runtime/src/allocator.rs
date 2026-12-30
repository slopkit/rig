//! The memory allocator of the runtime on Linux.
//!
//! The released runtime is a static musl binary. musl's allocator takes one lock
//! for the whole process, so every thread that allocates or frees waits for the
//! others: 32 clients opening a session at once spent most of their time there.
//! mimalloc gives each thread its own heap.

use mimalloc::MiMalloc;

#[global_allocator]
static ALLOCATOR: MiMalloc = MiMalloc;

/// `mi_option_purge_delay`, which the bindings do not name.
const PURGE_DELAY: libmimalloc_sys::mi_option_t = 15;

/// Give freed memory back to the system at once instead of a second later. Only
/// a thread that allocates again looks at what is due, so after a burst the
/// runtime would keep hundreds of megabytes for as long as it is idle.
///
/// Call it before any other thread starts: setting an option is not thread safe.
pub fn return_freed_memory() {
    // SAFETY: the process has one thread; the option exists, as the test checks.
    unsafe { libmimalloc_sys::mi_option_set(PURGE_DELAY, 0) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The option is a position in a C enum that a new mimalloc may move. It is
    /// the only one whose default is a second.
    #[test]
    fn the_option_is_the_purge_delay() {
        // SAFETY: reads one option; nothing in the tests sets it.
        assert_eq!(unsafe { libmimalloc_sys::mi_option_get(PURGE_DELAY) }, 1000);
    }
}
