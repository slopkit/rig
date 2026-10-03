//! Shared `secretspec` crate helpers for session secret resolution.
//!
//! Both [`super::secrets`] (`rig secrets check` + the `session create` pre-check)
//! and [`super::secrets_s3`] (`rig publish` credentials) resolve named values and
//! format crate errors the same way; those helpers live here.

use secretspec::{NamedResolution, ResolvedSecret, SecretSpecError, Secrets};

use crate::core::error::RigError;

/// Resolve one name on the active surface. Missing and undeclared names are
/// `None`; a genuine provider/configuration failure becomes a `RigError`.
pub fn resolve_named_text(spec: &Secrets, name: &str) -> Result<Option<String>, RigError> {
    match spec.resolve_named(name).map_err(format_error)? {
        NamedResolution::Resolved(secret) => resolved_text(secret),
        NamedResolution::Missing { .. } | NamedResolution::Undeclared => Ok(None),
    }
}

/// A resolved secret is either an inline value or, for `as_path`, a file whose
/// contents hold the value. Empty values count as absent.
pub fn resolved_text(secret: ResolvedSecret) -> Result<Option<String>, RigError> {
    if secret.as_path {
        let Some(path) = secret.path else {
            return Ok(None);
        };
        let contents = std::fs::read_to_string(&path).map_err(|e| {
            RigError::new(format!("cannot read secretspec value file '{path}': {e}"))
        })?;
        Ok(non_empty(contents))
    } else {
        Ok(secret.value.and_then(non_empty))
    }
}

/// First line of a secretspec error.
pub fn first_line(error: &SecretSpecError) -> String {
    error
        .to_string()
        .lines()
        .next()
        .unwrap_or_default()
        .to_string()
}

/// A `RigError` carrying the first line of a secretspec error.
pub fn format_error(error: SecretSpecError) -> RigError {
    RigError::new(first_line(&error))
}

fn non_empty(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}
