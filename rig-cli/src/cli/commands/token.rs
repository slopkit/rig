//! `rig token mint|list|show|revoke` and `rig token secrets set|unset`: JWT
//! runtime tokens and their secret bags on a runner (`/v1/tokens`).
//!
//! The CLI acts with the runner credential it already holds (`--runtime`, a
//! saved runner, or the local runtime). A secret value is read from stdin or a
//! file, never from argv, and is never printed.

use std::io::Read as _;

use reqwest::Method;
use serde_json::{json, Value};

use crate::cli::args::{TokenCmd, TokenSecretsCmd};
use crate::core::async_rt::block_on;
use crate::core::error::RigError;
use crate::core::output::Output;
use crate::core::url::encode_path_segment as encode;
use crate::runtime::client::RuntimeClient;

pub fn dispatch(cmd: &TokenCmd, out: &Output) -> i32 {
    let runtime = match cmd {
        TokenCmd::Mint { runtime, .. }
        | TokenCmd::List { runtime }
        | TokenCmd::Show { runtime, .. }
        | TokenCmd::Revoke { runtime, .. } => runtime.as_deref(),
        TokenCmd::Secrets { cmd } => match cmd {
            TokenSecretsCmd::Set { runtime, .. } | TokenSecretsCmd::Unset { runtime, .. } => {
                runtime.as_deref()
            }
        },
    };
    let client = match crate::cli::commands::session::client(out, runtime) {
        Ok(client) => client,
        Err(code) => return code,
    };
    match run(cmd, &client, out) {
        Ok(()) => 0,
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

fn run(cmd: &TokenCmd, client: &RuntimeClient, out: &Output) -> Result<(), RigError> {
    match cmd {
        TokenCmd::Mint {
            label,
            scopes,
            agents,
            ttl,
            session,
            empty_bag,
            ..
        } => {
            let mut body = json!({});
            if let Some(label) = label {
                body["label"] = json!(label);
            }
            if !scopes.is_empty() {
                body["scopes"] = json!(scopes);
            }
            if !agents.is_empty() {
                body["agents"] = json!(agents);
            }
            if let Some(ttl) = ttl {
                body["ttlMs"] = json!(ttl);
            }
            if let Some(session) = session {
                body["sessionId"] = json!(session);
            }
            if *empty_bag {
                body["copyBag"] = json!(false);
            }
            let minted = block_on(client.tokens_call(Method::POST, "/v1/tokens", Some(body)))?
                .unwrap_or_default();
            if out.json {
                out.print_json(&minted);
            } else {
                out.human(&format!(
                    "minted {}\n{}\n\nThe token is shown once; store it now.",
                    describe(&minted),
                    minted["token"].as_str().unwrap_or_default()
                ));
            }
        }
        TokenCmd::List { .. } => {
            let listed =
                block_on(client.tokens_call(Method::GET, "/v1/tokens", None))?.unwrap_or_default();
            if out.json {
                out.print_json(&listed);
            } else {
                let rows: Vec<String> = listed["tokens"]
                    .as_array()
                    .map(|tokens| tokens.iter().map(row).collect())
                    .unwrap_or_default();
                out.human(&if rows.is_empty() {
                    "no tokens".to_string()
                } else {
                    rows.join("\n")
                });
            }
        }
        TokenCmd::Show { id, .. } => {
            let shown = block_on(client.tokens_call(
                Method::GET,
                &format!("/v1/tokens/{}", encode(id)),
                None,
            ))?
            .unwrap_or_default();
            if out.json {
                out.print_json(&shown);
            } else {
                out.human(&details(&shown));
            }
        }
        TokenCmd::Revoke { id, .. } => {
            let answer = block_on(client.tokens_call(
                Method::DELETE,
                &format!("/v1/tokens/{}", encode(id)),
                None,
            ))?;
            let revoked: Vec<String> = answer
                .as_ref()
                .and_then(|a| a["revoked"].as_array())
                .map(|ids| {
                    ids.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_else(|| vec![id.clone()]);
            // Sessions the revoked tokens created are stopped and archived.
            let sessions: Vec<String> = answer
                .as_ref()
                .and_then(|a| a["sessions"].as_array())
                .map(|ids| {
                    ids.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            if out.json {
                out.print_json(&json!({ "revoked": revoked, "sessions": sessions }));
            } else {
                out.human(&format!("revoked {}", revoked.join(", ")));
                if !sessions.is_empty() {
                    out.human(&format!(
                        "stopped and archived {} session{} it created: {}",
                        sessions.len(),
                        if sessions.len() == 1 { "" } else { "s" },
                        sessions.join(", ")
                    ));
                }
            }
        }
        TokenCmd::Secrets { cmd } => match cmd {
            TokenSecretsCmd::Set {
                id,
                name,
                from_file,
                ..
            } => {
                let value = match from_file {
                    Some(path) => std::fs::read_to_string(path).map_err(|e| {
                        RigError::new(format!("cannot read {}: {e}", path.display()))
                    })?,
                    None => {
                        let mut value = String::new();
                        std::io::stdin()
                            .read_to_string(&mut value)
                            .map_err(|e| RigError::new(format!("cannot read stdin: {e}")))?;
                        // `echo value | rig token secrets set …` adds a newline
                        // nobody means; a file keeps its bytes.
                        value.trim_end_matches(['\n', '\r']).to_string()
                    }
                };
                block_on(client.tokens_call(
                    Method::PUT,
                    &format!("/v1/tokens/{}/secrets/{}", encode(id), encode(name)),
                    Some(json!({ "value": value })),
                ))?;
                if out.json {
                    out.print_json(&json!({ "id": id, "set": name }));
                } else {
                    out.human(&format!("set {name} on {id}"));
                }
            }
            TokenSecretsCmd::Unset { id, name, .. } => {
                block_on(client.tokens_call(
                    Method::DELETE,
                    &format!("/v1/tokens/{}/secrets/{}", encode(id), encode(name)),
                    None,
                ))?;
                if out.json {
                    out.print_json(&json!({ "id": id, "unset": name }));
                } else {
                    out.human(&format!("unset {name} on {id}"));
                }
            }
        },
    }
    Ok(())
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn describe(token: &Value) -> String {
    format!(
        "{} ({})",
        token["id"].as_str().unwrap_or("?"),
        token["label"].as_str().unwrap_or("")
    )
}

/// `id  kind  label  scopes  secrets` — one line per token.
fn row(token: &Value) -> String {
    let mut line = format!(
        "{}  {}  {}  {}",
        token["id"].as_str().unwrap_or("?"),
        token["kind"].as_str().unwrap_or("opaque"),
        token["label"].as_str().unwrap_or(""),
        strings(&token["scopes"]).join(",")
    );
    let secrets = strings(&token["secrets"]);
    if !secrets.is_empty() {
        line.push_str(&format!("  secrets={}", secrets.join(",")));
    }
    if token["revoked"].as_bool() == Some(true) {
        line.push_str("  revoked");
    }
    line
}

fn details(token: &Value) -> String {
    let mut lines = vec![
        format!("id       {}", token["id"].as_str().unwrap_or("?")),
        format!("label    {}", token["label"].as_str().unwrap_or("")),
        format!("scopes   {}", strings(&token["scopes"]).join(", ")),
    ];
    if let Some(parent) = token["parent"].as_str() {
        lines.push(format!("parent   {parent}"));
    }
    if let Some(session) = token["sessionId"].as_str() {
        lines.push(format!("session  {session}"));
    }
    if token["agents"].is_array() {
        lines.push(format!("agents   {}", strings(&token["agents"]).join(", ")));
    }
    match token["expiresAt"].as_i64() {
        Some(at) if at > 0 => lines.push(format!("expires  {at} (Unix ms)")),
        _ => lines.push("expires  never".into()),
    }
    lines.push(format!(
        "secrets  {}",
        strings(&token["secrets"]).join(", ")
    ));
    if token["revoked"].as_bool() == Some(true) {
        lines.push("revoked".into());
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_names_secrets_but_holds_no_value() {
        let token = json!({
            "id": "abc", "kind": "jwt", "label": "acme", "scopes": ["acp", "git"],
            "secrets": ["GITLAB_TOKEN"], "revoked": true,
        });
        assert_eq!(
            row(&token),
            "abc  jwt  acme  acp,git  secrets=GITLAB_TOKEN  revoked"
        );
        assert!(details(&token).contains("secrets  GITLAB_TOKEN"));
    }

    #[test]
    fn ttls_parse_into_milliseconds() {
        use crate::cli::args::parse_ttl;
        assert_eq!(parse_ttl("90s").unwrap(), 90_000);
        assert_eq!(parse_ttl("15m").unwrap(), 900_000);
        assert_eq!(parse_ttl("30d").unwrap(), 2_592_000_000);
        assert_eq!(parse_ttl("10").unwrap(), 10_000);
        assert!(parse_ttl("0s").is_err());
        assert!(parse_ttl("3w").is_err());
        assert!(parse_ttl("soon").is_err());
    }
}
