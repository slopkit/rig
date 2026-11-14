//! What a failed nix call reports.
//!
//! The crate cannot hold rig's error type: the dependency runs one way, from
//! rig into `rig-nix`. This is the same two fields with the same formatting, so a
//! moved body that builds a message reads as it did, and rig keeps the single
//! `From<rig_nix::Error> for RigError` that turns it into the error the CLI
//! prints.

use std::fmt;

#[derive(Debug)]
pub struct Error {
    pub message: String,
    pub hint: Option<String>,
}

impl Error {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            hint: None,
        }
    }

    pub fn with_hint(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            hint: Some(hint.into()),
        }
    }

    pub fn format(&self) -> String {
        match &self.hint {
            Some(hint) => format!("error: {}\nhint: {}", self.message, hint),
            None => format!("error: {}", self.message),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format())
    }
}

impl std::error::Error for Error {}
