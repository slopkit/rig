//! What "connect an editor" means for each editor.
//!
//! Zed takes custom agents as `agent_servers` entries in `settings.json` and
//! reloads the file when it changes, so rig writes the entry. T3 Code keeps its
//! provider instances in server settings behind a secret store, so rig prints the
//! values its "Local ACP command" wizard asks for instead of editing anything.
//! T3's rows carry no `--agent`: one provider lists the runner's agents in its
//! model picker.

use rig_core::core::error::RigError;
use rig_nix::bin::which_on_path;
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Editor {
    Zed,
    T3,
    None,
}

impl Editor {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "zed" => Some(Self::Zed),
            "t3" | "t3code" | "t3-code" => Some(Self::T3),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    /// The editor a bare `--editor` flag means when the user wrote `auto`.
    pub fn detect() -> Self {
        for (binary, editor) in [("zed", Self::Zed), ("t3code", Self::T3)] {
            if which_on_path(binary).is_some() {
                return editor;
            }
        }
        Self::None
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Zed => "zed",
            Self::T3 => "t3",
            Self::None => "none",
        }
    }
}

/// The ACP command line, with the flags the editor has to pass literally.
pub fn acp_args(agent: Option<&str>, runtime: &str) -> Vec<String> {
    let mut args = vec![
        "acp".to_string(),
        "--runtime".to_string(),
        runtime.to_string(),
    ];
    if let Some(agent) = agent {
        args.push("--agent".to_string());
        args.push(agent.to_string());
    }
    args
}

/// The command line T3 Code runs: one provider for the whole runner, whose
/// model picker lists the runner's agents, so no `--agent`.
pub fn t3_args(runtime: &str) -> Vec<String> {
    acp_args(None, runtime)
}

/// A human command line, quoted for a shell.
pub fn acp_command(agent: Option<&str>, runtime: &str) -> String {
    let mut parts = vec!["rig".to_string()];
    parts.extend(acp_args(agent, runtime).into_iter().map(|arg| {
        if arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:@".contains(c))
        {
            arg
        } else {
            format!("'{arg}'")
        }
    }));
    parts.join(" ")
}

/// Parse a `rig://acp?runtime=…&agent=…&ticket=…` link.
pub fn parse_connect_link(link: &str) -> Option<(String, Option<String>, String)> {
    let query = link.strip_prefix("rig://acp?")?;
    let mut runtime = None;
    let mut agent = None;
    let mut ticket = None;
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "runtime" => runtime = Some(value.into_owned()),
            "agent" => agent = Some(value.into_owned()),
            "ticket" => ticket = Some(value.into_owned()),
            _ => {}
        }
    }
    Some((runtime?, agent, ticket?))
}

/// Add or replace rig's `agent_servers` entry in a Zed settings file.
///
/// Zed allows comments in `settings.json`, and rewriting a file with comments
/// through a JSON round trip would delete them, so a file that does not parse as
/// strict JSON is refused and the caller prints the entry instead.
pub fn merge_zed_settings(
    settings: &str,
    label: &str,
    command: &str,
    args: &[String],
) -> Result<String, RigError> {
    let mut root: Value = if settings.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(settings).map_err(|_| {
            RigError::new(
                "Zed settings are not strict JSON (they may contain comments); \
                 add the entry by hand",
            )
        })?
    };
    let object = root
        .as_object_mut()
        .ok_or_else(|| RigError::new("Zed settings are not a JSON object"))?;
    let servers = object
        .entry("agent_servers")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| RigError::new("agent_servers is not a JSON object"))?;
    servers.insert(
        label.to_string(),
        json!({ "type": "custom", "command": command, "args": args }),
    );
    serde_json::to_string_pretty(&root)
        .map(|text| format!("{text}\n"))
        .map_err(|e| RigError::new(format!("cannot serialize Zed settings: {e}")))
}

