//! Hosted website routes + server-rendered pages.
//!
//! Faithful port of `runtime/src/web/page.ts` (deleted in the Rust cutover).
//! Improvements: the Session tab drives `<slopkit-chat>` through the new
//! `acpChat` ACP transport (`/v1/acp`) instead of a receive-only socket + REST.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, StatusCode},
    middleware::Next,
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Router,
};
use rig_core::core::avatar::svg_avatar;
use rig_core::core::image_ref::{is_session_image_ref, parse_image_ref, ImageKind};
use rig_core::core::url::form_component;
use rig_runtime_core::log::runtime_log;
use rig_runtime_core::session::{SessionRecord, SessionStatus};
use rig_runtime_core::version::RUNTIME_VERSION;
use rig_runtime_core::web::{
    directory_size_bytes, format_size, format_uptime_now, list_start_agent_options, read_cookie,
    session_rss_bytes, token_cookie_header, StartAgentOption, TOKEN_COOKIE,
};

use crate::AppState;

const LOG_CATEGORIES: [&str; 4] = ["runtime", "harness", "service", "trigger"];
const LOGS_WS_HEARTBEAT_MS: u32 = 30_000;
const LOGS_WS_STALE_MS: u32 = 75_000;
const LOGS_WS_RECONNECT_MS: u32 = 2_000;

/// Default public SlopKit UI base, trailing-slashed so callers concatenate.
pub const DEFAULT_KIT_BASE: &str = "https://ui.slopkit.dev/";

/// Resolve the SlopKit UI base from the environment (`SLOPKIT_UI_BASE`), falling
/// back to the public default. The value is normalized to a trailing slash and
/// restricted to an absolute `http(s)` URL or a root-relative path so an
/// operator cannot inject markup through it.
pub fn kit_base() -> String {
    kit_base_from(std::env::var("SLOPKIT_UI_BASE").ok().as_deref())
}

pub fn kit_base_from(raw: Option<&str>) -> String {
    let candidate = raw.map(str::trim).filter(|value| !value.is_empty());
    let Some(candidate) = candidate else {
        return DEFAULT_KIT_BASE.to_string();
    };
    let safe = candidate.starts_with("http://")
        || candidate.starts_with("https://")
        || (candidate.starts_with('/') && !candidate.starts_with("//"));
    if !safe {
        return DEFAULT_KIT_BASE.to_string();
    }
    let mut base = candidate.trim_end_matches('/').to_string();
    base.push('/');
    base
}

pub fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(summary))
        .route("/sessions", post(create_from_form))
        .route("/sessions/{name}", get(detail))
        .route("/agents/{name}", get(agent_page))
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
        .layer(axum::middleware::from_fn(no_store_html))
}

/// Every server-rendered page must be fetched, not reused from the browser
/// cache. A deploy changes these pages in place.
async fn no_store_html(request: axum::extract::Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let is_html = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/html"));
    if is_html {
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            "no-store".parse().expect("valid cache-control"),
        );
    }
    response
}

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
    if state.tokens.redeem(&ticket).is_none() {
        return (
            StatusCode::UNAUTHORIZED,
            Html(render_error_page(
                "Login link expired",
                "This one-time login link is invalid or has already been used. Ask for a new link.",
                "missing",
            )),
        )
            .into_response();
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
        Some(token) => match state.tokens.validate(&token) {
            Some(valid) if valid.is_administrative() => "valid",
            _ => "invalid",
        },
    }
}

fn token_ok(state: &AppState, headers: &HeaderMap) -> bool {
    token_state(state, headers) == "valid"
}

async fn summary(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let show_archived = params
        .get("archived")
        .is_some_and(|v| v.as_str() == "1" || v.as_str() == "true");
    let sessions: Vec<SessionRecord> = state
        .registry
        .list()
        .unwrap_or_default()
        .into_iter()
        .filter(|s| listed(s.status, show_archived))
        .collect();
    let views: Vec<SessionSummaryView> = sessions.iter().map(summary_view).collect();
    // Awaited, not `block_on`: this handler already runs on a tokio worker, and
    // driving a second runtime from inside one panics the request.
    let catalog_agents = state
        .catalog
        .refresh_async(state.repositories.as_slice(), |repo, err| {
            runtime_log(format!("catalog fetch failed for {repo}: {}", err.message));
        })
        .await;
    let agents = list_start_agent_options(&state.data_dir, &catalog_agents);
    Html(render_summary_page(
        &views,
        token_state(&state, &headers),
        &agents,
        show_archived,
    ))
    .into_response()
}

async fn detail(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Response {
    match state.registry.resolve(&name) {
        Ok(Some(session)) => Html(render_detail_page(
            &detail_view(&session),
            token_state(&state, &headers),
        ))
        .into_response(),
        _ => (
            StatusCode::NOT_FOUND,
            Html(render_error_page(
                "Session not found",
                &format!("No session named \"{name}\"."),
                token_state(&state, &headers),
            )),
        )
            .into_response(),
    }
}

/// `GET /agents/{name}` — an agent's card, with what it declares and how to reach
/// it from an editor.
///
/// The card data is the same set the start form uses: pulled images, plus what
/// the configured repositories publish. An agent that is only in a catalog still
/// gets a page, because pulling it is one `rig pull` away.
async fn agent_page(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Response {
    let catalog_agents = state
        .catalog
        .refresh_async(state.repositories.as_slice(), |repo, err| {
            runtime_log(format!("catalog fetch failed for {repo}: {}", err.message));
        })
        .await;
    let agents = list_start_agent_options(&state.data_dir, &catalog_agents);
    let found = agents.into_iter().find(|agent| {
        agent.name == name || agent.image == name || agent.image.starts_with(&format!("{name}@"))
    });
    match found {
        Some(agent) => {
            Html(render_agent_page(&agent, token_state(&state, &headers))).into_response()
        }
        None => (
            StatusCode::NOT_FOUND,
            Html(render_error_page(
                "Agent not found",
                &format!("No agent named \"{name}\" is pulled or published."),
                token_state(&state, &headers),
            )),
        )
            .into_response(),
    }
}

/// The agent card page: identity, what it declares, and the editor block.
fn render_agent_page(agent: &StartAgentOption, token_state: &str) -> String {
    let valid = token_state == "valid";
    let secrets = if agent.secrets.is_empty() {
        String::new()
    } else {
        let rows: String = agent
            .secrets
            .iter()
            .map(|secret| {
                format!(
                    "<li><code>{}</code>{}</li>",
                    esc(&secret.name),
                    if secret.required { " (required)" } else { "" }
                )
            })
            .collect();
        format!(
            r#"<section class="agent-card-section"><h2>Secrets</h2><ul class="agent-card-list">{rows}</ul>
      <p class="agent-card-note">Declared by this agent's layers. The runtime resolves them from its own environment when a session starts.</p></section>"#
        )
    };
    let pull_note = if agent.pulled {
        String::new()
    } else {
        "<p class=\"agent-card-note\">Not pulled yet. <code>rig pull</code> this image, or start it once, before connecting.</p>".to_string()
    };
    let body = format!(
        r##"<main class="agent-card">
    <header class="agent-card-head">
      <img class="avatar avatar-lg" src="{avatar}" data-avatar-fallback="{fallback}" alt="" />
      <div>
        <h1>{name}</h1>
        <span class="chip">{tag}</span>
      </div>
    </header>
    <p class="agent-card-desc">{description}</p>
    <p class="agent-card-note"><code>{image}</code></p>
    {pull_note}
    {connect}
    {secrets}
    <p class="agent-card-note"><a href="/">Back to sessions</a></p>
  </main>"##,
        avatar = esc(&agent.avatar_src),
        fallback = esc(&agent.avatar_src),
        name = esc(&agent.name),
        tag = esc(&agent.tag),
        description = esc(&agent.description),
        image = esc(&agent.image),
        pull_note = pull_note,
        connect = if valid {
            connect_editor_block(&agent.image, None)
        } else {
            "<p class=\"agent-card-note\">Set an API token in Settings to mint a connect ticket.</p>"
                .to_string()
        },
        secrets = secrets,
    );
    format!(
        r##"<!doctype html>
<html lang="en">
<head>
  {head}
</head>
<body class="agent-page">
  {navbar}
  {body}
  {settings}
  {scripts}
</body>
</html>
"##,
        head = document_head(&format!("{} — SlopKit Rig", agent.name), DETAIL_CSS),
        navbar = site_navbar("sessions", ""),
        body = body,
        settings = settings_panel(token_state),
        scripts = page_scripts(""),
    )
}

/// Split a form body into pairs, then decode each side as a form component.
///
/// The split comes first so a value holding a raw `=` keeps the rest of itself
/// (`env=DATA=a=b` is one variable named `env`), and a `+` inside a value is a
/// space while `%2B` stays a literal `+`.
fn form_params(body: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for pair in body.split('&') {
        if let Some((key, value)) = pair.split_once('=') {
            out.insert(form_component(key), form_component(value));
        }
    }
    out
}

/// Parse the start form's environment textarea: one `KEY=value` per line.
///
/// Blank lines and `#` comments are ignored so a human can paste a commented
/// block. Anything else without an `=` is an error naming the line number,
/// rather than a silently dropped variable: the operator PAT this form exists to
/// carry fails loudly when misspelled. Keys are trimmed; values keep everything
/// after the first `=` (a `=` in a token stays part of the value) with only the
/// surrounding whitespace trimmed.
fn parse_env_block(raw: &str) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    for (i, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            return Err(format!(
                "environment line {} is not KEY=value: {trimmed:?}",
                i + 1
            ));
        };
        let key = key.trim();
        if key.is_empty() {
            return Err(format!("environment line {} has an empty key", i + 1));
        }
        let value = value.trim();
        // A blank value is left out rather than sent as an empty string: an unset
        // var is what the layer expects when the human fills nothing in, and an
        // empty value would shadow a host default with "".
        if !value.is_empty() {
            out.insert(key.to_string(), value.to_string());
        }
    }
    Ok(out)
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
    let env = match parse_env_block(form.get("env").map(String::as_str).unwrap_or("")) {
        Ok(env) => env,
        Err(message) => {
            return (
                StatusCode::BAD_REQUEST,
                Html(render_error_page(
                    "Cannot start the session",
                    &message,
                    token_state(&state, &headers),
                )),
            )
                .into_response();
        }
    };
    let mut spec = rig_runtime_core::session::SessionSpec {
        id: uuid::Uuid::new_v4().to_string(),
        name,
        agent,
        backend: "nix".to_string(),
        work: (!prompt.is_empty()).then_some(rig_runtime_core::session::SessionWork {
            prompt: Some(prompt),
            context: None,
        }),
        workdir: None,
        guest_workdir: None,
        env,
    };
    let record = match state.registry.begin_create(&mut spec) {
        Ok(record) => record,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Html(render_error_page(
                    "Cannot start the session",
                    &err.message,
                    token_state(&state, &headers),
                )),
            )
                .into_response();
        }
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
        return (
            StatusCode::NOT_FOUND,
            Html(render_error_page(
                "Session not found",
                &format!("No session named \"{name}\"."),
                token_state(&state, &headers),
            )),
        )
            .into_response();
    };
    let prompt = form_params(&body)
        .get("prompt")
        .cloned()
        .unwrap_or_default()
        .trim()
        .to_string();
    if prompt.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Html(render_error_page(
                "Prompt is empty",
                "Type a message before sending it.",
                token_state(&state, &headers),
            )),
        )
            .into_response();
    }
    if matches!(
        session.status,
        SessionStatus::Stopped | SessionStatus::Failed | SessionStatus::Suspended
    ) {
        return (
            StatusCode::CONFLICT,
            Html(render_error_page(
                "Session cannot take a prompt",
                &format!(
                    "The session is {}. Start a new session instead.",
                    session.status.as_str()
                ),
                token_state(&state, &headers),
            )),
        )
            .into_response();
    }
    state
        .registry
        .enqueue_turn(
            session.clone(),
            rig_runtime_core::session::SessionWork {
                prompt: Some(prompt),
                context: None,
            },
        )
        .await;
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
        Ok(session) => {
            state.tokens.revoke_session(&session.id);
            Redirect::to("/").into_response()
        }
        Err(err) => (
            StatusCode::NOT_FOUND,
            Html(render_error_page(
                "Cannot stop the session",
                &err.message,
                token_state(&state, &headers),
            )),
        )
            .into_response(),
    }
}

