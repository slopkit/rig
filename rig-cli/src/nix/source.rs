//! The single place that inspects Nix source text.
//!
//! Nix text is parsed with `rnix` (a real Nix lexer/parser). Never hand-roll
//! comment/string stripping, regexes, or substring scans over Nix here or
//! anywhere else. If a future command needs to read or edit a flake, add a
//! function to this module.

use crate::core::image_ref::ImageKind;

/// Significant (non-trivia) tokens of Nix source: comments and whitespace are
/// dropped, so a marker inside a comment does not count. String contents stay a
/// single `TOKEN_STRING_CONTENT` token, so a marker inside a string does not
/// count either.
fn significant_tokens(text: &str) -> Vec<&str> {
    rnix::tokenize(text)
        .filter(|(kind, _)| !kind.is_trivia())
        .map(|(_, token)| token)
        .collect()
}

/// True when a `flake.nix` uses the rig workspace API (`rig.lib.workspace`).
pub fn flake_uses_workspace_api(text: &str) -> bool {
    significant_tokens(text)
        .windows(5)
        .any(|window| window == ["rig", ".", "lib", ".", "workspace"])
}

/// The artifact kind a top-level flake output declares, if any:
/// `agent = …` or `layer = …`. Used by `rig push` source discovery.
pub fn flake_output_kind(text: &str) -> Option<ImageKind> {
    let tokens = significant_tokens(text);
    tokens.windows(2).find_map(|window| {
        if window[1] != "=" {
            return None;
        }
        match window[0] {
            "agent" => Some(ImageKind::Agent),
            "layer" => Some(ImageKind::Layer),
            _ => None,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_workspace_marker_only_in_code() {
        assert!(flake_uses_workspace_api(
            "outputs = args: args.rig.lib.workspace args;\n"
        ));
        assert!(flake_uses_workspace_api(
            "outputs = args: args.rig . lib . workspace args;\n"
        ));
        assert!(!flake_uses_workspace_api("# rig.lib.workspace\n{}"));
        assert!(!flake_uses_workspace_api("x = \"rig.lib.workspace\";"));
    }

    #[test]
    fn detects_output_kind_from_bindings_not_strings_or_comments() {
        assert_eq!(
            flake_output_kind("outputs = { agent = { name = \"a\"; }; };"),
            Some(ImageKind::Agent)
        );
        assert_eq!(
            flake_output_kind("outputs = { layer = {}; };"),
            Some(ImageKind::Layer)
        );
        assert_eq!(flake_output_kind("outputs = { other = 1; };"), None);
        assert_eq!(flake_output_kind("# agent = 1\n{}"), None);
        assert_eq!(flake_output_kind("x = \"layer =\";"), None);
    }
}
