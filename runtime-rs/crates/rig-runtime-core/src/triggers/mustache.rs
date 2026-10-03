//! Minimal Mustache for trigger templates with **identity escaping**.
//!
//! The TypeScript runtime calls `Mustache.render(..., { escape: v => String(v) })`
//! — every `{{ }}` is raw, so prompt files, HMAC messages, and respond bodies
//! are never HTML-escaped. This renderer supports variables + dotted paths,
//! triple-braced variables, sections, and inverted sections. (ramhorns was
//! evaluated first: it cannot consume dynamic JSON without a custom
//! `Content`/`ContentSequence` implementation, and its `{{ }}` is HTML-escaped.)

use serde_json::Value;

pub fn render_template(template: &str, root: &Value) -> String {
    let mut out = String::with_capacity(template.len());
    let contexts = vec![root.clone()];
    render_block(template, &contexts, &mut out);
    out
}

fn render_block(template: &str, contexts: &[Value], out: &mut String) {
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        // Triple-braced never escapes (already identity, kept for parity).
        if let Some(body) = after.strip_prefix('{') {
            let Some(end) = body.find("}}}") else {
                out.push_str(&rest[start..]);
                return;
            };
            let name = body[..end].trim();
            write_value(lookup(contexts, name), out);
            rest = &body[end + 3..];
            continue;
        }
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            return;
        };
        let tag = after[..end].trim();
        let after_tag = &after[end + 2..];
        match tag.chars().next() {
            Some('!') => {}
            Some('#') | Some('^') => {
                let name = tag[1..].trim();
                let inverted = tag.starts_with('^');
                let (body, tail) = match split_section(after_tag, name) {
                    Some(parts) => parts,
                    None => {
                        out.push_str(&rest[start..]);
                        return;
                    }
                };
                render_section(contexts, name, inverted, body, out);
                rest = tail;
                continue;
            }
            Some('/') => { /* handled by the matching open tag */ }
            _ => write_value(lookup(contexts, tag), out),
        }
        rest = after_tag;
    }
    out.push_str(rest);
}

/// Split a section body from its closing `{{/name}}`, honoring nesting.
fn split_section<'a>(input: &'a str, name: &str) -> Option<(&'a str, &'a str)> {
    let mut depth = 1usize;
    let mut rest = input;
    let mut cursor = 0usize;
    while let Some(start) = input[cursor..].find("{{") {
        let at = cursor + start;
        let after = &input[at + 2..];
        let end = after.find("}}")? + at + 2;
        let tag = input[at + 2..end].trim();
        if tag.starts_with('#') || tag.starts_with('^') {
            depth += 1;
        } else if let Some(close) = tag.strip_prefix('/') {
            depth -= 1;
            if depth == 0 {
                if close.trim() != name {
                    // Mismatched close: treat as not found.
                    return None;
                }
                return Some((&input[..at], &input[end + 2..]));
            }
        }
        cursor = end + 2;
    }
    let _ = &mut rest;
    None
}

fn render_section(contexts: &[Value], name: &str, inverted: bool, body: &str, out: &mut String) {
    let value = lookup(contexts, name).cloned().unwrap_or(Value::Null);
    let truthy = is_truthy(&value);
    if inverted {
        if !truthy {
            render_block(body, contexts, out);
        }
        return;
    }
    if !truthy {
        return;
    }
    match value {
        Value::Array(items) => {
            for item in items {
                let mut nested = contexts.to_vec();
                nested.push(item);
                render_block(body, &nested, out);
            }
        }
        Value::Bool(true) => render_block(body, contexts, out),
        other => {
            let mut nested = contexts.to_vec();
            nested.push(other);
            render_block(body, &nested, out);
        }
    }
}

fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::String(value) => !value.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
        Value::Number(_) => true,
    }
}

fn lookup<'a>(contexts: &'a [Value], name: &str) -> Option<&'a Value> {
    if name == "." {
        return contexts.last();
    }
    for context in contexts.iter().rev() {
        let mut current = context;
        let mut found = true;
        for part in name.split('.') {
            match current {
                Value::Object(map) => match map.get(part) {
                    Some(next) => current = next,
                    None => {
                        found = false;
                        break;
                    }
                },
                _ => {
                    found = false;
                    break;
                }
            }
        }
        if found {
            return Some(current);
        }
    }
    None
}

fn write_value(value: Option<&Value>, out: &mut String) {
    match value {
        None | Some(Value::Null) => {}
        Some(Value::String(text)) => out.push_str(text),
        Some(Value::Bool(value)) => out.push_str(if *value { "true" } else { "false" }),
        Some(Value::Number(number)) => out.push_str(&number.to_string()),
        Some(other) => out.push_str(&other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn renders_identity_escaped_variables() {
        let ctx = json!({"payload": {"team_id": "T1", "event": {"channel": "C2"}}});
        assert_eq!(
            render_template("{{payload.team_id}}-{{payload.event.channel}}", &ctx),
            "T1-C2"
        );
        // No HTML escaping: Slack mention text survives.
        let ctx = json!({"payload": {"text": "<@U1> & \"hi\""}});
        assert_eq!(render_template("{{payload.text}}", &ctx), "<@U1> & \"hi\"");
        assert_eq!(
            render_template("{{{payload.text}}}", &ctx),
            "<@U1> & \"hi\""
        );
    }

    #[test]
    fn renders_sections_and_inverted() {
        let ctx = json!({"items": [{"n": "a"}, {"n": "b"}], "empty": [], "on": true});
        assert_eq!(render_template("{{#items}}{{n}},{{/items}}", &ctx), "a,b,");
        assert_eq!(render_template("{{^empty}}none{{/empty}}", &ctx), "none");
        assert_eq!(render_template("{{#on}}yes{{/on}}", &ctx), "yes");
        assert_eq!(
            render_template("{{#items}}{{n}}{{/items}}", &json!({"items": []})),
            ""
        );
    }
}
