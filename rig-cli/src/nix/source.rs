//! The single place that inspects Nix source text.
//!
//! Nix text is parsed with `rnix` (a real Nix lexer/parser). Never hand-roll
//! comment/string stripping, regexes, or substring scans over Nix here or
//! anywhere else. If a future command needs to read or edit a flake, add a
//! function to this module.

use rnix::ast::{self, HasEntry};
use rnix::Root;
use rowan::ast::AstNode as _;

use crate::core::error::RigError;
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

/// The literal targets of every `import <path>` application in Nix source.
///
/// Uses the rnix AST: only `import` applied to a path literal (`./x.nix`,
/// `../y.nix`, `/abs`, `<search>`) or a literal string is reported. Text that
/// merely mentions `import` inside a comment or string is never returned.
/// Interpolated paths keep their source spelling so the caller can still apply
/// lexical containment; an argument the AST cannot pin down is skipped.
///
/// Used by `publish` to reject layer imports that escape the layer root.
pub fn import_targets(text: &str) -> Vec<String> {
    let parsed = Root::parse(text);
    let root = parsed.tree();
    let mut targets = Vec::new();
    for node in root.syntax().descendants() {
        let Some(ast::Expr::Apply(apply)) = ast::Expr::cast(node) else {
            continue;
        };
        if !is_import_apply(&apply) {
            continue;
        }
        if let Some(target) = apply.argument().and_then(|arg| literal_target(&arg)) {
            targets.push(target);
        }
    }
    targets
}

/// True when the applied function is the `import` identifier.
fn is_import_apply(apply: &ast::Apply) -> bool {
    matches!(
        apply.lambda(),
        Some(ast::Expr::Ident(ident))
            if ident.ident_token().is_some_and(|token| token.text() == "import")
    )
}

/// The source spelling of a path-valued argument, or a literal string.
fn literal_target(expr: &ast::Expr) -> Option<String> {
    match expr {
        ast::Expr::PathAbs(_)
        | ast::Expr::PathRel(_)
        | ast::Expr::PathHome(_)
        | ast::Expr::PathSearch(_) => Some(expr.syntax().text().to_string()),
        ast::Expr::Str(string) => {
            let mut parts = string.normalized_parts();
            if parts.len() == 1 {
                if let ast::InterpolPart::Literal(literal) = parts.remove(0) {
                    return Some(literal);
                }
            }
            None
        }
        _ => None,
    }
}

/// A name we are willing to write as a flake input attrpath. Mirrors the
/// `INPUT_NAME` guard in `rig/src/lib/add-layer.ts`.
fn is_safe_input_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Insert `inputs."<name>".url = "<url>";` into the root attrset of `text`.
///
/// `rnix` locates the outer `{` and the existing `inputs` entries, so a `{`
/// inside a string or comment cannot confuse it. Rejects a duplicate input and
/// an unsafe name. Returns the edited text; the caller writes it.
pub fn declare_flake_input(text: &str, name: &str, url: &str) -> Result<String, RigError> {
    if !is_safe_input_name(name) {
        return Err(RigError::new(format!("unsafe layer input name '{name}'")));
    }
    let parsed = Root::parse(text);
    let root = parsed.tree();
    let attr_set = match root.expr() {
        Some(ast::Expr::AttrSet(attr_set)) => attr_set,
        _ => return Err(RigError::new("workspace flake is invalid")),
    };
    if has_input(&attr_set, name) {
        return Err(RigError::new(format!(
            "layer input '{name}' is already declared"
        )));
    }
    let Some(l_curly) = attr_set.l_curly_token() else {
        return Err(RigError::new("workspace flake is invalid"));
    };
    let offset = usize::from(l_curly.text_range().end());
    let declaration = format!(
        "\n  inputs.{}.url = {};\n",
        json_string(name),
        json_string(url)
    );
    let mut out = String::with_capacity(text.len() + declaration.len());
    out.push_str(&text[..offset]);
    out.push_str(&declaration);
    out.push_str(&text[offset..]);
    Ok(out)
}

/// True when the root attrset already binds `inputs.<name>…`.
fn has_input(attr_set: &ast::AttrSet, name: &str) -> bool {
    attr_set.attrpath_values().any(|entry| {
        let Some(attrpath) = entry.attrpath() else {
            return false;
        };
        let mut attrs = attrpath.attrs();
        let first = attrs.next().and_then(|attr| attr_name(&attr));
        let second = attrs.next().and_then(|attr| attr_name(&attr));
        first.as_deref() == Some("inputs") && second.as_deref() == Some(name)
    })
}

