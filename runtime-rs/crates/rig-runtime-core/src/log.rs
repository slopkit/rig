//! Runtime logging to stderr, prefixed like the TypeScript `[rig-runtime]`.

pub fn runtime_log(message: impl AsRef<str>) {
    eprintln!("[rig-runtime] {}", message.as_ref());
}
