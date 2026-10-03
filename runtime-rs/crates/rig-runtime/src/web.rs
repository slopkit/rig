//! Hosted website routes: summary, session detail, token settings, avatars,
//! and transcript assets. Ported from `runtime/src/routes/web.ts` with a
//! condensed page (the full SlopKit styling port is tracked separately).

use std::collections::HashMap;
use std::path::PathBuf;

use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, StatusCode},
    middleware::Next,
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Router,
};
use rig_runtime_core::session::{SessionRecord, SessionStatus};
use rig_runtime_core::session_logs::LogStream;
use rig_runtime_core::web::{
    directory_size_bytes, format_size, list_start_agents, read_cookie, session_rss_bytes,
    svg_avatar, token_cookie_header, StartAgentOption, TOKEN_COOKIE,
};

use crate::AppState;

pub fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(summary))
        .route("/sessions", post(create_from_form))
        .route("/sessions/{name}", get(detail))
        .route("/sessions/{name}/prompt", post(prompt))
        .route("/sessions/{name}/stop", post(stop))
        .route("/settings/token", post(set_token))
        .route("/transcript", get(transcript_root))
        .route("/transcript/", get(transcript_root))
        .route("/transcript/{*path}", get(transcript_asset))
        .route("/avatars/{file}", get(avatar))
        .layer(axum::middleware::from_fn_with_state(
            state,
            redeem_login_ticket,
        ))
}

/// `?login=<ticket>` on GET redeems a one-time ticket into the token cookie.
async fn redeem_login_ticket(
    State(state): State<AppState>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    if request.method() != axum::http::Method::GET {
        return next.run(request).await;
    }
    let query = request.uri().query().unwrap_or("");
    let mut ticket = None;
    let mut others: Vec<String> = Vec::new();
    for pair in query.split('&') {
        match pair.split_once('=') {
            Some(("login", value)) => ticket = Some(value.to_string()),
            _ if !pair.is_empty() => others.push(pair.to_string()),
            _ => {}
        }
    }
    let Some(ticket) = ticket else {
        return next.run(request).await;
    };
    if !state.login_tickets.redeem(&ticket) {
        return (StatusCode::UNAUTHORIZED, "invalid login ticket\n").into_response();
    }
    let path = request.uri().path();
    let location = if others.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{}", others.join("&"))
    };
    let mut response = Redirect::to(&location).into_response();
    let secure = request
        .headers()
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        == Some("https");
    response.headers_mut().insert(
        header::SET_COOKIE,
        token_cookie_header(&state.token, secure)
            .parse()
            .expect("valid cookie header"),
    );
    response
}

fn token_state(state: &AppState, headers: &HeaderMap) -> &'static str {
    let cookie = headers.get(header::COOKIE).and_then(|v| v.to_str().ok());
    match read_cookie(cookie, TOKEN_COOKIE) {
        None => "missing",
        Some(token) => {
            if crate::constant_time_eq(&state.token, &token) {
                "valid"
            } else {
                "invalid"
            }
        }
    }
}

fn token_ok(state: &AppState, headers: &HeaderMap) -> bool {
    token_state(state, headers) == "valid"
}

async fn summary(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let sessions = state.registry.list().unwrap_or_default();
    let live: Vec<SessionRecord> = sessions
        .into_iter()
        .filter(|s| {
            matches!(
                s.status,
                SessionStatus::Running | SessionStatus::Idle | SessionStatus::Creating
            )
        })
        .collect();
    let agents = list_start_agents(&state.data_dir);
    Html(summary_page(&live, token_state(&state, &headers), &agents)).into_response()
}

