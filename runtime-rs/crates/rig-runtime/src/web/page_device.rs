//! `/device`: where an administrator approves a `rig runner add` login.
//!
//! The page asks for the code the terminal shows and names the client that
//! asked, so a code someone else sent cannot be approved by accident.
//! Approving needs the administrative cookie, a same-origin form post
//! (`SameSite=Lax` already keeps the cookie off cross-site posts; the
//! `Origin` check says so explicitly), and mints a durable token.

use std::collections::HashMap;

use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use rig_core::core::html::esc;

use super::shell::{page_document, page_scripts, site_footer, site_navbar, Page};
use super::{form_params, form_value, token_state};
use crate::AppState;

const CSS: &str = r#"
.device-card { max-width: 34rem; margin: 2rem auto 0; display: grid; gap: 1rem; }
.device-card > p { margin: 0; }
.device-code { justify-self: start; padding: 0.75rem 1.125rem; border: 1px solid var(--term-line); border-radius: 10px; background: var(--term-bg); font: 600 1.75rem/1.2 var(--sk-font-mono); letter-spacing: 0.14em; color: var(--term-accent); }
.device-actions { display: flex; flex-wrap: wrap; gap: 0.6rem; margin: 0.25rem 0 0; }
.device-actions .input { flex: 1; min-width: 12rem; font-family: var(--sk-font-mono); letter-spacing: 0.1em; text-transform: uppercase; }
.device-meta { color: var(--sk-ink-2); }
.device-meta b { color: var(--sk-ink); }
"#;

pub(super) async fn page(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let code = query.get("code").cloned().unwrap_or_default();
    let token = token_state(&state, &headers);
    if token != "valid" {
        return render(
            token,
            StatusCode::UNAUTHORIZED,
            "Sign in to approve",
            "Open the settings (top right) and enter this runtime's token, then reload this page.",
            None,
        );
    }
    match (!code.is_empty())
        .then(|| state.device.pending(&code))
        .flatten()
    {
        Some(request) => {
            let form = format!(
                r#"<p class="device-meta"><b>{client}</b> asks for {scopes}.</p>
      <p class="device-code">{code}</p>
      <p>Approve only if your own terminal shows this code.</p>
      <form method="post" action="/device" class="device-actions">
        <input type="hidden" name="code" value="{code}">
        <button class="sk-button sk-button--primary" name="decision" value="approve">Approve</button>
        <button class="sk-button" name="decision" value="deny">Deny</button>
      </form>"#,
                client = esc(&request.client),
                scopes = esc(&describe(&request.scopes)),
                code = esc(&request.user_code),
            );
            render(token, StatusCode::OK, "Approve a login", "", Some(&form))
        }
        None => {
            let form = format!(
                r#"<form method="get" action="/device" class="device-actions">
        <input class="input" name="code" value="{code}" placeholder="XXXX-XXXX" autocomplete="off" autofocus>
        <button class="sk-button sk-button--primary">Continue</button>
      </form>"#,
                code = esc(&code),
            );
            let lede = if code.is_empty() {
                "Enter the code your terminal shows."
            } else {
                "That code is not waiting for approval. It may have expired; run the login again."
            };
            render(token, StatusCode::OK, "Approve a login", lede, Some(&form))
        }
    }
}

pub(super) async fn decide(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let token = token_state(&state, &headers);
    let approver = headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|c| {
            rig_runtime_core::web::read_cookie(Some(c), rig_runtime_core::web::TOKEN_COOKIE)
        })
        .and_then(|secret| state.tokens.validate(&secret))
        .filter(|t| t.is_administrative());
    let Some(approver) = approver else {
        return render(
            token,
            StatusCode::UNAUTHORIZED,
            "Sign in to approve",
            "Open the settings and enter this runtime's token.",
            None,
        );
    };
    if !same_origin(&headers) {
        return render(
            token,
            StatusCode::FORBIDDEN,
            "Not approved",
            "This form must be submitted from this runtime's own page.",
            None,
        );
    }
    let form = form_params(&body);
    let code = form_value(&form, "code");
    let approve = form_value(&form, "decision") == "approve";
    match crate::runner::settle(&state, &approver, &code, approve) {
        Ok(Some(request)) => render(
            token,
            StatusCode::OK,
            "Approved",
            &format!(
                "{} is logged in. You can close this page and return to the terminal.",
                request.client
            ),
            None,
        ),
        Ok(None) => render(
            token,
            StatusCode::OK,
            "Denied",
            "Nothing was granted. The terminal will say so.",
            None,
        ),
        Err(message) => render(
            token,
            StatusCode::BAD_REQUEST,
            "Not approved",
            &message,
            None,
        ),
    }
}

/// A browser sends `Origin` on every form post; it must name this host.
fn same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        // Not a browser form (or an old one): the SameSite cookie still holds.
        return true;
    };
    let origin_host = origin.split_once("://").map(|(_, h)| h).unwrap_or(origin);
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    !host.is_empty() && origin_host.eq_ignore_ascii_case(host)
}

fn describe(scopes: &[String]) -> String {
    if scopes.iter().any(|s| s == "*") {
        "full access to this runtime".into()
    } else {
        format!("access to: {}", scopes.join(", "))
    }
}

fn render(
    token_state: &str,
    status: StatusCode,
    title: &str,
    lede: &str,
    form: Option<&str>,
) -> Response {
    let body = format!(
        r##"  <main class="page-shell sk-main" id="main">
    <div class="hero panel device-card">
      <h1 class="hero-title">{title}</h1>
      {lede}
      {form}
    </div>
  </main>
  {footer}"##,
        title = esc(title),
        lede = if lede.is_empty() {
            String::new()
        } else {
            format!(r#"<p class="hero-lede">{}</p>"#, esc(lede))
        },
        form = form.unwrap_or_default(),
        footer = site_footer(),
    );
    let page = page_document(Page {
        title,
        css: CSS,
        body_class: "",
        navbar: site_navbar(None, ""),
        body,
        token_state,
        scripts: page_scripts(""),
    });
    (status, Html(page)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_form_from_another_site_is_refused() {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, "rig.acme.dev".parse().unwrap());
        headers.insert(header::ORIGIN, "https://evil.example".parse().unwrap());
        assert!(!same_origin(&headers));
        headers.insert(header::ORIGIN, "https://rig.acme.dev".parse().unwrap());
        assert!(same_origin(&headers));
    }
}