/// Browsers send an absolute URL in `Referer`. Take only its path so a token
/// save on a session page returns there instead of falling back to `/`.
fn referrer_path(referer: &str) -> &str {
    if referer.starts_with('/') {
        return referer;
    }
    if let Some((_, rest)) = referer.split_once("://") {
        if let Some(slash) = rest.find('/') {
            return &rest[slash..];
        }
    }
    "/"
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
    let path = referrer_path(referer);
    let location = if path.starts_with("/sessions/") {
        path.to_string()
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
    let bytes = match std::fs::read(dist.join(rel)) {
        Ok(bytes) => bytes,
        Err(_) => match std::fs::read(dist.join("index.html")) {
            Ok(bytes) => bytes,
            Err(_) => return (StatusCode::NOT_FOUND, "transcript ui not built\n").into_response(),
        },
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

// ---------------------------------------------------------------------------
// Rendering (port of `web/page.ts`)
// ---------------------------------------------------------------------------

pub fn esc(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            other => out.push(other),
        }
    }
    out
}

fn agent_initials(name: &str) -> String {
    let letters: String = name.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let base = if !letters.is_empty() {
        letters
    } else {
        name.to_string()
    };
    let two: String = base.chars().take(2).collect();
    let two = if two.is_empty() { "?".to_string() } else { two };
    two.to_uppercase()
}

fn image_url(agent: &str) -> Option<String> {
    if !is_session_image_ref(agent) {
        return None;
    }
    let fallback = rig_core::registry::pull::load_user_repositories()
        .into_iter()
        .next();
    parse_image_ref(agent, fallback.as_deref(), ImageKind::Agent)
        .ok()
        .map(|parsed| {
            let dir = match parsed.kind {
                ImageKind::Agent => "agents",
                ImageKind::Layer => "layers",
            };
            format!(
                "{}/{dir}/{}@{}",
                parsed.repo.trim_end_matches('/'),
                parsed.name,
                parsed.tag
            )
        })
}

fn image_html(agent: &str) -> String {
    match image_url(agent) {
        Some(url) => {
            let href = esc(&url);
            format!("<a href=\"{href}\">{href}</a>")
        }
        None => esc(agent),
    }
}

fn avatar_seed(agent: &str) -> String {
    let fallback = rig_core::registry::pull::load_user_repositories()
        .into_iter()
        .next();
    if let Ok(parsed) = parse_image_ref(agent, fallback.as_deref(), ImageKind::Agent) {
        return parsed.name;
    }
    agent
        .rsplit('/')
        .next()
        .unwrap_or(agent)
        .split('@')
        .next()
        .unwrap_or(agent)
        .to_string()
}

fn avatar_href(agent: &str, avatar_url: Option<&str>) -> String {
    let spec = avatar_url.unwrap_or("").trim();
    if spec.starts_with("http://") || spec.starts_with("https://") || spec.starts_with('/') {
        return esc(spec);
    }
    format!(
        "/avatars/{}.svg",
        rig_core::core::url::encode_path_segment(&avatar_seed(agent))
    )
}

fn avatar_src(session: &SessionRecord) -> String {
    avatar_href(&session.agent, session.avatar_url.as_deref())
}

/// Sessions the page lists by default. `stopped` and `recycled` are terminal
/// cleanup states with no action in this UI, so they stay out of the list.
fn listed(status: SessionStatus, show_archived: bool) -> bool {
    match status {
        SessionStatus::Running
        | SessionStatus::Idle
        | SessionStatus::Creating
        | SessionStatus::Failed => true,
        SessionStatus::Archived => show_archived,
        _ => false,
    }
}

struct SessionSummaryView {
    name: String,
    status: String,
    progress: Option<String>,
    /// Why the session failed. Rendered only when present.
    error: Option<String>,
    avatar_src: String,
    avatar_fallback: String,
    image_html: String,
    uptime: String,
    home: String,
    root: String,
    memory: String,
    can_stop: bool,
}

fn summary_view(session: &SessionRecord) -> SessionSummaryView {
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
    let memory = session
        .fs
        .as_ref()
        .and_then(|fs| session_rss_bytes(&fs.home_dir, "/proc"))
        .map(format_size)
        .unwrap_or_else(|| "—".into());
    SessionSummaryView {
        name: session.address().to_string(),
        status: session.status.as_str().to_string(),
        progress: session.progress.clone(),
        error: session.error.clone(),
        avatar_src: avatar_src(session),
        avatar_fallback: avatar_href(&session.agent, None),
        image_html: image_html(&session.agent),
        uptime: format_uptime_now(&session.created_at),
        home,
        root,
        memory,
        can_stop: matches!(
            session.status,
            SessionStatus::Running
                | SessionStatus::Idle
                | SessionStatus::Creating
                | SessionStatus::Failed
        ),
    }
}

struct SessionDetailView {
    name: String,
    id: String,
    status: String,
    agent: String,
    image_url: String,
    avatar_src: String,
    avatar_fallback: String,
    uptime: String,
    logs_ws_path: String,
    /// Why a create or turn settled as `failed`. Only rendered for `failed`.
    error: Option<String>,
    can_stop: bool,
}

fn detail_view(session: &SessionRecord) -> SessionDetailView {
    SessionDetailView {
        name: session.address().to_string(),
        id: session.id.clone(),
        status: session.status.as_str().to_string(),
        agent: session.agent.clone(),
        image_url: image_url(&session.agent).unwrap_or_else(|| session.agent.clone()),
        avatar_src: avatar_src(session),
        avatar_fallback: avatar_href(&session.agent, None),
        uptime: format_uptime_now(&session.created_at),
        logs_ws_path: format!("/v1/sessions/{}/logs/ws", session.id),
        error: session.error.clone(),
        can_stop: matches!(
            session.status,
            SessionStatus::Running
                | SessionStatus::Idle
                | SessionStatus::Creating
                | SessionStatus::Failed
        ),
    }
}

fn document_head(title: &str, extra_css: &str) -> String {
    let base = kit_base();
    let base_attr = esc(&base);
    let base_js = serde_json::to_string(&base).unwrap_or_else(|_| "\"/\"".to_string());
    format!(
        r##"<!DOCTYPE html>
<html lang="en" data-vk-theme="dark" data-kit-base="{base_attr}">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <meta name="slopkit-ui-base" content="{base_attr}" />
  <title>{title}</title>
  <link rel="preconnect" href="https://fonts.googleapis.com" />
  <link rel="preconnect" href="https://fonts.gstatic.com" crossorigin />
  <link href="https://fonts.googleapis.com/css2?family=Bricolage+Grotesque:opsz,wght@12..96,400..800&family=Geist+Mono:wght@400..600&display=swap" rel="stylesheet" />
  <link rel="stylesheet" href="{base_attr}slopkit-ui.css" />
  <script>globalThis.__SLOPKIT_UI_BASE__ = {base_js};</script>
  <script type="importmap">{{"imports":{{"@slopkit/":"{base}","@slopkit/chat":"{base}chat/elements.js","@slopkit/chat/transport":"{base}chat/transport.js"}}}}</script>
  <style>{css}{extra}</style>
</head>"##,
        title = esc(title),
        css = CSS,
        extra = extra_css,
    )
}

/// The site bar. `extra` joins the mobile menu only: the session page puts its
/// tabs and Stop there, so a phone shows one hamburger instead of two.
fn site_navbar(current: &str, extra: &str) -> String {
    let sessions_current = if current == "sessions" {
        " aria-current=\"page\""
    } else {
        ""
    };
    format!(
        r##"<vk-navbar sticky brand-href="/">
    <span slot="brand" class="brand-slot">
      {mark}
      Rig
    </span>
    <a class="nav-link" href="/"{sessions_current}>Sessions</a>
    <button type="button" class="nav-link" data-open-settings>Settings</button>
    {extra}
  </vk-navbar>"##,
        mark = RIG_MARK,
        extra = extra,
    )
}

/// A form or route failed. Render a page, not a bare text body: the browser
/// keeps the session list and a link back.
fn render_error_page(title: &str, message: &str, token_state: &str) -> String {
    format!(
        r##"{head}
<body>
  {navbar}
  <div class="page-shell">
    <div class="hero">
      <h1 class="hero-title">{title}</h1>
      <p class="hero-lede">{message}</p>
      <p><a class="chip" href="/">Back to sessions</a></p>
    </div>
  </div>
  {settings}
  {scripts}
</body>
</html>
"##,
        head = document_head(title, ""),
        navbar = site_navbar("sessions", ""),
        title = esc(title),
        message = esc(message),
        settings = settings_panel(token_state),
        scripts = page_scripts(""),
    )
}

fn render_summary_page(
    sessions: &[SessionSummaryView],
    token_state: &str,
    agents: &[StartAgentOption],
    show_archived: bool,
) -> String {
    let body = if sessions.is_empty() {
        r#"<p class="empty">No agents running</p>"#.to_string()
    } else {
        let mut ordered: Vec<&SessionSummaryView> = sessions.iter().collect();
        ordered.sort_by_key(|session| status_rank(&session.status));
        let valid = token_state == "valid";
        let rows: String = ordered
            .iter()
            .map(|session| session_row(session, valid))
            .collect();
        format!(r#"<ul class="catalog-list">{rows}</ul>"#)
    };
    let list = format!(r#"<div id="session-list">{body}</div>"#);
    let archived_link = if show_archived {
        r#"<a class="chip" href="/">Hide archived</a>"#.to_string()
    } else {
        r#"<a class="chip" href="/?archived=1">Show archived</a>"#.to_string()
    };
    format!(
        r##"{head}
<body>
  {navbar}
  <div class="page-shell">
    <div class="hero-row">
      <div class="hero">
        <h1 class="hero-title">Sessions on this host</h1>
        <p class="hero-lede">Creating, running, idle, and failed sessions on this runtime.</p>
        {archived_link}
      </div>
      <div class="stats-row" id="stats-row">
        <vk-stat title="Sessions" value="{count}" variant="outlined"></vk-stat>
        <vk-stat title="Version" value="{version}" variant="outlined"></vk-stat>
      </div>
    </div>
    {start_form}
    {list}
    <footer class="site-footer">rig-runtime {version}</footer>
  </div>
  {settings}
  {scripts}
</body>
</html>
"##,
        head = document_head("SlopKit Rig runtime", ""),
        navbar = site_navbar("sessions", ""),
        count = sessions.len(),
        version = esc(RUNTIME_VERSION),
        start_form = start_form(token_state, agents),
        archived_link = archived_link,
        settings = settings_panel(token_state),
        scripts = page_scripts(&format!(
            "{}{}",
            start_agent_script(),
            SUMMARY_REFRESH_SCRIPT
        )),
    )
}

fn status_chip_class(status: &str) -> &'static str {
    match status {
        "creating" => "chip chip-creating",
        "failed" => "chip chip-failed",
        "archived" | "stopped" | "recycled" => "chip chip-muted",
        _ => "chip",
    }
}

fn status_rank(status: &str) -> u8 {
    match status {
        "creating" | "running" => 0,
        "idle" => 1,
        "failed" => 2,
        "archived" => 3,
        _ => 4,
    }
}

fn session_row(session: &SessionSummaryView, token_valid: bool) -> String {
    let chip = status_chip_class(&session.status);
    let progress = session
        .progress
        .as_ref()
        .map(|p| format!("<span>{}</span>", esc(p)))
        .unwrap_or_default();
    let stop = if session.can_stop && token_valid {
        stop_form(&session.name)
    } else {
        String::new()
    };
    let error = session
        .error
        .as_ref()
        .filter(|error| !error.trim().is_empty())
        .map(|error| {
            format!(
                "<p class=\"session-error-inline\" title=\"{}\">{}</p>",
                esc(error),
                esc(error)
            )
        })
        .unwrap_or_default();
    format!(
        r##"<li class="catalog-row">
    <img class="avatar" src="{avatar}" alt="{name}" data-avatar-fallback="{avatar_fallback}" />
    <div class="catalog-row-body">
      <h3><a class="row-link" href="/sessions/{name_url}">{name}</a></h3>
      <p class="image-ref">{image_html}</p>
      <p class="catalog-meta">
        {progress}
        <span>uptime {uptime}</span>
        <span>root {root}</span>
        <span>home {home}</span>
        <span>memory {memory}</span>
      </p>
      {error}
    </div>
    <div class="catalog-aside">
      <span class="{chip}">{status}</span>
      <div class="aside-actions">
        <a class="logs-btn" href="/sessions/{name_url}" aria-label="Open session {name}">Open</a>
        {stop}
      </div>
    </div>
  </li>"##,
        avatar = session.avatar_src,
        avatar_fallback = session.avatar_fallback,
        name = esc(&session.name),
        image_html = session.image_html,
        progress = progress,
        uptime = esc(&session.uptime),
        root = esc(&session.root),
        home = esc(&session.home),
        memory = esc(&session.memory),
        error = error,
        chip = chip,
        status = esc(&session.status),
        name_url = rig_core::core::url::encode_path_segment(&session.name),
    )
}

fn settings_panel(token_state: &str) -> String {
    let status = match token_state {
        "valid" => "Token saved.",
        "invalid" => "Token is invalid.",
        _ => "Enter an API token to start and stop agents.",
    };
    let open = if token_state == "invalid" {
        " open"
    } else {
        ""
    };
    format!(
        r##"<vk-modal id="settings"{open}>
    <span slot="title">Settings</span>
    <p class="token-status">{status}</p>
    <form class="token-form" method="post" action="/settings/token">
      <label for="api-token">API token
        <input id="api-token" type="password" name="token" autocomplete="off" />
      </label>
      <vk-button type="submit" variant="primary">Save</vk-button>
    </form>
  </vk-modal>"##,
        status = esc(status),
    )
}

fn start_form(token_state: &str, agents: &[StartAgentOption]) -> String {
    let disabled = if token_state == "valid" {
        ""
    } else {
        " disabled"
    };
    let options: Vec<serde_json::Value> = agents
        .iter()
        .map(|agent| {
            serde_json::json!({
                "value": agent.image,
                "label": agent.name,
                "hint": agent_hint(agent),
                "initials": agent_initials(&agent.name),
            })
        })
        .collect();
    let options_json = serde_json::to_string(&options).unwrap_or_else(|_| "[]".to_string());
    let agent_options: Vec<serde_json::Value> = agents
        .iter()
        .map(|agent| {
            serde_json::json!({
                "name": agent.name,
                "tag": agent.tag,
                "image": agent.image,
                "avatarSrc": agent.avatar_src,
                "description": agent.description,
                "pulled": agent.pulled,
                "secrets": agent.secrets.iter().map(|secret| serde_json::json!({
                    "name": secret.name,
                    "required": secret.required,
                    "description": secret.description,
                    "default": secret.default,
                    "secret": secret.secret,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let agent_options_json =
        serde_json::to_string(&agent_options).unwrap_or_else(|_| "[]".to_string());
    let face = match agents.first() {
        Some(first) => format!(
            "src=\"{}\" initials=\"{}\"",
            esc(&first.avatar_src),
            esc(&agent_initials(&first.name))
        ),
        None => "initials=\"?\"".to_string(),
    };
    let hint = if token_state == "valid" {
        String::new()
    } else {
        r#"<p class="start-hint">Set an API token in <button type="button" class="link-btn" data-open-settings>Settings</button> to start a session.</p>"#.to_string()
    };
    format!(
        r##"<form class="start-form" method="post" action="/sessions">
      <div class="start-head">
        <h2>Start a session</h2>
        <button type="submit" class="start-btn"{disabled}>Start</button>
      </div>
      {hint}
      <div class="start-fields">
        <div class="agent-field">
          <div class="agent-picker">
            <input type="hidden" id="start-agent" name="agent" required{disabled} />
            <vk-combobox
              id="start-agent-combo"
              label="Agent"
              placeholder="Filter or paste an image"
              options='{options}'
              {disabled_trim}
            ></vk-combobox>
            <div class="agent-picker-face is-empty" aria-hidden="true">
              <vk-avatar id="start-agent-avatar" size="lg" {face}></vk-avatar>
              <span class="agent-picker-copy">
                <span class="agent-picker-name" id="start-agent-name"></span>
                <vk-badge id="start-agent-tag" variant="outline"></vk-badge>
                <span class="agent-picker-note" id="start-agent-note"></span>
              </span>
            </div>
          </div>
          <p class="start-error" id="start-agent-error" role="alert" hidden></p>
          <script type="application/json" id="start-agent-options">{agent_options}</script>
        </div>
        <label for="start-prompt">Prompt
          <textarea id="start-prompt" name="prompt" rows="3" placeholder="Optional first message"{disabled}></textarea>
        </label>
        <label for="start-env">Environment
          <textarea id="start-env" name="env" rows="4" placeholder="KEY=value, one per line; filled from the agent when you pick one" spellcheck="false"{disabled}></textarea>
        </label>
      </div>
    </form>"##,
        disabled = disabled,
        disabled_trim = disabled.trim(),
        options = esc(&options_json),
        agent_options = agent_options_json.replace('<', "\\u003c"),
        face = face,
        hint = hint,
    )
}

/// The hint a combobox row shows: the tag, plus the pull marker when starting
/// this option will fetch the image first. This is the list surface of the
/// "will pull on start" marker — the combobox renders `hint` as its row text, so
/// the marker needs no reach into the element's shadow root.
fn agent_hint(agent: &StartAgentOption) -> String {
    if agent.pulled {
        format!("@{}", agent.tag)
    } else {
        format!("@{} · pulls on first start", agent.tag)
    }
}

/// The "connect an editor" block, on a session page or an agent card.
/// A string as a JavaScript literal that cannot end the enclosing script block.
fn script_literal(value: &str) -> String {
    serde_json::to_string(value)
        .unwrap_or_else(|_| "\"\"".to_string())
        .replace('<', "\\u003c")
}

/// The "connect an editor" block, on a session page or an agent card.
///
/// The page cannot mint a ticket at render time: that would put a credential in
/// every cached response. It mints one on click, with the cookie the page already
/// has, and shows the command and the `rig://` link that follow from it. With a
/// session it also offers the pinned command, which is how the runtime hands one
/// existing session back to an editor.
fn connect_editor_block(agent: &str, session: Option<&str>) -> String {
    format!(
        r##"<details class="connect-editor" id="connect-editor">
    <summary>Connect an editor</summary>
    <div class="connect-editor-body">
      <p>Run this in a terminal, or open the link. Both set the runtime and add the agent to your editor.</p>
      <button type="button" class="link-btn" id="connect-editor-mint">Show command</button>
      <pre id="connect-editor-output" hidden></pre>
      <p class="connect-editor-note">Then start a thread in the editor and pick the entry rig added. A pinned session stays here for <code>rig acp --session</code>.</p>
      {card}
    </div>
  </details>
  <script>
    (() => {{
      const agent = {agent};
      const session = {session};
      const button = document.getElementById("connect-editor-mint");
      const output = document.getElementById("connect-editor-output");
      if (!button || !output) return;
      button.addEventListener("click", async () => {{
        button.disabled = true;
        try {{
          const response = await fetch("/v1/connect-tickets", {{ method: "POST", credentials: "same-origin" }});
          if (!response.ok) throw new Error("the runtime refused to mint a ticket");
          const {{ ticket }} = await response.json();
          const runtime = location.origin;
          const params = new URLSearchParams({{ runtime, agent, ticket }});
          const link = "rig://acp?" + params.toString();
          const lines = ["rig acp --link '" + link + "'"];
          if (session) {{
            lines.push("");
            lines.push("rig acp --runtime " + runtime + " --agent " + agent + " --session " + session);
          }}
          output.textContent = lines.join("\n");
          output.hidden = false;
        }} catch (error) {{
          output.textContent = String(error);
          output.hidden = false;
        }} finally {{
          button.disabled = false;
        }}
      }});
    }})();
  </script>"##,
        agent = script_literal(agent),
        session = script_literal(session.unwrap_or_default()),
        card = match session {
            Some(_) => format!(
                r#"<p class="connect-editor-note"><a href="/agents/{}">Agent card</a>: image, secrets, and a connect command without a session.</p>"#,
                rig_core::core::url::encode_path_segment(agent)
            ),
            None => String::new(),
        },
    )
}

/// The "connect an editor" modal: same content as the agent card block, opened
/// from the Process tab so it does not take space above the chat.
fn connect_editor_modal(agent: &str, session: &str) -> String {
    format!(
        r##"<dialog class="connect-editor-modal" id="connect-editor-dialog">
  <div class="connect-editor-body">
    <div class="connect-editor-head">
      <h2>Connect an editor</h2>
      <button type="button" class="link-btn" data-close-connect-editor>Close</button>
    </div>
    <p>Run this in a terminal, or open the link. Both set the runtime and add the agent to your editor.</p>
    <button type="button" class="link-btn" id="connect-editor-mint">Show command</button>
    <pre id="connect-editor-output" hidden></pre>
    <p class="connect-editor-note">Then start a thread in the editor and pick the entry rig added. A pinned session stays here for <code>rig acp --session</code>.</p>
    <p class="connect-editor-note"><a href="/agents/{agent_path}">Agent card</a>: image, secrets, and a connect command without a session.</p>
  </div>
  <script>
    (() => {{
      const agent = {agent};
      const session = {session};
      const button = document.getElementById("connect-editor-mint");
      const output = document.getElementById("connect-editor-output");
      if (!button || !output) return;
      button.addEventListener("click", async () => {{
        button.disabled = true;
        try {{
          const response = await fetch("/v1/connect-tickets", {{ method: "POST", credentials: "same-origin" }});
          if (!response.ok) throw new Error("the runtime refused to mint a ticket");
          const {{ ticket }} = await response.json();
          const runtime = location.origin;
          const params = new URLSearchParams({{ runtime, agent, ticket }});
          const link = "rig://acp?" + params.toString();
          const lines = ["rig acp --link '" + link + "'"];
          lines.push("");
          lines.push("rig acp --runtime " + runtime + " --agent " + agent + " --session " + session);
          output.textContent = lines.join("\n");
          output.hidden = false;
        }} catch (error) {{
          output.textContent = String(error);
          output.hidden = false;
        }} finally {{
          button.disabled = false;
        }}
      }});
    }})();
  </script>
</dialog>"##,
        agent_path = rig_core::core::url::encode_path_segment(agent),
        agent = script_literal(agent),
        session = script_literal(session),
    )
}

fn stop_form(name: &str) -> String {
    format!(
        r##"<form class="stop-form" method="post" action="/sessions/{name}/stop">
      <button type="submit" class="stop-btn">Stop</button>
    </form>"##,
        name = rig_core::core::url::encode_path_segment(name),
    )
}

fn page_scripts(extra: &str) -> String {
    format!(
        r##"<script type="module">import '@slopkit/vk-all.js';</script>
  <script>
    const settings = document.getElementById("settings");
    document.querySelectorAll("[data-open-settings]").forEach((btn) => {{
      btn.addEventListener("click", () => settings?.show());
    }});
    const connectDialog = document.getElementById("connect-editor-dialog");
    document.querySelectorAll("[data-open-connect-editor]").forEach((btn) => {{
      btn.addEventListener("click", () => connectDialog?.showModal());
    }});
    document.querySelectorAll("[data-close-connect-editor]").forEach((btn) => {{
      btn.addEventListener("click", () => connectDialog?.close());
    }});
    if (connectDialog) {{
      connectDialog.addEventListener("click", (event) => {{
        if (event.target === connectDialog) connectDialog.close();
      }});
    }}
    document.querySelectorAll("form.stop-form").forEach((form) => {{
      form.addEventListener("submit", (event) => {{
        if (!window.confirm("Stop this session?")) event.preventDefault();
      }});
    }});
    // On a phone the session tabs and Stop live in the site bar's menu. Close
    // that menu once a choice is made; the bar owns its own open state.
    const navbar = document.querySelector("vk-navbar");
    if (navbar) {{
      navbar.addEventListener("click", (event) => {{
        if (event.target.closest(".nav-session-actions [data-tab], .nav-session-actions .stop-btn")) {{
          navbar.removeAttribute("mobile-open");
        }}
      }});
    }}
    // A catalog avatar URL can be stale (the operator's mycroft.png is a 404).
    // Fall back to the generated mark exactly once. A capture listener also
    // covers rows the summary poll replaces after this script runs.
    const swapAvatar = (img) => {{
      if (!(img instanceof HTMLImageElement)) return;
      if (!img.matches("img.avatar[data-avatar-fallback]")) return;
      const fallback = img.getAttribute("data-avatar-fallback");
      if (!fallback || img.dataset.fallbackApplied) return;
      img.dataset.fallbackApplied = "1";
      img.src = fallback;
    }};
    document.addEventListener("error", (event) => swapAvatar(event.target), true);
    document.querySelectorAll("img.avatar[data-avatar-fallback]").forEach((img) => {{
      if (img.complete && img.naturalWidth === 0) swapAvatar(img);
    }});
    {extra}
  </script>"##,
        extra = extra
    )
}

fn render_detail_page(view: &SessionDetailView, token_state: &str) -> String {
    let valid = token_state == "valid";
    let live = matches!(view.status.as_str(), "creating" | "running" | "idle");
    let readonly = if live { "" } else { " readonly" };
    let chip = status_chip_class(&view.status);
    let categories: String = LOG_CATEGORIES
        .iter()
        .map(|category| {
            format!(
                r#"<button type="button" class="process-chip" data-category-chip="{category}" aria-pressed="true">{category}</button>"#
            )
        })
        .collect::<Vec<_>>()
        .join("\n    ");
    let failure = failure_line(view);
    let auth_banner = if valid {
        String::new()
    } else {
        r#"<p class="session-auth-hint">Set an API token in <button type="button" class="link-btn" data-open-settings>Settings</button> to open the chat and stream logs.</p>"#.to_string()
    };
    let stop = if view.can_stop && valid {
        stop_form(&view.name)
    } else {
        String::new()
    };
    let connect_button_mobile = if valid {
        r#"<button type="button" class="nav-link nav-tab connect-editor-open" data-open-connect-editor>Connect editor</button>"#
    } else {
        ""
    };
    let connect_button_inline = if valid {
        r#"<button type="button" class="tab-btn connect-editor-open" data-open-connect-editor>Connect editor</button>"#
    } else {
        ""
    };
    // The same tabs and Stop ride in the site bar's mobile menu, so a phone
    // keeps one hamburger. The inline copy is the desktop layout.
    let nav_actions = format!(
        r##"<div class="nav-session-actions">
      <div class="tabs nav-tabs" role="tablist">
        <button type="button" class="nav-link nav-tab" role="tab" data-tab="session" aria-selected="true">Session</button>
        <button type="button" class="nav-link nav-tab" role="tab" data-tab="process" aria-selected="false">Process</button>
        {connect_button_mobile}
      </div>
      {stop}
    </div>"##,
        connect_button_mobile = connect_button_mobile,
        stop = stop,
    );
    format!(
        r##"{head}
<body class="session-page">
  {navbar}
  <header class="session-nav">
    <div class="session-nav-center">
      <img class="avatar avatar-sm" src="{avatar}" data-avatar-fallback="{avatar_fallback}" alt="" />
      <p class="session-id">{name}</p>
      <span id="session-status-chip" class="{chip}">{status}</span>
    </div>
    <div class="session-nav-actions" id="session-actions">
      <div class="tabs" role="tablist">
        <button type="button" class="tab-btn" role="tab" data-tab="session" aria-selected="true">Session</button>
        <button type="button" class="tab-btn" role="tab" data-tab="process" aria-selected="false">Process</button>
        {connect_button_inline}
      </div>
      {stop}
    </div>
  </header>
  {failure}
  {auth_banner}
  <div class="process-toolbar" id="process-toolbar" role="group" aria-label="Process categories">
    {categories}
  </div>
  <div class="session-stage">
    <slopkit-chat
      id="pane-session"
      class="log-pane active"
      theme="dark"
      flush
      role="tabpanel"
      data-stream="session"
      {readonly}
    ></slopkit-chat>
    <pre id="pane-process" class="log-pane" role="tabpanel" data-stream="process"></pre>
  </div>
  {connect_editor_modal}
  {settings}
  {scripts}
  {chat}
</body>
</html>
"##,
        head = document_head(&format!("{} — SlopKit Rig", view.name), DETAIL_CSS,),
        navbar = site_navbar("session", &nav_actions),
        avatar = view.avatar_src,
        avatar_fallback = view.avatar_fallback,
        name = esc(&view.name),
        status = esc(&view.status),
        readonly = readonly,
        failure = failure,
        auth_banner = auth_banner,
        connect_button_inline = connect_button_inline,
        connect_editor_modal = if valid {
            connect_editor_modal(&view.agent, &view.name)
        } else {
            String::new()
        },
        stop = stop,
        settings = settings_panel(token_state),
        scripts = page_scripts(&process_script(view, valid)),
        chat = chat_script(view, valid),
    )
}

/// The reason a session failed, shown on the session page. A session that is
/// not `failed` renders nothing, so a stale error from an earlier attempt never
/// sticks to a healthy session.
fn failure_line(view: &SessionDetailView) -> String {
    if view.status != "failed" {
        return String::new();
    }
    let Some(error) = view.error.as_ref().filter(|error| !error.trim().is_empty()) else {
        return String::new();
    };
    format!(
        "<p class=\"session-error\" id=\"session-error\">{}</p>",
        esc(error)
    )
}

fn chat_script(view: &SessionDetailView, valid: bool) -> String {
    let session_id = json_for_script(&view.id);
    let agent = json_for_script(&view.agent);
    let uptime = json_for_script(&view.uptime);
    let image = json_for_script(&view.image_url);
    let status = json_for_script(&view.status);
    let valid = if valid { "true" } else { "false" };
    CHAT_SCRIPT
        .replace("__SESSION_ID__", &session_id)
        .replace("__AGENT__", &agent)
        .replace("__UPTIME__", &uptime)
        .replace("__IMAGE__", &image)
        .replace("__STATUS__", &status)
        .replace("__VALID__", valid)
}

/// The picker script. The "will pull on first start" marker reaches the user on
/// two surfaces, both inside this form rather than inside the combobox's shadow
/// root: the option `hint` the combobox renders as list text, and the face note
/// the `paintAgent` path fills for the selected row.
///
/// The combobox renders its option rows behind a shadow root — the
/// `vk-combobox::part(wrapper)` rule below and the `shadowRoot.querySelector`
/// call in this script both depend on that — so a light-DOM query for the rows
/// finds none. Marking them from here is not possible; the marker has to ride on
/// data the combobox is handed.
fn start_agent_script() -> String {
    START_AGENT_SCRIPT.to_string()
}

/// JSON for an inline `<script>` body. `serde_json` escapes quotes but not
/// `<`, so an agent ending in `</script>` would close the block.
fn json_for_script(value: &str) -> String {
    serde_json::to_string(value)
        .unwrap_or_else(|_| "\"\"".to_string())
        .replace('<', "\\u003c")
}

fn process_script(view: &SessionDetailView, valid: bool) -> String {
    let ws = json_for_script(&view.logs_ws_path);
    let session_id = json_for_script(&view.id);
    let status = json_for_script(&view.status);
    let categories = serde_json::to_string(&LOG_CATEGORIES).unwrap_or_else(|_| "[]".into());
    PROCESS_SCRIPT
        .replace("__CATEGORIES__", &categories)
        .replace("__LOGS_WS__", &ws)
        .replace("__SESSION_ID__", &session_id)
        .replace("__STATUS__", &status)
        .replace("__VALID__", if valid { "true" } else { "false" })
        .replace("__HB__", &LOGS_WS_HEARTBEAT_MS.to_string())
        .replace("__STALE__", &LOGS_WS_STALE_MS.to_string())
        .replace("__RECONNECT__", &LOGS_WS_RECONNECT_MS.to_string())
}

// ---------------------------------------------------------------------------
// Static assets (ported verbatim; lime colors inlined)
// ---------------------------------------------------------------------------

const RIG_MARK: &str = r##"<svg viewBox="0 0 80 80" fill="none" xmlns="http://www.w3.org/2000/svg" aria-hidden="true">
  <rect width="80" height="80" rx="20" fill="url(#rig-nav)"/>
  <rect x="38" y="16" width="4" height="48" rx="1.5" fill="#fff"/>
  <rect x="20" y="24" width="40" height="3.5" rx="1.75" fill="#fff" fill-opacity="0.95"/>
  <rect x="24" y="36" width="32" height="3.5" rx="1.75" fill="#fff" fill-opacity="0.8"/>
  <rect x="28" y="48" width="24" height="3.5" rx="1.75" fill="#fff" fill-opacity="0.65"/>
  <rect x="16" y="62" width="48" height="6" rx="2" fill="#fff" fill-opacity="0.92"/>
  <defs>
    <linearGradient id="rig-nav" x1="12" y1="10" x2="68" y2="70" gradientUnits="userSpaceOnUse">
      <stop stop-color="#84cc16"/>
      <stop offset="1" stop-color="#4d7c0f"/>
    </linearGradient>
  </defs>
</svg>"##;

const CSS: &str = r##"
:root {
  --font-display: "Bricolage Grotesque", ui-sans-serif, system-ui, sans-serif;
  --rig-primary: #84cc16;
  --rig-secondary: #4d7c0f;
  --page-bg: #0a0c10;
  --text: #e8e8ec;
  --text-muted: #8b92a0;
  --surface: #12151c;
  --surface-border: #252a36;
  --surface-divider: #1e232d;
  --vk-color-primary: var(--rig-primary);
  --vk-color-primary-hover: #a3e635;
  --vk-color-accent: var(--rig-secondary);
  --vk-gradient-brand-end: var(--rig-secondary);
  --vk-navbar-max-width: 80rem;
  color-scheme: dark;
}
*, *::before, *::after { box-sizing: border-box; }
html, body { margin: 0; min-height: 100vh; }
body {
  font-family: ui-sans-serif, system-ui, sans-serif;
  font-size: 1rem;
  line-height: 1.5;
  color: var(--text);
  background:
    radial-gradient(ellipse 80% 45% at 50% -5%, color-mix(in srgb, var(--rig-primary) 18%, transparent), transparent),
    var(--page-bg);
}
a { color: var(--rig-primary); text-decoration: none; }
a:hover { text-decoration: underline; }
.brand-slot { display: inline-flex; align-items: center; gap: 0.7rem; font-family: var(--font-display); font-weight: 800; letter-spacing: -0.04em; }
.brand-slot svg { width: 2.1rem; height: 2.1rem; display: block; filter: drop-shadow(0 8px 18px color-mix(in srgb, var(--rig-primary) 35%, transparent)); }
.nav-link { appearance: none; font: inherit; background: none; border: 0; color: var(--text-muted); text-decoration: none; font-weight: 600; font-size: 0.92rem; padding: 0.35rem 0.55rem; cursor: pointer; }
.nav-link:hover, .nav-link[aria-current="page"] { color: var(--text); text-decoration: none; }
.nav-link[aria-current="page"] { color: var(--rig-primary); }
.page-shell { width: 100%; max-width: 80rem; margin: 0 auto; padding: 1.5rem 1.5rem 4rem; }
.hero { margin-bottom: 1.25rem; }
.hero-title { margin: 0 0 0.75rem; font-family: var(--font-display); font-size: clamp(1.5rem, 2.2vw + 0.75rem, 2.25rem); font-weight: 700; letter-spacing: -0.03em; line-height: 1.15; }
.hero-lede { margin: 0; max-width: 40rem; font-size: 1.125rem; color: var(--text-muted); }
.hero-row { display: grid; gap: 1.25rem; margin-bottom: 2rem; }
.hero-row .hero { margin-bottom: 0; }
.hero-row .stats-row { margin: 0; }
.stats-row { display: grid; grid-template-columns: repeat(2, 1fr); gap: 1rem; margin: 1.5rem 0 2rem; }
@media (min-width: 768px) { .stats-row { grid-template-columns: repeat(2, minmax(0, 16rem)); } }
@media (min-width: 900px) {
  .hero-row { display: flex; align-items: flex-start; justify-content: space-between; gap: 2rem; }
  .hero-row .hero { min-width: 0; }
  .hero-row .stats-row { flex: none; grid-template-columns: repeat(2, minmax(0, 11rem)); }
}
.catalog-list { display: flex; flex-direction: column; gap: 0.75rem; margin: 0; padding: 0; list-style: none; }
.catalog-row { display: grid; grid-template-columns: auto 1fr; gap: 0.9rem 1.1rem; padding: 1.1rem 1.2rem; border-radius: 1rem; border: 1px solid var(--surface-border); background: var(--surface); color: inherit; }
.catalog-row-body { min-width: 0; }
.catalog-row-body h3 { margin: 0 0 0.25rem; font-family: var(--font-display); font-size: 1.25rem; font-weight: 700; letter-spacing: -0.03em; color: var(--rig-primary); overflow-wrap: anywhere; }
.catalog-row-body h3 a { color: inherit; overflow-wrap: anywhere; }
.catalog-row-body h3 a:hover { text-decoration: underline; }
.image-ref { margin: 0; font-family: "Geist Mono", ui-monospace, monospace; font-size: 0.8rem; color: var(--text-muted); word-break: break-all; }
.catalog-meta { display: flex; flex-wrap: wrap; gap: 0.35rem 0.85rem; margin: 0.55rem 0 0; font-size: 0.8rem; color: var(--text-muted); font-variant-numeric: tabular-nums; }
.catalog-aside { display: flex; flex-direction: column; align-items: flex-end; gap: 0.5rem; }
@media (min-width: 768px) { .catalog-row { grid-template-columns: auto 1fr auto; align-items: center; } }
.stop-form { margin: 0; }
.stop-btn { appearance: none; font: inherit; font-size: 13px; font-weight: 600; padding: 6px 12px; border-radius: 999px; border: 1px solid color-mix(in srgb, #f87171 35%, var(--surface-border)); background: color-mix(in srgb, #f87171 10%, transparent); color: #fca5a5; cursor: pointer; }
.stop-btn:disabled { cursor: not-allowed; opacity: 0.4; }
.logs-btn { appearance: none; display: inline-block; font: inherit; font-size: 13px; font-weight: 600; padding: 6px 12px; border-radius: 999px; border: 1px solid color-mix(in srgb, var(--rig-primary) 35%, var(--surface-border)); background: color-mix(in srgb, var(--rig-primary) 10%, transparent); color: var(--rig-primary); text-decoration: none; cursor: pointer; }
.logs-btn:hover { text-decoration: none; filter: brightness(1.08); }
.aside-actions { display: flex; flex-wrap: wrap; gap: 0.4rem; justify-content: flex-end; }
.start-form { display: grid; gap: 0.75rem; margin: 0 0 1.5rem; padding: 1.1rem 1.2rem; border-radius: 1rem; border: 1px solid var(--surface-border); background: var(--surface); }
.start-form h2 { margin: 0; font-family: var(--font-display); font-size: 1.05rem; font-weight: 700; letter-spacing: -0.03em; }
.start-head { display: flex; align-items: center; justify-content: space-between; gap: 0.75rem; }
.start-hint { margin: 0; font-size: 0.85rem; color: var(--text-muted); }
.link-btn { appearance: none; background: none; border: 0; padding: 0; font: inherit; color: var(--rig-primary); text-decoration: underline; cursor: pointer; }
.start-fields { display: grid; gap: 0.7rem; }
@media (min-width: 768px) { .start-fields { grid-template-columns: minmax(16rem, 22rem) 1fr 1fr; align-items: stretch; } }
.start-form label { display: flex; flex-direction: column; gap: 0.3rem; font-size: 0.8rem; color: var(--text-muted); }
.start-form input, .start-form textarea { font: inherit; padding: 0.5rem 0.7rem; border-radius: 0.65rem; border: 1px solid var(--surface-border); background: #0e1016; color: var(--text); }
.start-form textarea { min-height: 4.5rem; resize: vertical; }
.agent-field { min-width: 0; }
.agent-picker { position: relative; min-height: 4.5rem; }
.agent-picker vk-combobox { display: block; min-height: 4.5rem; }
.agent-picker vk-combobox::part(wrapper) { min-height: 4.5rem; align-items: stretch; padding: 0.35rem 0.35rem 0.35rem 0.55rem; border-radius: 0.65rem; background: #0e1016; }
.agent-picker-face { pointer-events: none; position: absolute; inset: 1px 2.5rem 1px 1px; display: flex; align-items: center; gap: 0.7rem; padding: 0.35rem 0.45rem; border-radius: 0.55rem; }
.agent-picker:has(.agent-picker-face:not(.is-empty)) vk-combobox:not([open])::part(input) { color: transparent; caret-color: transparent; }
.agent-picker-face.is-empty { display: none; }
.agent-picker vk-combobox[open] ~ .agent-picker-face { display: none; }
.agent-picker-copy { display: flex; flex-direction: column; gap: 0.15rem; min-width: 0; }
.agent-picker-name { font-size: 0.95rem; font-weight: 650; color: var(--text); letter-spacing: -0.02em; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.agent-picker-note { font-size: 0.72rem; color: var(--text-muted); }
.agent-picker-note[hidden] { display: none; }
.start-btn { appearance: none; font: inherit; font-size: 13px; font-weight: 600; padding: 6px 12px; border-radius: 999px; border: 1px solid color-mix(in srgb, var(--rig-primary) 35%, var(--surface-border)); background: color-mix(in srgb, var(--rig-primary) 10%, transparent); color: var(--rig-primary); cursor: pointer; }
.start-btn:disabled { cursor: not-allowed; opacity: 0.4; }
.start-error { margin: 0.15rem 0 0; font-size: 0.8rem; color: #fca5a5; }
.start-error[hidden] { display: none; }
.token-status { margin: 0 0 0.75rem; font-size: 0.9rem; color: var(--text-muted); }
.token-form { display: flex; flex-wrap: wrap; align-items: flex-end; gap: 0.6rem 0.75rem; margin: 0; }
.token-form label { display: flex; flex-direction: column; gap: 0.3rem; font-size: 0.8rem; color: var(--text-muted); min-width: min(100%, 18rem); flex: 1; }
.token-form input { font: inherit; padding: 0.5rem 0.7rem; border-radius: 0.65rem; border: 1px solid var(--surface-border); background: #0e1016; color: var(--text); }
.avatar { width: 3.5rem; height: 3.5rem; border-radius: 0.9rem; object-fit: cover; border: 1px solid var(--surface-border); background: #0e1016; flex-shrink: 0; }
.avatar-sm { width: 1.75rem; height: 1.75rem; border-radius: 0.45rem; }
.chip { display: inline-flex; align-items: center; padding: 6px 10px; border-radius: 999px; border: 1px solid color-mix(in srgb, var(--rig-primary) 22%, var(--surface-border)); background: color-mix(in srgb, var(--rig-primary) 6%, transparent); font-size: 13px; font-weight: 600; color: var(--rig-primary); }
.chip-creating { border-color: color-mix(in srgb, #fbbf24 40%, var(--surface-border)); background: color-mix(in srgb, #fbbf24 10%, transparent); color: #fbbf24; }
.chip-failed { border-color: color-mix(in srgb, #f87171 35%, var(--surface-border)); background: color-mix(in srgb, #f87171 10%, transparent); color: #fca5a5; }
.chip-muted { border-color: var(--surface-border); background: transparent; color: var(--text-muted); }
.session-error { flex-basis: 100%; margin: 0.35rem 0 0; padding: 0.45rem 0.6rem; border-radius: 0.5rem; border: 1px solid color-mix(in srgb, #f87171 35%, var(--surface-border)); background: color-mix(in srgb, #f87171 10%, transparent); color: #fca5a5; font-family: "Geist Mono", ui-monospace, monospace; font-size: 0.78rem; white-space: pre-wrap; word-break: break-word; }
.session-error-inline { margin: 0.45rem 0 0; font-size: 0.8rem; color: #fca5a5; display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; word-break: break-word; }
.empty { margin: 0; padding: 1.5rem 1.2rem; border-radius: 1rem; border: 1px dashed var(--surface-border); color: var(--text-muted); }
.site-footer { margin-top: 3rem; padding-top: 1.5rem; border-top: 1px solid var(--surface-divider); color: var(--text-muted); font-size: 0.875rem; }
@media (max-width: 767px) {
  .page-shell { padding: 1.1rem 0.9rem 3rem; }
  .catalog-aside { grid-column: 1 / -1; align-items: flex-start; }
  .aside-actions { justify-content: flex-start; }
  .logs-btn, .stop-btn, .start-btn { min-height: 2rem; display: inline-flex; align-items: center; justify-content: center; }
}
"##;

const DETAIL_CSS: &str = r##"
html { height: 100%; min-height: 0; }
body.session-page { display: flex; flex-direction: column; height: 100vh; height: 100dvh; min-height: 0; overflow: hidden; background: var(--page-bg); }
.agent-page { background: var(--page-bg); }
.agent-card { max-width: 46rem; margin: 2rem auto; padding: 0 1rem; display: flex; flex-direction: column; gap: 0.75rem; }
.agent-card-head { display: flex; align-items: center; gap: 0.75rem; }
.agent-card-head h1 { margin: 0; font-size: 1.5rem; }
.agent-card-desc { margin: 0; color: var(--text); }
.agent-card-note { margin: 0; color: var(--text-muted); font-size: 0.9rem; }
.agent-card-list { margin: 0; padding-left: 1.1rem; color: var(--text-muted); }
.agent-card-section h2 { margin: 0 0 0.3rem; font-size: 1rem; }
.agent-card .connect-editor { margin: 0; }
.connect-editor { margin: 0.45rem 1rem; border: 1px solid var(--surface-border); border-radius: 0.65rem; padding: 0.5rem 0.75rem; background: var(--surface); }
.connect-editor summary { cursor: pointer; font-weight: 600; }
.connect-editor-body { display: flex; flex-direction: column; gap: 0.5rem; padding-top: 0.5rem; }
.connect-editor-body p { margin: 0; color: var(--text-muted); }
.connect-editor-body pre { margin: 0; padding: 0.5rem; border-radius: 0.5rem; background: #0e1016; overflow-x: auto; }
.connect-editor-modal { position: fixed; inset: 0; margin: auto; width: min(34rem, calc(100% - 2rem)); max-height: calc(100vh - 4rem); overflow: auto; padding: 0; border: 1px solid var(--surface-border); border-radius: 1rem; background: var(--surface); color: var(--text); }
.connect-editor-modal::backdrop { background: rgba(0, 0, 0, 0.65); }
.connect-editor-modal .connect-editor-body { padding: 1rem 1.1rem; }
.connect-editor-head { display: flex; align-items: center; justify-content: space-between; gap: 1rem; }
.connect-editor-head h2 { margin: 0; font-family: var(--font-display); font-size: 1.1rem; }
.connect-editor-open { white-space: nowrap; }
.session-nav { display: grid; grid-template-columns: minmax(0, 1fr) auto minmax(0, 1fr); align-items: center; gap: 0.5rem; padding: 0.45rem 1rem; border-bottom: 1px solid var(--surface-border); background: var(--surface); }
.session-nav-center { grid-column: 2; display: flex; align-items: center; justify-content: center; gap: 0.5rem; min-width: 0; }
.session-nav-actions { grid-column: 3; justify-self: end; display: flex; align-items: center; gap: 0.4rem; }
.session-id { margin: 0; font-family: var(--font-display); font-size: 0.95rem; font-weight: 700; letter-spacing: -0.03em; overflow-wrap: anywhere; min-width: 0; text-align: center; }
/* The session tabs and Stop join the site bar's phone menu; above the site
   bar breakpoint they sit inline in the header instead. */
.nav-session-actions { display: none; }
.nav-tab[aria-selected="true"] { color: var(--rig-primary); }
@media (max-width: 768px) {
  .nav-session-actions { display: flex; flex-direction: column; gap: 0.15rem; margin-top: 0.35rem; padding-top: 0.5rem; border-top: 1px solid var(--surface-border); }
  .nav-session-actions .nav-tabs { flex-direction: column; gap: 0.15rem; }
  .nav-session-actions .nav-tab { text-align: left; }
  .nav-session-actions .stop-form { margin: 0.35rem 0 0; }
  .nav-session-actions .stop-btn { width: 100%; }
  .session-nav-actions { display: none; }
}
.tabs { display: flex; gap: 0.35rem; }
.tab-btn { appearance: none; font: inherit; font-size: 0.8rem; font-weight: 600; padding: 0.28rem 0.7rem; border-radius: 999px; cursor: pointer; border: 1px solid var(--surface-border); background: transparent; color: var(--text-muted); }
.tab-btn[aria-selected="true"] { border-color: color-mix(in srgb, var(--rig-primary) 40%, var(--surface-border)); background: color-mix(in srgb, var(--rig-primary) 12%, transparent); color: var(--rig-primary); }
.session-page .session-error { margin: 0.45rem 1rem; }
.session-stage { flex: 1; min-height: 0; position: relative; }
.log-pane { display: none; margin: 0; padding: 0.75rem 1rem; position: absolute; inset: 0; overflow: auto; border: 0; border-radius: 0; background: #0e1016; font-family: "Geist Mono", ui-monospace, monospace; font-size: 0.8rem; line-height: 1.45; white-space: pre-wrap; word-break: break-word; color: var(--text); }
.log-pane.active { display: block; }
.log-frame-time { color: var(--text-muted); }
.log-frame-cat { display: none; color: var(--rig-primary); font-weight: 600; }
.log-pane.multi-category .log-frame-cat { display: inline; }
.process-toolbar { display: none; flex-wrap: wrap; align-items: center; gap: 0.35rem; padding: 0.4rem 1rem; border-bottom: 1px solid var(--surface-divider); background: #0e1016; }
.process-toolbar.active { display: flex; }
.process-chip { appearance: none; font: inherit; font-size: 0.7rem; font-weight: 600; padding: 0.15rem 0.55rem; border-radius: 999px; cursor: pointer; border: 1px solid var(--surface-border); background: transparent; color: var(--text-muted); }
.process-chip[aria-pressed="true"] { border-color: color-mix(in srgb, var(--rig-primary) 40%, var(--surface-border)); background: color-mix(in srgb, var(--rig-primary) 12%, transparent); color: var(--rig-primary); }
.session-stage > slopkit-chat.log-pane { min-height: 0; height: 100%; padding: 0; }
.log-line-err { color: #fca5a5; }
.session-auth-hint { margin: 0; padding: 0.45rem 1rem; border-bottom: 1px solid var(--surface-divider); background: #0e1016; color: var(--text-muted); font-size: 0.8rem; }
@media (max-width: 640px) {
  .session-nav { grid-template-columns: 1fr; padding: 0.3rem 0.6rem; }
  .session-nav-center { grid-column: 1; justify-content: flex-start; }
  /* The avatar and the status carry the identity; the full name is too wide for
     a phone and stays available in the Context tab. */
  .session-id { display: none; }
  .session-auth-hint { padding: 0.35rem 0.6rem; }
  .tab-btn, .process-chip { min-height: 2rem; display: inline-flex; align-items: center; }
}
"##;

/// Refresh only the parts of the sessions page that change. A full reload
/// would wipe the start form, the open Settings modal, and scroll position.
const SUMMARY_REFRESH_SCRIPT: &str = r##"
    const REFRESH_MS = 5000;
    let refreshing = false;
    async function refreshSessions() {
      if (refreshing || document.hidden) return;
      // Do not replace rows under the keyboard focus. The uptime text changes
      // every minute, so an unconditional swap would drop focus for keyboard
      // users once a minute.
      const list = document.getElementById("session-list");
      if (list?.contains(document.activeElement)) return;
      refreshing = true;
      try {
        const res = await fetch(location.href, {
          headers: { Accept: "text/html" },
          cache: "no-store",
        });
        if (!res.ok) return;
        const next = new DOMParser().parseFromString(await res.text(), "text/html");
        for (const id of ["stats-row", "session-list"]) {
          const incoming = next.getElementById(id);
          const current = document.getElementById(id);
          if (incoming && current && incoming.innerHTML !== current.innerHTML) {
            current.innerHTML = incoming.innerHTML;
          }
        }
      } catch {} finally {
        refreshing = false;
      }
    }
    setInterval(refreshSessions, REFRESH_MS);
"##;

const START_AGENT_SCRIPT: &str = r##"
    const agentCombo = document.getElementById("start-agent-combo");
    const agentField = document.getElementById("start-agent");
    const agentFace = document.querySelector(".agent-picker-face");
    const agentAvatar = document.getElementById("start-agent-avatar");
    const agentName = document.getElementById("start-agent-name");
    const agentTag = document.getElementById("start-agent-tag");
    const agentOptions = JSON.parse(document.getElementById("start-agent-options")?.textContent || "[]");
    const agentNote = document.getElementById("start-agent-note");
    const agentError = document.getElementById("start-agent-error");
    const envField = document.getElementById("start-env");
    // The combobox resets its input when the list closes, so keep the last
    // typed value here. Otherwise clicking Start after a typed ref submits an
    // empty agent.
    let typedAgent = "";
    function showAgentError(message) {
      if (!agentError) return;
      agentError.textContent = message || "";
      agentError.hidden = !message;
    }
    // The agent's declared env, one KEY=value line per var. A non-secret default
    // is pre-filled so the human sees the value the layer expects; a secret (or a
    // var with no default) is listed by name with an empty value. Each var gets a
    // comment line naming it and its description, so the description can never be
    // read as the value.
    function envLines(agent) {
      const secrets = Array.isArray(agent?.secrets) ? agent.secrets : [];
      if (!secrets.length) return "";
      const lines = [];
      for (const s of secrets) {
        const parts = [s.name + ":"];
        if (s.description) parts.push(s.description);
        parts.push(s.required ? "(required)" : "(optional)");
        lines.push("# " + parts.join(" "));
        lines.push(s.secret || s.default == null ? s.name + "=" : s.name + "=" + s.default);
      }
      return lines.join("\n") + "\n";
    }
    function paintEnv(image) {
      if (!envField) return;
      const hit = agentOptions.find((a) => a.image === image);
      envField.value = hit ? envLines(hit) : "";
    }
    function parseAgentRef(image) {
      try {
        const path = new URL(image).pathname.split("/").pop() || image;
        const at = path.lastIndexOf("@");
        if (at > 0) return { name: path.slice(0, at), tag: path.slice(at + 1) };
        return { name: path, tag: "" };
      } catch {
        const at = image.lastIndexOf("@");
        if (at > 0) return { name: image.slice(0, at), tag: image.slice(at + 1) };
        return { name: image, tag: "" };
      }
    }
    function paintAgent(image) {
      if (!agentField) return;
      agentField.value = image || "";
      paintEnv(image);
      if (image) showAgentError("");
      if (!image) { agentFace?.classList.add("is-empty"); return; }
      const hit = agentOptions.find((a) => a.image === image);
      const parsed = parseAgentRef(image);
      const name = hit?.name || parsed.name;
      const tag = hit?.tag || parsed.tag;
      const avatar = hit?.avatarSrc || ("/avatars/" + encodeURIComponent(name) + ".svg");
      agentFace?.classList.remove("is-empty");
      if (agentAvatar) {
        agentAvatar.setAttribute("src", avatar);
        agentAvatar.setAttribute("initials", (name || "?").slice(0, 2).toUpperCase());
      }
      if (agentName) agentName.textContent = name;
      if (agentTag) { agentTag.textContent = tag ? "@" + tag : ""; agentTag.hidden = !tag; }
      if (agentNote) {
        const pending = hit?.pulled === false;
        agentNote.textContent = pending ? "pulls on first start" : "";
        agentNote.hidden = !pending;
      }
    }
    function commitTyped(raw) {
      const value = (raw || "").trim();
      if (!value) return false;
      const hit = agentOptions.find((a) => a.image === value || a.name === value || a.name + "@" + a.tag === value);
      // A bare filter (for example "agency") is not an image. Only accept a
      // known option, a name@tag, or something with a repo path.
      if (!hit && !value.includes("/") && !value.includes("@")) return false;
      paintAgent(hit ? hit.image : value);
      if (agentCombo && hit) agentCombo.setAttribute("value", hit.image);
      return true;
    }
    agentCombo?.addEventListener("input", () => {
      typedAgent = agentCombo?.shadowRoot?.querySelector("input")?.value?.trim() || "";
    });
    agentCombo?.addEventListener("vk-open", () => { typedAgent = ""; });
    agentCombo?.addEventListener("vk-change", (event) => {
      typedAgent = "";
      paintAgent(event.detail?.value || "");
    });
    const picker = document.querySelector(".agent-picker");
    picker?.addEventListener("paste", (event) => {
      const text = event.clipboardData?.getData("text")?.trim();
      if (!text) return;
      event.preventDefault();
      commitTyped(text);
      if (agentCombo) agentCombo.setAttribute("value", text);
    }, true);
    document.querySelector(".start-form")?.addEventListener("submit", (event) => {
      if (!agentField?.value) {
        const typed = agentCombo?.shadowRoot?.querySelector("input")?.value?.trim() || typedAgent;
        if (typed) commitTyped(typed);
      }
      if (!agentField?.value) {
        event.preventDefault();
        showAgentError("Pick an agent before starting.");
        agentCombo?.focus();
      }
    });
"##;

const CHAT_SCRIPT: &str = r##"<script type="module" id="chat-script">
  import "@slopkit/chat";
  import { acpChat } from "@slopkit/chat/transport";
  const chat = document.getElementById("pane-session");
  const sessionId = __SESSION_ID__;
  const agent = __AGENT__;
  const uptime = __UPTIME__;
  const image = __IMAGE__;
  const status = __STATUS__;
  const valid = __VALID__;
  if (chat && !valid) chat.setAttribute("disabled", "");
  if (chat && valid) {
    // Same-origin page: the session data routes authenticate by cookie, so the
    // element can fetch context/git itself and fill its own tabs.
    chat.setSession({ baseUrl: location.origin, sessionId, agent, uptime, image, status });
    const proto = location.protocol === "https:" ? "wss:" : "ws:";
    const acp = acpChat({ url: proto + "//" + location.host + "/v1/acp", sessionId });
    // Pass the whole client, not just its source: the element then owns the
    // prompt round trip and can finish the turn when `session/prompt` resolves.
    chat.connect(acp);

    // The composer owns the attach-file button. Uploads land in
    // `$HOME/uploads/` (never the workdir); the element turns the returned path
    // into prompt text, so the agent reads the file without a `cd` or a paste.
    const fileInput = document.createElement("input");
    fileInput.type = "file";
    fileInput.multiple = true;
    fileInput.hidden = true;
    document.body.appendChild(fileInput);
    chat.addEventListener("file-request", () => fileInput.click());
    fileInput.addEventListener("change", async () => {
      const files = Array.from(fileInput.files || []);
      fileInput.value = "";
      for (const file of files) {
        const safe = file.name.replace(/[^A-Za-z0-9._-]+/g, "_");
        const relative = "attachments/" + Date.now() + "-" + safe;
        try {
          const response = await fetch(
            "/v1/sessions/" + encodeURIComponent(sessionId) + "/files?path=" + encodeURIComponent(relative),
            { method: "POST", credentials: "same-origin", body: file },
          );
          const body = await response.json().catch(() => ({}));
          if (!response.ok) throw new Error(body.error || response.status + " " + response.statusText);
          chat.addAttachment({
            id: crypto.randomUUID ? crypto.randomUUID() : String(Date.now()) + "-" + safe,
            kind: "file",
            name: file.name,
            path: body.path,
            size: file.size,
          });
        } catch (error) {
          console.error("upload failed", error);
        }
      }
    });
  }
</script>"##;

const PROCESS_SCRIPT: &str = r##"
    const processPane = document.getElementById("pane-process");
    const processToolbar = document.getElementById("process-toolbar");
    const CATEGORIES = __CATEGORIES__;
    const selectedCategories = new Set(CATEGORIES);
    function selectTab(tab) {
      document.querySelectorAll("[data-tab]").forEach((b) => {
        b.setAttribute("aria-selected", b.getAttribute("data-tab") === tab ? "true" : "false");
      });
      document.querySelectorAll(".log-pane").forEach((pane) => {
        pane.classList.toggle("active", pane.getAttribute("data-stream") === tab);
      });
      processToolbar?.classList.toggle("active", tab === "process");
    }
    function applyHashTab() {
      selectTab(location.hash === "#process" ? "process" : "session");
    }
    document.querySelectorAll("[data-tab]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const tab = btn.getAttribute("data-tab");
        selectTab(tab);
        history.replaceState(null, "", tab === "process" ? "#process" : location.pathname + location.search);
      });
    });
    applyHashTab();
    window.addEventListener("hashchange", applyHashTab);
    function frameTime(at) {
      const date = at ? new Date(at) : new Date();
      if (Number.isNaN(date.getTime())) return "--:--:--";
      const pad = (n) => String(n).padStart(2, "0");
      return pad(date.getHours()) + ":" + pad(date.getMinutes()) + ":" + pad(date.getSeconds());
    }
    function syncCategoryChips() {
      document.querySelectorAll("[data-category-chip]").forEach((chip) => {
        const on = selectedCategories.has(chip.getAttribute("data-category-chip"));
        chip.setAttribute("aria-pressed", on ? "true" : "false");
      });
      processPane?.classList.toggle("multi-category", selectedCategories.size > 1);
    }
    function applyCategoryFilter() {
      processPane?.querySelectorAll("[data-category]").forEach((frame) => {
        frame.style.display = selectedCategories.has(frame.getAttribute("data-category")) ? "" : "none";
      });
    }
    document.querySelectorAll("[data-category-chip]").forEach((chip) => {
      chip.addEventListener("click", () => {
        const category = chip.getAttribute("data-category-chip");
        if (selectedCategories.has(category)) selectedCategories.delete(category);
        else selectedCategories.add(category);
        syncCategoryChips();
        applyCategoryFilter();
      });
    });
    syncCategoryChips();
    const wsPath = __LOGS_WS__;
    function appendProcess(frame) {
      if (!processPane || frame.stream !== "process") return;
      const category = frame.category || "runtime";
      const line = document.createElement("span");
      line.className = "log-frame";
      line.setAttribute("data-category", category);
      if (frame.channel === "stderr") line.classList.add("log-line-err");
      const at = document.createElement("span");
      at.className = "log-frame-time";
      at.textContent = frameTime(frame.at) + " ";
      const label = document.createElement("span");
      label.className = "log-frame-cat";
      label.textContent = category + " ";
      const text = document.createElement("span");
      text.textContent = frame.text;
      line.append(at, label, text);
      if (!selectedCategories.has(category)) line.style.display = "none";
      // Only follow the tail when the reader is already at it. Yanking a
      // scrolled-up pane to the bottom makes older lines unreadable.
      const stick = processPane.scrollTop + processPane.clientHeight >= processPane.scrollHeight - 8;
      processPane.appendChild(line);
      if (stick) processPane.scrollTop = processPane.scrollHeight;
    }
    const HEARTBEAT_MS = __HB__;
    const STALE_MS = __STALE__;
    const RECONNECT_MS = __RECONNECT__;
    let stopped = false;
    let opened = false;
    let socket = null;
    let heartbeat;
    let stale;
    let reconnect;
    function clearTimers() {
      if (heartbeat !== undefined) clearInterval(heartbeat);
      if (stale !== undefined) clearTimeout(stale);
      if (reconnect !== undefined) clearTimeout(reconnect);
      heartbeat = stale = reconnect = undefined;
    }
    function detach() {
      if (!socket) return;
      socket.onopen = socket.onclose = socket.onerror = socket.onmessage = null;
      try { socket.close(); } catch {}
      socket = null;
    }
    function scheduleReconnect() {
      clearTimers();
      detach();
      if (stopped) return;
      reconnect = setTimeout(connect, RECONNECT_MS);
    }
    function armStale() {
      if (stale !== undefined) clearTimeout(stale);
      stale = setTimeout(scheduleReconnect, STALE_MS);
    }
    function connect() {
      clearTimers();
      detach();
      if (stopped) return;
      const proto = location.protocol === "https:" ? "wss:" : "ws:";
      opened = false;
      socket = new WebSocket(proto + "//" + location.host + wsPath);
      socket.onopen = () => {
        if (stopped) return;
        opened = true;
        heartbeat = setInterval(() => { try { socket.send(JSON.stringify({ type: "ping" })); } catch {} }, HEARTBEAT_MS);
        armStale();
      };
      socket.onclose = () => {
        if (stopped) return;
        if (!opened) return;
        scheduleReconnect();
      };
      socket.onmessage = (ev) => {
        armStale();
        let msg;
        try { msg = JSON.parse(ev.data); } catch { return; }
        if (msg.type === "ping") { try { socket.send(JSON.stringify({ type: "pong" })); } catch {} return; }
        if (msg.type === "pong") return;
        if (msg.type === "backlog" && Array.isArray(msg.frames)) {
          for (const frame of msg.frames) appendProcess(frame);
        } else if (msg.type === "frame") {
          appendProcess(msg);
        }
      };
    }
    const statusChip = document.getElementById("session-status-chip");
    const sessionId = __SESSION_ID__;
    const initialStatus = __STATUS__;
    let lastStatus = initialStatus;
    if (__VALID__ && statusChip && sessionId) {
      const paintStatus = (status) => {
        if (!status) return;
        statusChip.textContent = status;
        statusChip.className =
          "chip" +
          (status === "creating" ? " chip-creating" : "") +
          (status === "failed" ? " chip-failed" : "") +
          (status === "archived" || status === "stopped" || status === "recycled" ? " chip-muted" : "");
        // The chat derives "running" from its local turn. If the ACP prompt
        // response is lost, the idle session status is the only end-of-turn
        // signal, so end the running turn here too. `finishTurn` is a no-op when
        // the turn already finished.
        const chatEl = document.getElementById("pane-session");
        if (chatEl && status === "idle" && lastStatus === "running") {
          chatEl.finishTurn?.();
        }
        chatEl?.setSession?.({ status });
        // A terminal status changes the whole page: it adds an error line,
        // hides Stop, or makes the composer readonly. A reload is the simplest
        // way to get the server-rendered state.
        const terminal =
          status === "failed" ||
          status === "stopped" ||
          status === "archived" ||
          status === "recycled";
        if (status !== lastStatus && terminal) {
          location.reload();
          return;
        }
        lastStatus = status;
      };
      const pollStatus = async () => {
        try {
          const res = await fetch("/v1/sessions/" + encodeURIComponent(sessionId), { headers: { Accept: "application/json" } });
          if (!res.ok) return;
          const data = await res.json();
          paintStatus(data && data.status);
        } catch {}
      };
      pollStatus();
      setInterval(pollStatus, 5000);
    }
    if (__VALID__) connect();
"##;

#[cfg(test)]
mod tests {
    use super::*;
    use rig_core::core::card::CardSecret;

    #[test]
    fn kit_base_defaults_and_normalizes() {
        assert_eq!(kit_base_from(None), DEFAULT_KIT_BASE);
        assert_eq!(kit_base_from(Some("   ")), DEFAULT_KIT_BASE);
        assert_eq!(
            kit_base_from(Some("http://localhost:5173")),
            "http://localhost:5173/"
        );
        assert_eq!(
            kit_base_from(Some("http://localhost:5173/")),
            "http://localhost:5173/"
        );
        assert_eq!(kit_base_from(Some("/assets/ui")), "/assets/ui/");
    }

    #[test]
    fn kit_base_rejects_unsafe_values() {
        for raw in [
            "javascript:alert(1)",
            "//evil.example/",
            "not a url",
            "<script>",
        ] {
            assert_eq!(kit_base_from(Some(raw)), DEFAULT_KIT_BASE, "{raw}");
        }
    }

    #[test]
    fn form_params_decodes_utf8() {
        // `%C3%A9` is one character, and stays one character: the mojibake this
        // helper replaced stored `renÃ©e` and handed that to the harness.
        let form = form_params("name=ren%C3%A9e&token=a%2Bb");
        assert_eq!(form.get("name").map(String::as_str), Some("renée"));
        assert_eq!(form.get("token").map(String::as_str), Some("a+b"));
    }

    #[test]
    fn form_params_reads_plus_as_a_space() {
        let form = form_params("prompt=caf%C3%A9+au+lait&prompt2=a%2Bb");
        assert_eq!(form.get("prompt").map(String::as_str), Some("café au lait"));
        assert_eq!(form.get("prompt2").map(String::as_str), Some("a+b"));
    }

    #[test]
    fn form_params_splits_before_it_decodes() {
        // A raw `=` stays in the value, and so does an encoded one.
        let form = form_params("env=DATA=a=b&other=DATA%3Da%3Db");
        assert_eq!(form.get("env").map(String::as_str), Some("DATA=a=b"));
        assert_eq!(form.get("other").map(String::as_str), Some("DATA=a=b"));
    }

    #[test]
    fn form_params_survives_a_malformed_escape() {
        let form = form_params("prompt=%aé&raw=%zz");
        assert_eq!(form.get("prompt").map(String::as_str), Some("%aé"));
        assert_eq!(form.get("raw").map(String::as_str), Some("%zz"));
    }

    #[test]
    fn parse_env_block_reads_key_values() {
        let env = parse_env_block(
            "\
# operator session\n\
KIT_TOKEN_OPERATOR=glpat-abc\n\
\n\
RIG_RUNTIME_TOKEN=rt\n\
KIT_SESSION_NAME=agency-operator-c1\n",
        )
        .expect("parses");
        assert_eq!(
            env.get("KIT_TOKEN_OPERATOR").map(String::as_str),
            Some("glpat-abc")
        );
        assert_eq!(env.get("RIG_RUNTIME_TOKEN").map(String::as_str), Some("rt"));
        assert_eq!(env.len(), 3);
    }

    #[test]
    fn parse_env_block_keeps_equals_in_the_value() {
        let env = parse_env_block("DATA=a=b=c").expect("parses");
        assert_eq!(env.get("DATA").map(String::as_str), Some("a=b=c"));
    }

    #[test]
    fn parse_env_block_trims_surrounding_whitespace() {
        let env = parse_env_block("  KEY =  v  ").expect("parses");
        assert_eq!(env.get("KEY").map(String::as_str), Some("v"));
    }

    #[test]
    fn parse_env_block_rejects_a_line_without_equals() {
        let err = parse_env_block("KIT_TOKEN_OPERATOR=ok\nBROKEN line\n").unwrap_err();
        assert!(err.contains("line 2"), "{err}");
    }

    #[test]
    fn parse_env_block_rejects_an_empty_key() {
        let err = parse_env_block("=value").unwrap_err();
        assert!(err.contains("empty key"), "{err}");
    }

    #[test]
    fn parse_env_block_skips_blank_values_and_comments() {
        // The form pre-fills every declared var, secrets with an empty value.
        // A blank value is omitted, not sent as "", and a leading `#` line is a
        // comment rather than a var.
        let env = parse_env_block(
            "\
# GITLAB_TOKEN: operator PAT (required)\n\
GITLAB_TOKEN=\n\
# GITLAB_HOST: GitLab host (optional)\n\
GITLAB_HOST=gitlab.techtailors.net\n",
        )
        .expect("parses");
        assert!(!env.contains_key("GITLAB_TOKEN"));
        assert_eq!(
            env.get("GITLAB_HOST").map(String::as_str),
            Some("gitlab.techtailors.net")
        );
        assert_eq!(env.len(), 1);
    }

    #[test]
    fn start_form_has_an_environment_field() {
        let page = render_summary_page(
            &[],
            "valid",
            &[start_agent_fixture("agency-operator", "latest", true)],
            false,
        );
        assert!(page.contains("name=\"env\""), "{page}");
        assert!(page.contains("for=\"start-env\""), "{page}");
        // The script that fills the field from the picked agent ships on the
        // same page, after the form.
        assert!(page.contains("paintEnv"), "{page}");
    }

    #[test]
    fn agent_options_json_carries_declared_secrets() {
        let mut agent = start_agent_fixture("agency-operator", "latest", true);
        agent.secrets = vec![
            CardSecret {
                name: "GITLAB_TOKEN".to_string(),
                required: true,
                description: Some("operator PAT".to_string()),
                default: None,
                secret: true,
            },
            CardSecret {
                name: "GITLAB_HOST".to_string(),
                required: false,
                description: None,
                default: Some("gitlab.techtailors.net".to_string()),
                secret: false,
            },
        ];
        let html = start_form("valid", &[agent]);
        let json = html
            .split("id=\"start-agent-options\">")
            .nth(1)
            .and_then(|rest| rest.split("</script>").next())
            .expect("options block");
        let parsed: serde_json::Value = serde_json::from_str(json).expect("valid JSON");
        let secrets = parsed[0]["secrets"].as_array().expect("secrets array");
        assert_eq!(secrets.len(), 2);
        assert_eq!(secrets[0]["name"], "GITLAB_TOKEN");
        assert_eq!(secrets[0]["secret"], true);
        assert_eq!(secrets[1]["default"], "gitlab.techtailors.net");
    }

    #[test]
    fn document_head_carries_the_base() {
        // The head embeds the resolved base in the importmap + kit hooks.
        let base = kit_base();
        let head = document_head("t", "");
        assert!(head.contains(&format!("data-kit-base=\"{base}\"")));
        assert!(head.contains(&format!("\"@slopkit/\":\"{base}\"")));
        assert!(head.contains(&format!("globalThis.__SLOPKIT_UI_BASE__ = \"{base}\"")));
    }

    /// The declarations of one CSS rule, without the surrounding braces.
    fn rule_body<'a>(css: &'a str, selector: &str) -> &'a str {
        let Some(start) = css.find(selector) else {
            panic!("no {selector} rule");
        };
        let rest = &css[start..];
        let open = rest.find('{').expect("rule opens") + 1;
        let close = rest[open..].find('}').expect("rule closes");
        &rest[open..open + close]
    }

    /// The body of one `@media (query) { … }` block. The block's closing brace
    /// sits on its own line, which is what makes the body sliceable.
    fn media_block<'a>(css: &'a str, query: &str) -> &'a str {
        let opener = format!("@media ({query}) {{");
        let Some(start) = css.find(&opener) else {
            panic!("no {opener} block");
        };
        let body = &css[start + opener.len()..];
        let Some(end) = body.find("\n}") else {
            panic!("unterminated {opener} block");
        };
        &body[..end]
    }

    fn session_detail_fixture() -> SessionDetailView {
        SessionDetailView {
            name: "review-mr-42".to_string(),
            id: "0f5b2c1a-0000-4000-8000-abcdefabcdef".to_string(),
            status: "idle".to_string(),
            agent: "repo.slopkit.dev/deepwriter@latest".to_string(),
            image_url: "https://repo.slopkit.dev/agents/deepwriter@latest".to_string(),
            avatar_src: "/avatars/deepwriter.svg".to_string(),
            avatar_fallback: "/avatars/deepwriter.svg".to_string(),
            uptime: "2m 3s".to_string(),
            logs_ws_path: "/v1/sessions/0f5b2c1a-0000-4000-8000-abcdefabcdef/logs/ws".to_string(),
            error: None,
            can_stop: false,
        }
    }

    fn start_agent_fixture(name: &str, tag: &str, pulled: bool) -> StartAgentOption {
        StartAgentOption {
            name: name.to_string(),
            tag: tag.to_string(),
            image: format!("https://repo.slopkit.dev/agents/{name}@{tag}"),
            avatar_src: format!("/avatars/{name}.svg"),
            description: String::new(),
            pulled,
            avatar_from_card: false,
            secrets: Vec::new(),
        }
    }

    #[test]
    fn session_page_height_is_viewport_true_with_a_fallback() {
        let body = rule_body(DETAIL_CSS, "body.session-page {");
        let vh = body.find("height: 100vh").expect("vh fallback");
        let dvh = body.find("height: 100dvh").expect("dvh height");
        assert!(vh < dvh, "the vh fallback must come first: {body}");
        assert!(body.contains("min-height: 0"), "{body}");
        assert!(body.contains("overflow: hidden"), "{body}");

        let html = rule_body(DETAIL_CSS, "html {");
        assert!(html.contains("min-height: 0"), "{html}");

        // The base rule would leave the document taller than a phone's visible
        // viewport, so the detail page's own `html` rule has to land after it.
        let page = render_detail_page(&session_detail_fixture(), "valid");
        let base = page
            .find("html, body { margin: 0; min-height: 100vh; }")
            .expect("base html/body rule");
        let override_rule = page
            .find("html { height: 100%; min-height: 0; }")
            .expect("detail html rule");
        assert!(
            base < override_rule,
            "the detail html rule must win on order"
        );
    }

    #[test]
    fn session_page_compact_chrome_below_the_phone_breakpoint() {
        let block = media_block(DETAIL_CSS, "max-width: 640px");
        assert!(
            block.contains(".session-nav { grid-template-columns: 1fr; padding: 0.3rem 0.6rem; }"),
            "{block}"
        );
        assert!(
            block.contains(".session-nav-center { grid-column: 1; justify-content: flex-start; }"),
            "{block}"
        );
        assert!(
            block.contains(".session-id { display: none; }"),
            "the bot name must not crowd the phone header: {block}"
        );
    }

    #[test]
    fn phone_session_actions_ride_in_the_site_bar_menu() {
        let block = media_block(DETAIL_CSS, "max-width: 768px");
        assert!(
            block.contains(".nav-session-actions { display: flex; flex-direction: column;"),
            "{block}"
        );
        assert!(
            block.contains(".session-nav-actions { display: none; }"),
            "the inline actions must yield to the site bar on a phone: {block}"
        );
        let page = render_detail_page(&session_detail_fixture(), "valid");
        assert!(
            !page.contains("session-menu-btn"),
            "the page must not add a second hamburger"
        );
        assert!(page.contains("<div class=\"nav-session-actions\">"));
        assert!(page.contains(
            "<button type=\"button\" class=\"nav-link nav-tab\" role=\"tab\" data-tab=\"session\""
        ));
        assert!(
            page.contains("navbar.removeAttribute(\"mobile-open\")"),
            "a chosen session action closes the site bar menu"
        );
    }

    #[test]
    fn session_page_status_wraps_and_controls_meet_touch_height() {
        let block = media_block(DETAIL_CSS, "max-width: 640px");
        assert!(
            block.contains(
                ".tab-btn, .process-chip { min-height: 2rem; display: inline-flex; align-items: center; }"
            ),
            "{block}"
        );
    }

    #[test]
    fn chat_pane_fills_the_stage() {
        let stage = rule_body(DETAIL_CSS, ".session-stage {");
        assert!(stage.contains("flex: 1; min-height: 0"), "{stage}");
        assert!(
            DETAIL_CSS.contains(
                ".session-stage > slopkit-chat.log-pane { min-height: 0; height: 100%; padding: 0; }"
            ),
            "the chat pane must fill the stage"
        );
    }

    #[test]
    fn catalog_aside_gets_its_own_row_below_the_tablet_breakpoint() {
        let block = media_block(CSS, "max-width: 767px");
        assert!(
            block.contains(".page-shell { padding: 1.1rem 0.9rem 3rem; }"),
            "{block}"
        );
        assert!(
            block.contains(".catalog-aside { grid-column: 1 / -1; align-items: flex-start; }"),
            "{block}"
        );
        assert!(
            block.contains(".aside-actions { justify-content: flex-start; }"),
            "{block}"
        );
        assert!(
            CSS.contains(
                "@media (min-width: 768px) { .catalog-row { grid-template-columns: auto 1fr auto; align-items: center; } }"
            ),
            "desktop keeps the three-column row"
        );
    }

    #[test]
    fn catalog_and_start_controls_meet_touch_height() {
        let block = media_block(CSS, "max-width: 767px");
        assert!(
            block.contains(".logs-btn, .stop-btn, .start-btn { min-height: 2rem;"),
            "{block}"
        );
    }

    #[test]
    fn served_session_page_has_the_compact_chrome_hooks() {
        let page = render_detail_page(&session_detail_fixture(), "valid");
        for needle in [
            "<body class=\"session-page\">",
            "<header class=\"session-nav\">",
            "<div class=\"session-nav-center\">",
            "<img class=\"avatar avatar-sm\" src=\"/avatars/deepwriter.svg\" data-avatar-fallback=\"/avatars/deepwriter.svg\"",
            "<span id=\"session-status-chip\" class=\"chip\">idle</span>",
            "<button type=\"button\" class=\"tab-btn\" role=\"tab\" data-tab=\"session\"",
            "<button type=\"button\" class=\"tab-btn\" role=\"tab\" data-tab=\"process\"",
            "<slopkit-chat",
            "flush",
            "height: 100dvh",
        ] {
            assert!(page.contains(needle), "the served page is missing {needle}");
        }
        assert!(!page.contains("vk-breadcrumb"), "breadcrumbs are gone");
        assert!(!page.contains("session-raw-id"), "raw id moved to Context");
        assert!(!page.contains("session-uptime"), "uptime moved to Context");
        assert!(
            page.contains("const uptime = \"2m 3s\";"),
            "the chat receives uptime"
        );
        assert!(
            page.contains("const image = \"https://repo.slopkit.dev/agents/deepwriter@latest\";"),
            "the chat receives the image ref"
        );
    }

    #[test]
    fn a_stale_avatar_falls_back_to_the_generated_mark() {
        let page = render_detail_page(&session_detail_fixture(), "valid");
        assert!(page.contains("data-avatar-fallback=\"/avatars/deepwriter.svg\""));
        assert!(page.contains("const swapAvatar"));
        let summary =
            render_summary_page(&[summary_fixture("echo-one", "idle")], "valid", &[], false);
        assert!(summary.contains("data-avatar-fallback=\"/avatars/echo.svg\""));
    }

    #[test]
    fn a_failed_session_offers_stop() {
        let mut view = session_detail_fixture();
        view.status = "failed".to_string();
        view.can_stop = true;
        view.error = Some("clone failed".to_string());
        let page = render_detail_page(&view, "valid");
        assert!(page.contains("class=\"stop-form\""), "{page}");
        assert!(page.contains("class=\"stop-btn\""), "{page}");
        assert!(page.contains("clone failed"));
    }

    // --- the start form's union of pulled and published agents ---

    /// The combobox `options` JSON the form embeds.
    fn embedded_options(page: &str) -> Vec<serde_json::Value> {
        let start = page
            .find("options='")
            .expect("the combobox carries options")
            + "options='".len();
        let end = start + page[start..].find('\'').expect("options attribute ends");
        // The attribute is HTML-escaped (`esc` turns `"` into `&quot;`), which a
        // browser decodes back; the test has to do the same.
        let decoded = page[start..end]
            .replace("&quot;", "\"")
            .replace("&#x27;", "'")
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">");
        serde_json::from_str(&decoded).expect("options is JSON")
    }

    /// The `#start-agent-options` list the picker script reads.
    fn embedded_agent_options(page: &str) -> Vec<serde_json::Value> {
        let marker = "<script type=\"application/json\" id=\"start-agent-options\">";
        let start = page.find(marker).expect("agent options script") + marker.len();
        let end = start + page[start..].find("</script>").expect("script ends");
        serde_json::from_str(&page[start..end]).expect("agent options is JSON")
    }

    #[test]
    fn the_page_offers_the_pulled_and_the_catalog_only_agent() {
        let agents = vec![
            start_agent_fixture("deepwriter", "latest", true),
            start_agent_fixture("operator", "latest", false),
        ];
        let page = render_summary_page(&[], "valid", &agents, false);
        let options = embedded_options(&page);
        assert_eq!(options.len(), 2);
        assert_eq!(options[0]["label"], "deepwriter");
        assert_eq!(
            options[0]["value"],
            "https://repo.slopkit.dev/agents/deepwriter@latest"
        );
        assert_eq!(options[0]["hint"], "@latest");
        assert_eq!(options[1]["label"], "operator");
        assert_eq!(options[1]["hint"], "@latest · pulls on first start");

        let rows = embedded_agent_options(&page);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["pulled"], true);
        assert_eq!(rows[1]["pulled"], false);
        assert_eq!(rows[1]["name"], "operator");
    }

    #[test]
    fn every_option_row_carries_its_pull_state_on_the_page() {
        let agents = vec![
            start_agent_fixture("deepwriter", "latest", true),
            start_agent_fixture("operator", "latest", false),
        ];
        let page = render_summary_page(&[], "valid", &agents, false);
        // The marker reaches the user on two surfaces, both in this form:
        // the option hint the combobox renders as list text, and the face note
        // for the selected row. Neither reaches into the combobox's shadow root.
        let options = embedded_options(&page);
        assert_eq!(options[0]["hint"], "@latest");
        assert_eq!(options[1]["hint"], "@latest · pulls on first start");

        let rows = embedded_agent_options(&page);
        assert_eq!(rows[0]["pulled"], true);
        assert_eq!(rows[1]["pulled"], false);

        assert!(page.contains("id=\"start-agent-note\""));
        assert!(page.contains("agentNote.textContent = pending ? \"pulls on first start\" : \"\""));
        // Nothing claims a DOM class the page never applies: the combobox's
        // options live behind a shadow root, so a light-DOM query finds none.
        assert!(!page.contains("not-pulled"));
        assert!(!page.contains("agentRowClasses"));
    }

    #[test]
    fn a_failed_session_shows_the_pull_error() {
        let mut view = session_detail_fixture();
        view.status = "failed".to_string();
        view.error = Some("could not pull 'operator@latest': anonymous GET 404".to_string());
        let page = render_detail_page(&view, "valid");
        assert!(page.contains("<p class=\"session-error\" id=\"session-error\">"));
        assert!(page.contains("could not pull &#x27;operator@latest&#x27;"));
        assert!(page.contains("anonymous GET 404"));
    }

    #[test]
    fn a_healthy_session_has_no_error_line() {
        let mut view = session_detail_fixture();
        // A stale error from an earlier attempt must not stick to a live session.
        view.error = Some("old failure".to_string());
        let page = render_detail_page(&view, "valid");
        assert!(!page.contains("id=\"session-error\""));
        assert!(!page.contains("old failure"));
    }

    #[test]
    fn a_failed_session_without_an_error_renders_no_line() {
        let mut view = session_detail_fixture();
        view.status = "failed".to_string();
        view.error = None;
        let page = render_detail_page(&view, "valid");
        assert!(!page.contains("id=\"session-error\""));
    }

    #[test]
    fn a_stale_pipeline_error_is_escaped() {
        let mut view = session_detail_fixture();
        view.status = "failed".to_string();
        view.error = Some("<script>alert(1)</script>".to_string());
        let page = render_detail_page(&view, "valid");
        assert!(!page.contains("<script>alert(1)</script>"));
        assert!(page.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    }

    #[test]
    fn the_summary_page_does_not_reload_itself() {
        let page = render_summary_page(&[], "valid", &[], false);
        assert!(
            !page.contains("http-equiv=\"refresh\""),
            "a full reload wipes the start form"
        );
        assert!(page.contains("id=\"session-list\""));
        assert!(page.contains("id=\"stats-row\""));
        assert!(page.contains("refreshSessions"));
        assert!(page.contains("REFRESH_MS = 5000"));
        assert!(page.contains("contains(document.activeElement)"));
    }

    #[test]
    fn a_creating_session_page_does_not_reload_itself() {
        let mut view = session_detail_fixture();
        view.status = "creating".to_string();
        let page = render_detail_page(&view, "valid");
        assert!(!page.contains("http-equiv=\"refresh\""));
        assert!(page.contains("location.reload"));
        assert!(page.contains("initialStatus"));
        assert!(page.contains("const terminal ="));
        assert!(page.contains("status === \"failed\""));
        assert!(page.contains("status === \"archived\""));
    }

    #[test]
    fn an_agent_that_closes_the_script_tag_is_escaped() {
        let mut view = session_detail_fixture();
        view.agent = "echo</script><script>window.__pwned=1</script>".to_string();
        let page = render_detail_page(&view, "valid");
        assert!(
            !page.contains("</script><script>window.__pwned"),
            "the agent string closed the chat script block"
        );
        assert!(page.contains("\\u003c/script"));
    }

    #[test]
    fn the_start_form_commits_a_typed_agent_on_submit() {
        let page = render_summary_page(
            &[],
            "valid",
            &[start_agent_fixture("echo", "latest", true)],
            false,
        );
        assert!(page.contains("id=\"start-agent-error\""));
        assert!(page.contains("Pick an agent before starting."));
        assert!(
            !page.contains("typed && agentCombo?.hasAttribute(\"open\")"),
            "the old guard ignores a value typed before the click closed the list"
        );
        assert!(page.contains("let typedAgent = \"\""));
        assert!(page.contains("!value.includes(\"/\") && !value.includes(\"@\")"));
    }

    #[test]
    fn the_start_form_points_to_settings_without_a_token() {
        let missing = start_form("missing", &[]);
        assert!(missing.contains("Set an API token in"));
        assert!(missing.contains("data-open-settings"));
        let valid = start_form("valid", &[]);
        assert!(!valid.contains("Set an API token in"));
    }

    #[test]
    fn the_agent_combobox_is_labelled_and_the_face_hides_input_text() {
        let page = render_summary_page(
            &[],
            "valid",
            &[start_agent_fixture("echo", "latest", true)],
            false,
        );
        assert!(page.contains("label=\"Agent\""));
        assert!(!page.contains("for=\"start-agent-combo\""));
        assert!(page.contains(
            ".agent-picker:has(.agent-picker-face:not(.is-empty)) vk-combobox:not([open])::part(input)"
        ));
    }

    fn summary_fixture(name: &str, status: &str) -> SessionSummaryView {
        SessionSummaryView {
            name: name.to_string(),
            status: status.to_string(),
            progress: None,
            error: None,
            avatar_src: "/avatars/echo.svg".to_string(),
            avatar_fallback: "/avatars/echo.svg".to_string(),
            image_html: "echo".to_string(),
            uptime: "1m".to_string(),
            home: "0 B".to_string(),
            root: "0 B".to_string(),
            memory: "—".to_string(),
            can_stop: matches!(status, "running" | "idle" | "creating"),
        }
    }

    #[test]
    fn failed_sessions_are_listed_and_carry_their_error() {
        let mut view = summary_fixture("echo-broken", "failed");
        view.error = Some("could not pull operator@latest: GET 404".to_string());
        let page = render_summary_page(&[view], "valid", &[], false);
        assert!(page.contains("echo-broken"));
        assert!(page.contains("could not pull operator@latest"));
    }

    #[test]
    fn stopped_sessions_stay_hidden() {
        assert!(!listed(SessionStatus::Stopped, true));
        assert!(!listed(SessionStatus::Recycled, true));
        assert!(listed(SessionStatus::Failed, false));
        assert!(!listed(SessionStatus::Archived, false));
        assert!(listed(SessionStatus::Archived, true));
    }

    #[test]
    fn a_creating_session_can_be_stopped() {
        let mut view = summary_fixture("echo-stuck", "creating");
        view.progress = Some("pulling image".to_string());
        let page = render_summary_page(&[view], "valid", &[], false);
        assert!(page.contains("action=\"/sessions/echo-stuck/stop\""));
        assert!(page.contains("Stop this session?"));
    }

    #[test]
    fn the_session_page_has_a_stop_action() {
        let mut view = session_detail_fixture();
        view.can_stop = true;
        let page = render_detail_page(&view, "valid");
        assert!(page.contains("class=\"stop-form\""));
        assert!(page.contains("Stop this session?"));
    }

    #[test]
    fn the_session_page_offers_a_connect_command_only_with_a_token() {
        let view = session_detail_fixture();
        let page = render_detail_page(&view, "valid");
        assert!(page.contains("Connect an editor"));
        assert!(page.contains("rig://acp?"));
        assert!(page.contains("--session"));
        // The ticket is minted on click, never at render time.
        assert!(!page.contains("&ticket="));

        let page = render_detail_page(&view, "missing");
        assert!(!page.contains("Connect an editor"));
    }

    #[test]
    fn the_agent_card_offers_a_connect_command() {
        let agent = start_agent_fixture("deepwriter", "latest", true);
        let page = render_agent_page(&agent, "valid");
        assert!(page.contains("<h1>deepwriter</h1>"));
        assert!(page.contains("Connect an editor"));
        assert!(page.contains("rig://acp?"));
        assert!(page.contains("deepwriter@latest") || page.contains(&agent.image));
        // No session on this page, so the pinned command is not offered.
        assert!(page.contains("const session = \"\";"));
        // The ticket is minted on click, never rendered.
        assert!(!page.contains("&ticket="));
    }

    #[test]
    fn an_agent_card_without_a_token_does_not_offer_connect() {
        let agent = start_agent_fixture("deepwriter", "latest", true);
        let page = render_agent_page(&agent, "missing");
        assert!(!page.contains("Connect an editor"));
        assert!(page.contains("Set an API token"));
    }

    #[test]
    fn an_unpulled_agent_says_so() {
        let agent = start_agent_fixture("ghost", "latest", false);
        let page = render_agent_page(&agent, "valid");
        assert!(page.contains("Not pulled yet"));
    }

    #[test]
    fn the_session_page_wires_the_chat_file_upload() {
        let view = session_detail_fixture();
        let page = render_detail_page(&view, "valid");
        assert!(page.contains("file-request"));
        assert!(page.contains("/files?path="));
        assert!(page.contains("attachments/"));
        assert!(page.contains("Connect editor"));
        assert!(!page.contains("Attach a file"));
    }

    #[test]
    fn the_connect_editor_modal_cannot_end_its_script() {
        let block = connect_editor_modal("s1</script><script>alert(1)</script>", "s1");
        assert!(!block.contains("</script><script>alert(1)"), "{block}");
        assert!(block.contains("\\u003c/script>"));
    }

    #[test]
    fn a_failed_session_can_be_stopped_from_the_detail_view() {
        let mut session = SessionRecord::new(
            "s1".into(),
            None,
            "echo".into(),
            "nix".into(),
            "echo-failed".into(),
        );
        session.status = SessionStatus::Failed;
        let view = detail_view(&session);
        assert!(view.can_stop);
        assert!(summary_view(&session).can_stop);
    }

    #[test]
    fn the_summary_stats_sit_beside_the_title_on_a_wide_page() {
        let page = render_summary_page(&[], "valid", &[], false);
        assert!(
            page.contains("<div class=\"hero-row\">"),
            "the hero and the stats share one row container"
        );
        let hero = page.find("<div class=\"hero\">").expect("hero");
        let stats = page.find("id=\"stats-row\"").expect("stats");
        assert!(hero < stats, "the stats follow the title in source order");
        assert!(
            page.contains(".hero-row { display: flex; align-items: flex-start; justify-content: space-between; gap: 2rem; }"),
            "a wide page puts the stats on the right"
        );
    }

    #[test]
    fn the_session_name_links_to_the_session_page() {
        let view = summary_fixture("echo-one", "idle");
        let page = render_summary_page(&[view], "valid", &[], false);
        assert!(page.contains("<a class=\"row-link\" href=\"/sessions/echo-one\">echo-one</a>"));
        assert!(page.contains(">Open</a>"));
    }

    #[test]
    fn an_error_page_keeps_the_navigation() {
        let page = render_error_page(
            "Cannot start the session",
            "environment line 2 is not KEY=value",
            "valid",
        );
        assert!(page.contains("<h1 class=\"hero-title\">Cannot start the session</h1>"));
        assert!(page.contains("environment line 2 is not KEY=value"));
        assert!(page.contains("href=\"/\""));
        assert!(page.contains("Back to sessions"));
        assert!(page.contains("id=\"settings\""));
    }

    #[test]
    fn an_image_ref_uses_the_agent_name_for_its_avatar() {
        let href = avatar_href(
            "https://repo.slopkit.dev/agents/agency-developer@b0355d96",
            None,
        );
        assert_eq!(href, "/avatars/agency-developer.svg");
    }

    #[test]
    fn a_custom_avatar_wins_on_every_page() {
        assert_eq!(
            avatar_href("echo", Some("https://cdn.example/face.png")),
            "https://cdn.example/face.png"
        );
    }

    #[test]
    fn the_session_page_uses_the_list_avatar() {
        let view = session_detail_fixture();
        let page = render_detail_page(&view, "valid");
        assert!(page.contains(&format!("src=\"{}\"", view.avatar_src)));
    }

    fn chat_tag(page: &str) -> &str {
        page.split("id=\"pane-session\"")
            .nth(1)
            .and_then(|rest| rest.split('>').next())
            .expect("chat tag")
    }

    #[test]
    fn the_chat_matches_the_dark_page() {
        let page = render_detail_page(&session_detail_fixture(), "valid");
        assert!(page.contains("<slopkit-chat"));
        assert!(chat_tag(&page).contains("theme=\"dark\""));
    }

    #[test]
    fn a_dead_session_has_a_readonly_chat() {
        let mut failed = session_detail_fixture();
        failed.status = "failed".to_string();
        let page = render_detail_page(&failed, "valid");
        assert!(chat_tag(&page).contains("readonly"));

        let live = render_detail_page(&session_detail_fixture(), "valid");
        assert!(!chat_tag(&live).contains("readonly"));
    }

    #[test]
    fn failed_and_archived_chips_are_not_green() {
        assert_eq!(status_chip_class("failed"), "chip chip-failed");
        assert_eq!(status_chip_class("archived"), "chip chip-muted");
        assert_eq!(status_chip_class("idle"), "chip");
        assert!(CSS.contains(".chip-failed {"));
        assert!(CSS.contains(".chip-muted {"));

        let mut failed = session_detail_fixture();
        failed.status = "failed".to_string();
        let page = render_detail_page(&failed, "valid");
        assert!(page.contains("chip chip-failed"));
    }

    #[test]
    fn active_sessions_sort_before_failures() {
        let views = vec![
            summary_fixture("echo-failed", "failed"),
            summary_fixture("echo-idle", "idle"),
            summary_fixture("echo-creating", "creating"),
        ];
        let page = render_summary_page(&views, "valid", &[], false);
        let creating = page.find("echo-creating").expect("creating row");
        let idle = page.find("echo-idle").expect("idle row");
        let failed = page.find("echo-failed").expect("failed row");
        assert!(creating < idle, "creating must come before idle");
        assert!(idle < failed, "active sessions must come before failures");
    }

    #[test]
    fn a_missing_token_hides_stop() {
        let view = summary_fixture("echo-idle", "idle");
        assert!(view.can_stop);
        let page = render_summary_page(&[view], "missing", &[], false);
        assert!(!page.contains("class=\"stop-form\""));
    }

    #[test]
    fn the_session_page_hides_stop_without_a_token() {
        let mut view = session_detail_fixture();
        view.can_stop = true;
        let page = render_detail_page(&view, "missing");
        assert!(!page.contains("class=\"stop-form\""));
    }

    #[test]
    fn an_anonymous_session_page_explains_the_token() {
        let missing = render_detail_page(&session_detail_fixture(), "missing");
        assert!(
            missing.contains("<p class=\"session-auth-hint\">"),
            "no auth hint"
        );
        assert!(missing.contains("data-open-settings"));
        assert!(missing.contains("if (false) connect();"));
        assert!(!missing.contains("id=\"stream-status\""));
        let valid = render_detail_page(&session_detail_fixture(), "valid");
        assert!(!valid.contains("<p class=\"session-auth-hint\">"));
        assert!(valid.contains("if (true) connect();"));
        assert!(!valid.contains("id=\"stream-status\""));
        assert!(!valid.contains("plain-transcript"));
    }

    #[test]
    fn process_logs_follow_the_tail_only_when_at_the_bottom() {
        let page = render_detail_page(&session_detail_fixture(), "valid");
        assert!(page.contains("const stick = processPane.scrollTop"));
        assert!(page.contains("if (stick) processPane.scrollTop"));
    }

    #[test]
    fn long_session_names_wrap_instead_of_overflowing() {
        let heading = rule_body(CSS, ".catalog-row-body h3 {");
        assert!(heading.contains("overflow-wrap: anywhere"), "{heading}");
        let session_id = rule_body(DETAIL_CSS, ".session-id {");
        assert!(
            session_id.contains("overflow-wrap: anywhere"),
            "{session_id}"
        );
    }

    #[test]
    fn token_saves_keep_the_session_path() {
        assert_eq!(
            referrer_path("http://localhost:7443/sessions/ui-live"),
            "/sessions/ui-live"
        );
        assert_eq!(
            referrer_path("https://rig-runtime.slopkit.dev/sessions/x?y=1"),
            "/sessions/x?y=1"
        );
        assert_eq!(referrer_path("/sessions/x"), "/sessions/x");
        assert_eq!(referrer_path("https://example.com/"), "/");
        assert_eq!(referrer_path("https://example.com"), "/");
        assert_eq!(referrer_path(""), "/");
    }
}