async fn detail(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Response {
    match state.registry.resolve(&name) {
        Ok(Some(session)) => Html(detail_page(
            &session,
            token_state(&state, &headers),
            state.token.as_str(),
        ))
        .into_response(),
        _ => (StatusCode::NOT_FOUND, "not found\n").into_response(),
    }
}

fn form_params(body: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for pair in body.split('&') {
        if let Some((key, value)) = pair.split_once('=') {
            out.insert(percent_decode(key), percent_decode(value));
        }
    }
    out
}

fn percent_decode(raw: &str) -> String {
    raw.replace('+', " ")
        .split('%')
        .enumerate()
        .map(|(i, part)| {
            if i == 0 {
                return part.to_string();
            }
            if part.len() >= 2 {
                if let Ok(byte) = u8::from_str_radix(&part[..2], 16) {
                    return format!("{}{}", byte as char, &part[2..]);
                }
            }
            format!("%{part}")
        })
        .collect()
}

async fn create_from_form(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if !token_ok(&state, &headers) {
        return (StatusCode::UNAUTHORIZED, "unauthorized\n").into_response();
    }
    let form = form_params(&body);
    let agent = form
        .get("agent")
        .cloned()
        .unwrap_or_default()
        .trim()
        .to_string();
    let prompt = form
        .get("prompt")
        .cloned()
        .unwrap_or_default()
        .trim()
        .to_string();
    let name = form
        .get("name")
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty());
    let mut spec = rig_runtime_core::session::SessionSpec {
        id: uuid::Uuid::new_v4().to_string(),
        name,
        agent,
        backend: "nix".to_string(),
        work: (!prompt.is_empty()).then_some(rig_runtime_core::session::SessionWork {
            prompt: Some(prompt),
            event: None,
        }),
        workdir: None,
        env: Default::default(),
    };
    let record = match state.registry.begin_create(&mut spec) {
        Ok(record) => record,
        Err(err) => return (StatusCode::BAD_REQUEST, format!("{}\n", err.message)).into_response(),
    };
    let registry = state.registry.clone();
    let create_spec = spec.clone();
    tokio::spawn(async move { registry.run_create(create_spec).await });
    Redirect::to(&format!("/sessions/{}", record.address())).into_response()
}

async fn prompt(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if !token_ok(&state, &headers) {
        return (StatusCode::UNAUTHORIZED, "unauthorized\n").into_response();
    }
    let Ok(Some(session)) = state.registry.resolve(&name) else {
        return (StatusCode::NOT_FOUND, "not found\n").into_response();
    };
    let prompt = form_params(&body)
        .get("prompt")
        .cloned()
        .unwrap_or_default()
        .trim()
        .to_string();
    if prompt.is_empty() {
        return (StatusCode::BAD_REQUEST, "prompt is required\n").into_response();
    }
    if matches!(
        session.status,
        SessionStatus::Stopped | SessionStatus::Failed | SessionStatus::Suspended
    ) {
        return (
            StatusCode::CONFLICT,
            format!(
                "cannot prompt while session is {}\n",
                session.status.as_str()
            ),
        )
            .into_response();
    }
    let work = rig_runtime_core::session::SessionWork {
        prompt: Some(prompt),
        event: None,
    };
    state.registry.enqueue_turn(session.clone(), work).await;
    Redirect::to(&format!("/sessions/{}", session.address())).into_response()
}

async fn stop(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Response {
    if !token_ok(&state, &headers) {
        return (StatusCode::UNAUTHORIZED, "unauthorized\n").into_response();
    }
    match state.registry.stop(&name).await {
        Ok(_) => Redirect::to("/").into_response(),
        Err(err) => (StatusCode::NOT_FOUND, format!("{}\n", err.message)).into_response(),
    }
}

async fn set_token(State(_state): State<AppState>, headers: HeaderMap, body: String) -> Response {
    let token = form_params(&body)
        .get("token")
        .cloned()
        .unwrap_or_default()
        .trim()
        .to_string();
    let referer = headers
        .get(header::REFERER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("/");
    let location = if referer.starts_with("/sessions/") {
        referer.to_string()
    } else {
        "/".to_string()
    };
    let secure = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        == Some("https");
    let mut response = Redirect::to(&location).into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        token_cookie_header(&token, secure)
            .parse()
            .expect("valid cookie header"),
    );
    response
}

async fn avatar(Path(file): Path<String>) -> Response {
    let name = file.strip_suffix(".svg").unwrap_or(&file);
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return (StatusCode::NOT_FOUND, "not found\n").into_response();
    }
    let mut response = svg_avatar(name).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        "image/svg+xml".parse().expect("content type"),
    );
    response
}

async fn transcript_root(State(state): State<AppState>) -> Response {
    serve_transcript(&state.transcript_dist, "index.html")
}

