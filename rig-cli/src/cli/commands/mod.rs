use std::path::Path;

use crate::core::image_ref::is_image_repo_ref;

/// True when `raw` names a filesystem path rather than an artifact.
pub(crate) fn looks_like_path(raw: &str) -> bool {
    if is_image_repo_ref(raw) {
        return false;
    }
    let path = Path::new(raw);
    path.is_absolute()
        || raw == "."
        || raw == ".."
        || raw.starts_with("./")
        || raw.starts_with("../")
        || raw.contains('/')
}

pub mod acp;
pub mod add;
pub mod attach;
pub mod build;
pub mod card;
pub mod catalog;
pub mod config;
pub mod image_file;
pub mod inspect;
pub mod new;
pub mod nuke;
pub mod overlay;
pub mod publish;
pub mod pull;
pub mod repo;
pub mod rigbox;
pub mod run;
pub mod runner;
pub mod runtime;
pub mod secrets;
pub mod session;
pub mod token;
pub mod transfer;
pub mod update;
pub mod workspace;