/// The static name of one attrpath component, if it has one.
fn attr_name(attr: &ast::Attr) -> Option<String> {
    match attr {
        ast::Attr::Ident(ident) => ident.ident_token().map(|token| token.text().to_string()),
        ast::Attr::Str(string) => {
            let mut parts = string.normalized_parts();
            if parts.len() == 1 {
                if let ast::InterpolPart::Literal(literal) = parts.remove(0) {
                    return Some(literal);
                }
            }
            None
        }
        ast::Attr::Dynamic(_) => None,
    }
}

/// Quote a value the way `JSON.stringify` does, for the generated declaration.
fn json_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| format!("\"{value}\""))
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

    #[test]
    fn import_targets_only_reports_real_imports() {
        assert_eq!(
            import_targets("{ x = import ./a.nix; }"),
            vec!["./a.nix".to_string()]
        );
        assert_eq!(
            import_targets("[ (import ../common.nix) (import ./sub/b.nix) ]"),
            vec!["../common.nix".to_string(), "./sub/b.nix".to_string()]
        );
        // Absolute and search paths are reported so containment can reject them.
        assert_eq!(
            import_targets("import /etc/x.nix"),
            vec!["/etc/x.nix".to_string()]
        );
        assert_eq!(
            import_targets("import <nixpkgs>"),
            vec!["<nixpkgs>".to_string()]
        );
        // A literal string argument is preserved; an interpolated path keeps
        // its source spelling so the caller can still apply containment.
        assert_eq!(
            import_targets(r#"import "foo.nix""#),
            vec!["foo.nix".to_string()]
        );
        assert_eq!(
            import_targets(r#"import ./${name}.nix"#),
            vec!["./${name}.nix".to_string()]
        );
        // Comments and strings that mention `import` do not count.
        assert!(import_targets("# import ./nope.nix\n{ x = \"import ./also\"; }").is_empty());
        assert!(import_targets("{ x = builtins.path { path = ./p; }; }").is_empty());
    }

    #[test]
    fn declare_flake_input_inserts_after_root_attrset() {
        let text = "{\n  description = \"rig workspace\";\n  inputs.rig.url = \"git+https://x\";\n  outputs = args: args.rig.lib.workspace args;\n}\n";
        let out = declare_flake_input(
            text,
            "gitlab",
            "https://repo.slopkit.dev/layers/gitlab@latest/flake.tar.gz",
        )
        .unwrap();
        assert_eq!(
            out,
            "{\n  inputs.\"gitlab\".url = \"https://repo.slopkit.dev/layers/gitlab@latest/flake.tar.gz\";\n\n  description = \"rig workspace\";\n  inputs.rig.url = \"git+https://x\";\n  outputs = args: args.rig.lib.workspace args;\n}\n"
        );
    }

    #[test]
    fn declare_flake_input_rejects_a_duplicate_bare_or_quoted() {
        for text in [
            "{\n  inputs.gitlab.url = \"https://old\";\n}\n",
            "{\n  inputs.\"gitlab\".url = \"https://old\";\n}\n",
        ] {
            let err = declare_flake_input(text, "gitlab", "https://new").unwrap_err();
            assert_eq!(err.message, "layer input 'gitlab' is already declared");
        }
    }

    #[test]
    fn declare_flake_input_is_not_fooled_by_braces_in_strings_or_comments() {
        let text = "# a comment with {\n{\n  description = \"a string with { and inputs.gitlab.url\";\n}\n";
        let out = declare_flake_input(text, "gitlab", "https://new").unwrap();
        assert_eq!(
            out,
            "# a comment with {\n{\n  inputs.\"gitlab\".url = \"https://new\";\n\n  description = \"a string with { and inputs.gitlab.url\";\n}\n"
        );
    }

    #[test]
    fn declare_flake_input_rejects_an_unsafe_name() {
        let err = declare_flake_input("{}", "bad.name", "u").unwrap_err();
        assert_eq!(err.message, "unsafe layer input name 'bad.name'");
    }

    #[test]
    fn declare_flake_input_accepts_a_safe_dashed_name() {
        let out = declare_flake_input("{\n}\n", "slack-triggers", "u").unwrap();
        assert_eq!(out, "{\n  inputs.\"slack-triggers\".url = \"u\";\n\n}\n");
    }
}