async fn transcript_asset(State(state): State<AppState>, Path(path): Path<String>) -> Response {
    let path = if path.is_empty() {
        "index.html".to_string()
    } else {
        path
    };
    if path.contains("..") {
        return (StatusCode::NOT_FOUND, "not found\n").into_response();
    }
    serve_transcript(&state.transcript_dist, &path)
}

fn serve_transcript(dist: &Option<PathBuf>, rel: &str) -> Response {
    let Some(dist) = dist else {
        return (StatusCode::NOT_FOUND, "transcript ui not built\n").into_response();
    };
    let file = dist.join(rel);
    let bytes = match std::fs::read(&file) {
        Ok(bytes) => bytes,
        Err(_) => {
            let index = dist.join("index.html");
            match std::fs::read(index) {
                Ok(bytes) => bytes,
                Err(_) => {
                    return (StatusCode::NOT_FOUND, "transcript ui not built\n").into_response()
                }
            }
        }
    };
    let content_type = match rel.rsplit('.').next() {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("json") => "application/json",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    };
    let mut response = bytes.into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        content_type.parse().expect("content type"),
    );
    response
}

fn esc(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

const HEAD: &str = r#"<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<link rel="preconnect" href="https://fonts.googleapis.com" />
<link href="https://fonts.googleapis.com/css2?family=Bricolage+Grotesque:wght@400;600;700&family=Geist+Mono:wght@400;600&display=swap" rel="stylesheet" />
<link rel="stylesheet" href="https://ui.slopkit.dev/slopkit-ui.css" />
<script type="importmap">{"imports":{"@slopkit/":"https://ui.slopkit.dev/","@slopkit/chat":"https://ui.slopkit.dev/chat/elements.js","@slopkit/chat/transport":"https://ui.slopkit.dev/chat/transport.js"}}</script>"#;

const CSS: &str = r#"
:root{color-scheme:dark}body{margin:0;background:#0c0b08;color:#efeadd;font-family:"Bricolage Grotesque",system-ui,sans-serif}
main{max-width:960px;margin:0 auto;padding:32px 20px}h1{font-weight:600;letter-spacing:-.02em}
a{color:#ffd479}.row{display:flex;gap:12px;align-items:center;padding:10px 0;border-bottom:1px solid #2a271f}
.muted{color:#9d9683}.chip{border:1px solid #3a3529;border-radius:999px;padding:2px 8px;font:12px "Geist Mono",monospace}
form{display:grid;gap:8px;margin:20px 0}input,textarea,button{font:inherit;padding:8px;background:#15130e;border:1px solid #3a3529;color:inherit;border-radius:8px}
button{cursor:pointer;background:#ffd479;color:#11100c;border:0;font-weight:600}
pre{background:#11100c;border:1px solid #2a271f;border-radius:8px;padding:12px;overflow:auto;font:12px "Geist Mono",monospace}
.tabs{display:flex;gap:8px;margin-top:16px}
"#;

fn summary_page(
    sessions: &[SessionRecord],
    token_state: &str,
    agents: &[StartAgentOption],
) -> String {
    let mut rows = String::new();
    for session in sessions {
        let name = esc(session.address());
        let status = session.status.as_str();
        let avatar = avatar_src(session);
        let home = session
            .fs
            .as_ref()
            .and_then(|fs| directory_size_bytes(std::path::Path::new(&fs.home_dir)))
            .map(format_size)
            .unwrap_or_else(|| "—".into());
        let root = session
            .fs
            .as_ref()
            .and_then(|fs| directory_size_bytes(std::path::Path::new(&fs.root_store_path)))
            .map(format_size)
            .unwrap_or_else(|| "—".into());
        let rss = session
            .fs
            .as_ref()
            .and_then(|fs| session_rss_bytes(&fs.home_dir, "/proc"))
            .map(format_size)
            .unwrap_or_else(|| "—".into());
        rows.push_str(&format!(
            r#"<div class="row"><img src="{avatar}" width="28" height="28" alt="" /><a href="/sessions/{name}">{name}</a><span class="chip">{status}</span><span class="muted">{home} / {root} / {rss}</span></div>"#
        ));
    }
    let mut options = String::new();
    for agent in agents {
        options.push_str(&format!(
            "<option value=\"{}\">{}</option>",
            esc(&agent.image),
            esc(&agent.name)
        ));
    }
    format!(
        r#"<!doctype html><html lang="en"><head>{HEAD}<title>rig runtime</title><style>{CSS}</style></head>
<body><main><h1>rig runtime</h1><p class="muted">token: {token_state}</p>
<form method="post" action="/sessions"><input name="agent" list="agents" placeholder="agent or image ref" required /><datalist id="agents">{options}</datalist>
<textarea name="prompt" rows="2" placeholder="optional initial prompt"></textarea><input name="name" placeholder="optional name" /><button type="submit">start session</button></form>
{sessions}</main>
<form method="post" action="/settings/token" style="position:fixed;bottom:16px;right:16px;display:flex;gap:6px"><input name="token" placeholder="runtime token" /><button type="submit">set token</button></form>
</body></html>"#,
        sessions = if rows.is_empty() {
            r#"<p class="muted">no live sessions</p>"#.to_string()
        } else {
            rows
        }
    )
}

fn detail_page(session: &SessionRecord, token_state: &str, token: &str) -> String {
    let name = esc(session.address());
    let logs_ws = format!("/v1/sessions/{}/logs/ws", session.id);
    let live = session.status.is_live();
    let avatar = avatar_src(session);
    let ws = if live { &logs_ws } else { "" };
    format!(
        r#"<!doctype html><html lang="en"><head>{HEAD}<title>{name} — rig runtime</title><style>{CSS}</style></head>
<body><main>
<p><a href="/">← sessions</a></p>
<h1><img src="{avatar}" width="32" height="32" alt="" /> {name}</h1>
<p><span class="chip">{status}</span> <span class="muted">{agent} · token: {token_state}</span></p>
<form method="post" action="/sessions/{name}/prompt"><textarea name="prompt" rows="2" placeholder="prompt"></textarea><button type="submit">send</button></form>
<form method="post" action="/sessions/{name}/stop"><button type="submit">stop</button></form>
<h2>Session</h2><slopkit-chat id="chat"></slopkit-chat>
<h2>Process</h2><pre id="process"></pre>
<script type="module">
  import "@slopkit/chat";
  import {{ acpChat }} from "@slopkit/chat/transport";
  const chat = document.getElementById("chat");
  const acp = acpChat({{ url: `${{location.origin.replace(/^http/, "ws")}}/v1/acp`, sessionId: {session_id_json} }});
  chat.connect(acp.source);
  chat.addEventListener("prompt", (event) => {{ void acp.prompt(event.detail.text); }});
  chat.addEventListener("stop", () => {{ void acp.cancel(); }});
  const token = {token_json};
  const wsPath = {ws_json};
  const process = document.getElementById("process");
  if (wsPath) {{
    const sep = wsPath.includes("?") ? "&" : "?";
    const socket = new WebSocket(`${{location.origin.replace(/^http/, "ws")}}${{wsPath}}${{sep}}access_token=${{encodeURIComponent(token)}}`);
    socket.onmessage = (event) => {{
      try {{
        const frame = JSON.parse(event.data);
        if (frame.stream === "process") process.textContent += frame.text;
      }} catch {{}}
    }};
  }} else {{
    process.textContent = "session is not live";
  }}
</script>
</main></body></html>"#,
        status = session.status.as_str(),
        agent = esc(&session.agent),
        token_json = serde_json::to_string(token).unwrap_or_else(|_| "\"\"".into()),
        ws_json = serde_json::to_string(ws).unwrap_or_else(|_| "\"\"".into()),
        session_id_json = serde_json::to_string(&session.id).unwrap_or_else(|_| "\"\"".into()),
    )
}

fn avatar_src(session: &SessionRecord) -> String {
    let spec = session.avatar_url.clone().unwrap_or_default();
    let spec = spec.trim();
    if spec.starts_with("http://") || spec.starts_with("https://") || spec.starts_with('/') {
        return esc(spec);
    }
    format!("/avatars/{}.svg", esc(&session.agent))
}

#[allow(dead_code)]
fn log_stream_for_chat() -> LogStream {
    LogStream::Session
}
