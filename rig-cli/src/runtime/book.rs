use crate::core::paths::Paths;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedRuntime {
    pub name: String,
    pub url: String,
    pub token: String,
}

#[derive(Debug, Clone, Default)]
pub struct RuntimeBook {
    pub current: Option<String>,
    pub runtimes: Vec<SavedRuntime>,
}

pub fn load(_paths: &Paths) -> RuntimeBook {
    RuntimeBook::default()
}

pub fn current(book: &RuntimeBook) -> Option<SavedRuntime> {
    book.runtimes
        .iter()
        .find(|e| Some(&e.name) == book.current.as_ref())
        .cloned()
}