/// What the T3 Code wizard asks for, as label/value rows.
pub fn t3_fields(command: &str, args: &[String]) -> Vec<(String, String)> {
    let mut fields = vec![("Executable".to_string(), command.to_string())];
    for (index, arg) in args.iter().enumerate() {
        fields.push((format!("Argument {}", index + 1), arg.clone()));
    }
    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connect_link_round_trips() {
        // The runtime page builds this link (page_detail.rs); the CLI only reads it.
        let link = "rig://acp?runtime=https%3A%2F%2Fr.example&agent=deepwriter&ticket=t-1";
        let (runtime, agent, ticket) = parse_connect_link(link).expect("parse");
        assert_eq!(runtime, "https://r.example");
        assert_eq!(agent.as_deref(), Some("deepwriter"));
        assert_eq!(ticket, "t-1");
    }

    #[test]
    fn a_link_without_a_runtime_or_ticket_is_refused() {
        assert!(parse_connect_link("rig://acp?agent=a").is_none());
        assert!(parse_connect_link("https://example.com").is_none());
    }

    #[test]
    fn the_command_line_is_what_the_snippet_shows() {
        let command = acp_command(Some("deepwriter"), "https://r.example");
        assert_eq!(
            command,
            "rig acp --runtime https://r.example --agent deepwriter"
        );
        assert_eq!(
            acp_args(Some("a"), "u"),
            vec!["acp", "--runtime", "u", "--agent", "a"]
        );
    }

    #[test]
    fn zed_settings_gain_an_entry_without_losing_the_rest() {
        let merged = merge_zed_settings(
            r#"{"theme":"One Dark","agent_servers":{"other":{"command":"x"}}}"#,
            "rig deepwriter",
            "rig",
            &[
                "acp".to_string(),
                "--agent".to_string(),
                "deepwriter".to_string(),
            ],
        )
        .expect("merge");
        let value: Value = serde_json::from_str(&merged).expect("json");
        assert_eq!(value["theme"], json!("One Dark"));
        assert_eq!(value["agent_servers"]["other"]["command"], json!("x"));
        assert_eq!(
            value["agent_servers"]["rig deepwriter"]["command"],
            json!("rig")
        );
        assert_eq!(
            value["agent_servers"]["rig deepwriter"]["args"],
            json!(["acp", "--agent", "deepwriter"])
        );
    }

    #[test]
    fn zed_settings_with_comments_are_refused_rather_than_rewritten() {
        let err = merge_zed_settings("// my settings\n{\"theme\":\"x\"}", "rig", "rig", &[])
            .expect_err("comments");
        assert!(err.message.contains("comments"), "{}", err.message);
    }

    #[test]
    fn an_empty_settings_file_is_a_valid_target() {
        let merged = merge_zed_settings("", "rig", "rig", &["acp".to_string()]).expect("merge");
        let value: Value = serde_json::from_str(&merged).expect("json");
        assert_eq!(value["agent_servers"]["rig"]["command"], json!("rig"));
    }

    #[test]
    fn t3_rows_leave_the_agent_to_the_model_picker() {
        let fields = t3_fields("rig", &t3_args("https://r.example"));
        assert_eq!(
            fields,
            vec![
                ("Executable".to_string(), "rig".to_string()),
                ("Argument 1".to_string(), "acp".to_string()),
                ("Argument 2".to_string(), "--runtime".to_string()),
                ("Argument 3".to_string(), "https://r.example".to_string()),
            ]
        );
    }

    #[test]
    fn t3_gets_one_row_per_argument() {
        let fields = t3_fields(
            "rig",
            &["acp".to_string(), "--agent".to_string(), "x".to_string()],
        );
        assert_eq!(fields[0], ("Executable".to_string(), "rig".to_string()));
        assert_eq!(fields[1], ("Argument 1".to_string(), "acp".to_string()));
        assert_eq!(fields[3], ("Argument 3".to_string(), "x".to_string()));
    }

    #[test]
    fn editors_parse_by_the_names_people_type() {
        assert_eq!(Editor::parse("zed"), Some(Editor::Zed));
        assert_eq!(Editor::parse("T3Code"), Some(Editor::T3));
        assert_eq!(Editor::parse("none"), Some(Editor::None));
        assert_eq!(Editor::parse("vscode"), None);
    }
}
