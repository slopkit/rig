use std::error::Error;
use std::fmt;

#[derive(Debug)]
pub struct RigError {
    pub message: String,
    pub hint: Option<String>,
}

impl RigError {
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

/// The one conversion from `rig-nix`'s error into rig's. A call site above this
/// crate keeps `?` on a nix call without naming the crate's type.
impl From<rig_nix::Error> for RigError {
    fn from(err: rig_nix::Error) -> Self {
        Self {
            message: err.message,
            hint: err.hint,
        }
    }
}

impl fmt::Display for RigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format())
    }
}

impl Error for RigError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_message_only() {
        assert_eq!(RigError::new("boom").format(), "error: boom");
    }

    #[test]
    fn formats_message_with_hint() {
        assert_eq!(
            RigError::with_hint("boom", "try again").format(),
            "error: boom\nhint: try again"
        );
    }
}
