//! Runtime logging to stderr, prefixed like the TypeScript `[rig-runtime]`.

pub fn runtime_log(message: impl AsRef<str>) {
    #[cfg(test)]
    LINES.with_borrow_mut(|lines| lines.push(message.as_ref().to_string()));
    eprintln!("[rig-runtime] {}", message.as_ref());
}

#[cfg(test)]
thread_local! {
    static LINES: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// What this thread logged since it last asked.
#[cfg(test)]
pub(crate) fn take_lines() -> Vec<String> {
    LINES.take()
}
