//! Hosted website routes + server-rendered pages.
//!
//! Faithful port of `runtime/src/web/page.ts` (deleted in the Rust cutover).
//! Improvements: the Session tab drives `<slopkit-chat>` through the new
//! `acpChat` ACP transport (`/v1/acp`) instead of a receive-only socket + REST.
//!
//! This file keeps the router, the middleware, the handlers, and the view types
//! the handlers fill. A page's markup lives in `page_<name>`, an embedded script
//! body in `script_<name>`, the furniture every page composes in `shell`, and a
//! block two pages show in its own module (`connect_editor`).

mod chat_modules;
mod connect_editor;
mod page_agent;
mod page_detail;
mod page_device;
mod page_error;
mod page_summary;
mod script_chat;
mod script_process;
mod script_start_agent;
mod script_summary_refresh;
pub(crate) mod session_use;
mod shell;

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
use rig_core::core::avatar::{avatar_path, svg_avatar};
use rig_core::core::html::esc;
use rig_core::core::image_ref::{is_session_image_ref, parse_image_ref, ImageKind};
use rig_core::core::url::form_component;
use rig_runtime_core::log::runtime_log;
use rig_runtime_core::session::{SessionRecord, SessionStatus};
use rig_runtime_core::tokens::{scope, Token};
use rig_runtime_core::web::{
    format_size, format_uptime_now, list_start_agent_options, read_cookie, token_cookie_header,
    TOKEN_COOKIE,
};
use tower_http::compression::CompressionLayer;

use crate::reject::unauthorized;
use crate::AppState;
use page_agent::render_agent_page;
use page_detail::render_detail_page;
use page_error::render_error_page;
use page_summary::render_summary_page;
use session_use::{SessionUse, SessionUses};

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
    kit_base_from(rig_core::core::env::var("SLOPKIT_UI_BASE").ok().as_deref())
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
        .route("/device", get(page_device::page).post(page_device::decide))
        .route("/sessions/{name}/prompt", post(prompt))
        .route("/sessions/{name}/stop", post(stop))
        .route("/settings/token", post(set_token))
        .route("/transcript", get(transcript_root))
        .route("/transcript/", get(transcript_root))
        .route("/transcript/{*path}", get(transcript_asset))
        .route("/avatars/{file}", get(avatar))
        .route("/assets/session-data.js", get(session_data_script))
        .layer(axum::middleware::from_fn_with_state(
            state,
            redeem_login_ticket,
        ))
        .layer(axum::middleware::from_fn(no_store_html))
        // An open page fetches itself whole every few seconds. Only here, not
        // for the whole router: compression would hold back the events of a
        // stream, and an API answer can hold a token, which its compressed
        // size could give away. No page does.
        .layer(CompressionLayer::new())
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
        // Deliberately `"missing"`, not this request's token state: a browser
        // holding a valid cookie must not get the settings panel on an expired
        // login link. Do not route this page through `error_page`.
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
    redirect_with_token_cookie(&location, &state.token, is_secure(request.headers()))
}

/// What the token cookie allows on these pages: `valid` (the administrative
/// token: everything), `creator` (a token that only starts sessions, see
/// [`form_creator`]), `invalid`, or `missing`.
fn token_state(state: &AppState, headers: &HeaderMap) -> &'static str {
    let cookie = headers.get(header::COOKIE).and_then(|v| v.to_str().ok());
    match read_cookie(cookie, TOKEN_COOKIE) {
        None => "missing",
        Some(token) => match state.tokens.validate(&token) {
            Some(valid) if valid.is_administrative() => "valid",
            Some(valid) if may_create_from_form(&valid) => "creator",
            _ => "invalid",
        },
    }
}

/// A non-administrative token starts sessions from the form when it is bound
/// to no session and holds `web` (the hosted UI) and `session:create`.
fn may_create_from_form(token: &Token) -> bool {
    token.session_id.is_none() && token.allows(scope::WEB) && token.allows(scope::SESSION_CREATE)
}

/// The token in the cookie when it may use the start form: the administrative
/// token, or one [`may_create_from_form`] admits. A JWT brings its `agents`
/// list and its bag, as on `POST /v1/sessions`.
fn form_creator(state: &AppState, headers: &HeaderMap) -> Option<Token> {
    let cookie = headers.get(header::COOKIE).and_then(|v| v.to_str().ok());
    let token = state.tokens.validate(&read_cookie(cookie, TOKEN_COOKIE)?)?;
    (token.is_administrative() || may_create_from_form(&token)).then_some(token)
}

/// Whether the cookie's token reaches `session`
/// ([`Token::reaches_session`]): the pages show a visitor only those, and
/// nothing without a token.
fn cookie_reaches(state: &AppState, headers: &HeaderMap, session: &SessionRecord) -> bool {
    cookie_token(state, headers).is_some_and(|token| token.reaches_session(session))
}

/// The cookie's token. A JWT's signature is checked and its claims are opened:
/// for a list, once and not per session.
fn cookie_token(state: &AppState, headers: &HeaderMap) -> Option<Token> {
    let cookie = headers.get(header::COOKIE).and_then(|v| v.to_str().ok());
    read_cookie(cookie, TOKEN_COOKIE).and_then(|raw| state.tokens.validate(&raw))
}

fn token_ok(state: &AppState, headers: &HeaderMap) -> bool {
    token_state(state, headers) == "valid"
}

/// A route or form failed: render the error page with this request's token state.
///
/// The status and the token state always travel together — the page carries the
/// settings panel, so it has to know whether this browser already has a token —
/// so a handler names the status and the words, not the response tuple.
fn error_page(
    state: &AppState,
    headers: &HeaderMap,
    status: StatusCode,
    title: &str,
    message: &str,
) -> Response {
    let page = render_error_page(title, message, token_state(state, headers));
    (status, Html(page)).into_response()
}

/// One trimmed form field. A field the form did not carry reads as `""`, so a
/// route decides what an absent value means instead of matching on `Option`.
fn form_value(form: &HashMap<String, String>, key: &str) -> String {
    form.get(key)
        .map(|value| value.trim().to_string())
        .unwrap_or_default()
}

/// `true` when TLS ended at the proxy in front of us.
fn is_secure(headers: &HeaderMap) -> bool {
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok());
    proto == Some("https")
}

/// A redirect that also plants (or clears, for an empty token) the runtime token
/// cookie.
fn redirect_with_token_cookie(location: &str, token: &str, secure: bool) -> Response {
    let mut response = Redirect::to(location).into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        token_cookie_header(token, secure)
            .parse()
            .expect("valid cookie header"),
    );
    response
}

async fn summary(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    // `?archived=1` is the old link to the archived list; it opens that filter.
    let filter = if params
        .get("archived")
        .is_some_and(|v| v.as_str() == "1" || v.as_str() == "true")
    {
        "archived"
    } else {
        page_summary::summary_filter(params.get("filter").map(String::as_str))
    };
    let mut sessions = state.registry.list_without_secrets().unwrap_or_default();
    let token = cookie_token(&state, &headers);
    sessions.retain(|s| {
        let s = s.as_ref();
        listed(s.status, true) && token.as_ref().is_some_and(|token| token.reaches_session(s))
    });
    // A visitor who sees no session starts no measurement.
    let uses = if sessions.is_empty() {
        Default::default()
    } else {
        let registry = state.registry.clone();
        let measure = move || {
            let mut all = registry.list_without_secrets().unwrap_or_default();
            all.retain(|s| listed(s.as_ref().status, true));
            session_use::measure(&all, std::path::Path::new("/proc"))
        };
        state.session_uses.latest(measure).await
    };
    // Off the async workers: it reads the user config for each session.
    let views = match tokio::task::spawn_blocking(move || summary_views(&sessions, &uses)).await {
        Ok(views) => views,
        Err(err) => {
            return error_page(
                &state,
                &headers,
                StatusCode::INTERNAL_SERVER_ERROR,
                "Session list failed",
                &format!("The session list task failed: {err}."),
            )
        }
    };
    // Awaited, not `block_on`: this handler already runs on a tokio worker, and
    // driving a second runtime from inside one panics the request.
    let catalog_agents = state
        .catalog
        .refresh_async(state.repositories.as_slice(), |repo, err| {
            runtime_log(format!("catalog fetch failed for {repo}: {}", err.message));
        })
        .await;
    let mut agents = list_start_agent_options(&state.data_dir, &catalog_agents);
    // A token limited to some agents is offered those only.
    if let Some(creator) = form_creator(&state, &headers) {
        agents.retain(|agent| {
            creator.admits_agent(&agent.image) || creator.admits_agent(&agent.name)
        });
    }
    Html(render_summary_page(
        &views,
        token_state(&state, &headers),
        &agents,
        filter,
    ))
    .into_response()
}

async fn detail(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Response {
    match state.registry.resolve(&name) {
        Ok(Some(session)) if cookie_reaches(&state, &headers, &session) => Html(
            render_detail_page(&detail_view(&session), token_state(&state, &headers)),
        )
        .into_response(),
        _ => error_page(
            &state,
            &headers,
            StatusCode::NOT_FOUND,
            "Session not found",
            &format!("No session named \"{name}\"."),
        ),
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
        None => error_page(
            &state,
            &headers,
            StatusCode::NOT_FOUND,
            "Agent not found",
            &format!("No agent named \"{name}\" is pulled or published."),
        ),
    }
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
    let Some(creator) = form_creator(&state, &headers) else {
        return unauthorized();
    };
    let form = form_params(&body);
    let agent = form_value(&form, "agent");
    if !creator.admits_agent(&agent) {
        return error_page(
            &state,
            &headers,
            StatusCode::FORBIDDEN,
            "Cannot start the session",
            &format!("This token cannot create {agent} sessions."),
        );
    }
    let bag = match state.tokens.creation_bag(&creator) {
        Ok(bag) => bag,
        Err(err) => {
            return error_page(
                &state,
                &headers,
                StatusCode::INTERNAL_SERVER_ERROR,
                "Cannot start the session",
                &err.message,
            );
        }
    };
    let prompt = form_value(&form, "prompt");
    let name = form_value(&form, "name");
    let name = (!name.is_empty()).then_some(name);
    let env = match parse_env_block(form.get("env").map(String::as_str).unwrap_or("")) {
        Ok(env) => env,
        Err(message) => {
            return error_page(
                &state,
                &headers,
                StatusCode::BAD_REQUEST,
                "Cannot start the session",
                &message,
            );
        }
    };
    let mut spec = rig_runtime_core::session::SessionSpec {
        id: uuid::Uuid::new_v4().to_string(),
        name,
        agent,
        backend: "nix".to_string(),
        work: (!prompt.is_empty()).then_some(rig_core::session_wire::SessionWork {
            prompt: Some(prompt),
            context: None,
            author: None,
        }),
        workdir: None,
        guest_workdir: None,
        env,
        workspace: None,
        pull: Default::default(),
        home_seed: None,
        bag,
        creator_token: creator.creator_token(),
        trigger_key: None,
    };
    let record = match state.registry.begin_create(&mut spec) {
        Ok(record) => record,
        Err(err) => {
            return error_page(
                &state,
                &headers,
                StatusCode::BAD_REQUEST,
                "Cannot start the session",
                &err.message,
            );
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
        return unauthorized();
    }
    let Ok(Some(session)) = state.registry.resolve(&name) else {
        return error_page(
            &state,
            &headers,
            StatusCode::NOT_FOUND,
            "Session not found",
            &format!("No session named \"{name}\"."),
        );
    };
    let prompt = form_value(&form_params(&body), "prompt");
    if prompt.is_empty() {
        return error_page(
            &state,
            &headers,
            StatusCode::BAD_REQUEST,
            "Prompt is empty",
            "Type a message before sending it.",
        );
    }
    if matches!(
        session.status,
        SessionStatus::Stopped | SessionStatus::Failed | SessionStatus::Suspended
    ) {
        return error_page(
            &state,
            &headers,
            StatusCode::CONFLICT,
            "Session cannot take a prompt",
            &format!(
                "The session is {}. Start a new session instead.",
                session.status.as_str()
            ),
        );
    }
    if let Err(err) = state
        .registry
        .enqueue_turn(
            session.clone(),
            rig_core::session_wire::SessionWork {
                prompt: Some(prompt),
                context: None,
                author: None,
            },
        )
        .await
    {
        return error_page(
            &state,
            &headers,
            StatusCode::SERVICE_UNAVAILABLE,
            "Runtime is restarting",
            &format!(
                "The prompt was not sent: {}. Send it again in a moment.",
                err.message
            ),
        );
    }
    Redirect::to(&format!("/sessions/{}", session.address())).into_response()
}

async fn stop(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Response {
    if !token_ok(&state, &headers) {
        return unauthorized();
    }
    match state.registry.stop(&name).await {
        Ok(session) => {
            state.tokens.revoke_session(&session.id);
            Redirect::to("/").into_response()
        }
        Err(err) => error_page(
            &state,
            &headers,
            StatusCode::NOT_FOUND,
            "Cannot stop the session",
            &err.message,
        ),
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
    let token = form_value(&form_params(&body), "token");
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
    redirect_with_token_cookie(&location, &token, is_secure(&headers))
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

/// The script that fills a `<slopkit-chat>` from this runtime's session routes.
/// It is code without data, and a page on another origin that shows a session
/// imports it from here, so any origin may read it.
async fn session_data_script() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
            // It changes with the runtime, and the routes it calls with it.
            (header::CACHE_CONTROL, "no-cache"),
        ],
        include_str!("session-data.js"),
    )
        .into_response()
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
        .map(|parsed| rig_core::core::image_ref::format_image_ref(&parsed))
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
    rig_runtime_core::session_names::image_name_base(agent).unwrap_or_else(|_| agent.to_string())
}

fn avatar_href(agent: &str, avatar_url: Option<&str>) -> String {
    let spec = avatar_url.unwrap_or("").trim();
    if spec.starts_with("http://") || spec.starts_with("https://") || spec.starts_with('/') {
        return esc(spec);
    }
    avatar_path(&avatar_seed(agent))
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

fn summary_views(
    sessions: &[impl AsRef<SessionRecord>],
    uses: &SessionUses,
) -> Vec<SessionSummaryView> {
    sessions
        .iter()
        .map(AsRef::as_ref)
        .map(|session| summary_view(session, uses.get(&session.id)))
        .collect()
}

/// `uses` is `None` for a session not measured yet.
fn summary_view(session: &SessionRecord, uses: Option<&SessionUse>) -> SessionSummaryView {
    let size = |bytes: Option<u64>| bytes.map(format_size).unwrap_or_else(|| "—".into());
    SessionSummaryView {
        name: session.address().to_string(),
        status: session.status.as_str().to_string(),
        progress: session.progress.clone(),
        error: session.error.clone(),
        avatar_src: avatar_src(session),
        avatar_fallback: avatar_href(&session.agent, None),
        image_html: image_html(&session.agent),
        uptime: format_uptime_now(&session.created_at),
        home: size(uses.and_then(|uses| uses.home)),
        root: size(uses.and_then(|uses| uses.root)),
        memory: size(uses.and_then(|uses| uses.memory)),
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
    chat_modules: Vec<chat_modules::ChatModule>,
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
        chat_modules: session
            .fs
            .as_ref()
            .and_then(|fs| fs.materialize_path.as_deref())
            .map(|root| chat_modules::chat_modules(std::path::Path::new(root)))
            .unwrap_or_default(),
    }
}

fn status_chip_class(status: &str) -> &'static str {
    match status {
        "creating" => "chip chip-creating",
        "running" => "chip chip-running",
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

#[cfg(test)]
mod tests {
    use super::page_detail::connect_editor_modal;
    use super::page_summary::start_form;
    use super::shell::{document_head_from, CSS, DETAIL_CSS};
    use super::*;
    use crate::router;
    use crate::test_support::{
        call, call_raw, crowd, form_request, get, get_with_cookie, mint_jwt, put, test_state,
    };
    use axum::body::Body;
    use axum::http::Request;
    use rig_core::core::card::CardSecret;
    use rig_runtime_core::web::StartAgentOption;
    use serde_json::json;
    use std::sync::Arc;
    use tower::ServiceExt;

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
    fn form_value_trims_and_reads_a_missing_field_as_empty() {
        let form = form_params("agent=%20deepwriter%20");
        assert_eq!(form_value(&form, "agent"), "deepwriter");
        assert_eq!(form_value(&form, "prompt"), "");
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
            "",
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
        let html = start_form("valid", &[agent], false);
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
    fn every_runtime_page_carries_the_kit_hooks_and_the_four_modules() {
        // One head, four pages: an error page, the list, the detail page, and an
        // agent page all go through the shared builder, so all four carry the
        // same skeleton, the same base, and `@slopkit/chat*` in that order.
        let base = kit_base();
        let hooks = [
            format!("data-kit-base=\"{base}\""),
            format!("<meta name=\"slopkit-ui-base\" content=\"{base}\" />"),
            format!("globalThis.__SLOPKIT_UI_BASE__ = \"{base}\""),
        ];
        let map = format!(
            "<script type=\"importmap\">{{\"imports\":{{\"@slopkit/\":\"{base}\",\"@slopkit/chat\":\"{base}chat/elements.js\",\"@slopkit/chat/transport\":\"{base}chat/transport.js\",\"@slopkit/chat/cards\":\"{base}chat/cards.js\"}}}}</script>"
        );
        let pages = [
            render_error_page("Not found", "no such session", "valid"),
            render_summary_page(&[], "valid", &[], ""),
            render_detail_page(&session_detail_fixture(), "valid"),
            render_agent_page(&start_agent_fixture("deepwriter", "latest", true), "valid"),
        ];
        for page in &pages {
            for hook in &hooks {
                assert!(page.contains(hook), "missing {hook}");
            }
            assert!(page.contains(&map), "missing the four-entry import map");
            // The skeleton is emitted exactly once. `document_head` already opens
            // the document, so a page that wraps it again answers with two
            // doctypes: that is how `/agents/<name>` shipped a whole document
            // nested inside its own `<head>`, and browsers quietly merged the two
            // instead of failing. `contains` above cannot see it; counting can.
            assert!(
                page.starts_with("<!DOCTYPE html>"),
                "the document must open with the doctype"
            );
            for tag in ["<!DOCTYPE html>", "<html", "<head>", "</html>"] {
                let count = page.matches(tag).count();
                assert_eq!(count, 1, "the skeleton emits {tag} once, not {count}");
            }
        }
    }

    #[test]
    fn a_base_with_a_quote_cannot_close_the_import_map() {
        // `kit_base_from` only checks the scheme, so the base is an arbitrary
        // string by the time it reaches the document. Each import-map entry is
        // encoded, and the attribute stays HTML-escaped.
        let base = "https://ui.example/\"><meta http-equiv=\"refresh\" ";
        let head = document_head_from(base, "t", "");
        let open = "<script type=\"importmap\">";
        let start = head.find(open).expect("import map") + open.len();
        let end = head[start..].find("</script>").expect("map end") + start;
        let map: serde_json::Value =
            serde_json::from_str(&head[start..end]).expect("the browser can parse this");
        assert_eq!(map["imports"]["@slopkit/"], base);
        assert!(head.contains("data-kit-base=\"https://ui.example/&quot;&gt;&lt;meta"));
        assert!(!head.contains("</script><script>"));
    }

    #[test]
    fn a_name_with_a_quote_and_a_bracket_is_escaped_once_in_the_title() {
        // The builder escapes the title, so callers pass the raw name. A caller
        // that escaped first would render `&amp;#x27;` and still "work".
        let mut view = session_detail_fixture();
        view.name = "o'brien<b>".to_string();
        let page = render_detail_page(&view, "valid");
        assert!(page.contains("<title>o&#x27;brien&lt;b&gt; — SlopKit Rig</title>"));
        assert!(!page.contains("&amp;#x27;"));
        assert!(!page.contains("&amp;lt;"));
    }

    #[test]
    fn a_page_carries_the_shared_chrome_and_its_own_rules_after_it() {
        let page = render_detail_page(&session_detail_fixture(), "valid");
        // The tokens, the reset and the navbar mark come from `rig_core`, so a
        // brand edit there repaints this page instead of drifting from it.
        assert!(page.contains(rig_core::core::html::CHROME_CSS));
        assert!(page.contains(rig_core::core::html::BRAND_CHROME_CSS));
        assert!(page.contains(&rig_core::core::html::slopkit_mark(28)));
        assert_eq!(
            page.matches("<header class=\"sk-header\">").count(),
            1,
            "one header"
        );
        // The page's own rules follow the shared reset, and the detail page's
        // `html` override is the one that depends on that order.
        let reset = page
            .find("html, body { margin: 0; min-height: 100vh; }")
            .expect("shared reset");
        let detail = page
            .find("html { height: 100%; min-height: 0; }")
            .expect("detail html rule");
        assert!(reset < detail);
    }

    #[test]
    fn both_attributes_and_text_escape_through_the_shared_escaper() {
        let page = render_error_page("bad \"quote\"", "it's fine", "valid");
        assert!(page.contains("bad &quot;quote&quot;"));
        assert!(page.contains("it&#x27;s fine"));
        assert!(!page.contains("&#39;"));
    }

    #[test]
    fn an_images_cards_register_before_the_chat_starts_and_only_when_it_does() {
        let mut view = session_detail_fixture();
        view.chat_modules = vec![chat_modules::ChatModule {
            name: "00-acme.js".to_string(),
            source: "registerAcmeCards()".to_string(),
        }];
        let page = render_detail_page(&view, "valid");
        let module = page
            .find("<script type=\"module\" data-chat-module=\"00-acme.js\">registerAcmeCards()</script>")
            .expect("the module");
        assert!(module < page.find("id=\"chat-script\"").expect("the chat script"));
        // Without a login the chat shows nothing, so nothing needs to run.
        let signed_out = render_detail_page(&view, "missing");
        assert!(!signed_out.contains("registerAcmeCards"));
    }

    #[tokio::test]
    async fn any_page_may_import_the_session_data_script() {
        let dir = crate::test_support::tempdir().unwrap();
        let response = router(test_state(dir.path()))
            .oneshot(get("/assets/session-data.js", None))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let headers = response.headers();
        assert_eq!(
            headers[header::CONTENT_TYPE],
            "text/javascript; charset=utf-8"
        );
        assert_eq!(headers[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
    }

    #[test]
    fn cards_come_only_from_an_image_a_trusted_registry_installed() {
        use rig_core::registry::store_trust::{PathSource, StoreTarget};
        let data = crate::test_support::tempdir().unwrap();
        let store = data.path().join("store");
        let base = "0123456789abcdfghijklmnpqrsvwxyz-kit-agent-acme";
        let root = store.join("nix/store").join(base);
        std::fs::create_dir_all(root.join("chat-modules")).unwrap();
        std::fs::write(root.join("chat-modules/00-acme.js"), "cards()").unwrap();
        let count = || chat_modules::chat_modules(&root).len();
        assert_eq!(count(), 0, "nobody is recorded");
        let target = StoreTarget::chroot(&store);
        let logical = format!("/nix/store/{base}");
        let paths = [logical.as_str()];
        let host = "https://other.example/agents/acme/tags/latest";
        target.record(paths, PathSource::Untrusted, host).unwrap();
        assert_eq!(count(), 0, "an upload or another registry");
        target.record(paths, PathSource::Trusted, host).unwrap();
        assert_eq!(count(), 0, "a registry the operator no longer trusts");
        let trusted = "https://repo.slopkit.dev/agents/acme/tags/latest";
        target.record(paths, PathSource::Trusted, trusted).unwrap();
        assert_eq!(count(), 1);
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
            agent: "repo.slopkit.dev/deepwriter:latest".to_string(),
            image_url: "https://repo.slopkit.dev/agents/deepwriter/tags/latest".to_string(),
            avatar_src: "/avatars/deepwriter.svg".to_string(),
            avatar_fallback: "/avatars/deepwriter.svg".to_string(),
            uptime: "2m 3s".to_string(),
            logs_ws_path: "/v1/sessions/0f5b2c1a-0000-4000-8000-abcdefabcdef/logs/ws".to_string(),
            error: None,
            can_stop: false,
            chat_modules: Vec::new(),
        }
    }

    fn start_agent_fixture(name: &str, tag: &str, pulled: bool) -> StartAgentOption {
        StartAgentOption {
            name: name.to_string(),
            tag: tag.to_string(),
            image: format!("https://repo.slopkit.dev/agents/{name}/tags/{tag}"),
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
    }

    #[test]
    fn session_page_compact_chrome_below_the_phone_breakpoint() {
        let block = media_block(DETAIL_CSS, "max-width: 640px");
        assert!(
            block.contains(".session-nav { grid-template-columns: 1fr; padding: 0.45rem 0.9rem; }"),
            "{block}"
        );
        assert!(
            block.contains(".session-nav-center { justify-content: flex-start; }"),
            "{block}"
        );
        assert!(
            block.contains(".session-id { display: none; }"),
            "the bot name must not crowd the phone header: {block}"
        );
    }

    #[test]
    fn phone_session_actions_ride_in_the_site_bar_menu() {
        let block = media_block(DETAIL_CSS, "max-width: 44rem");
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
            page.contains("moreMenu.open = false"),
            "a chosen session action closes the site bar menu"
        );
    }

    #[test]
    fn session_page_status_wraps_and_controls_meet_touch_height() {
        let block = media_block(DETAIL_CSS, "max-width: 640px");
        assert!(
            block.contains(
                ".tab-btn, .process-chip { min-height: 2.5rem; display: inline-flex; align-items: center; }"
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
            block.contains(".page-shell { padding-top: 2rem; }"),
            "{block}"
        );
        assert!(
            block.contains(".catalog-aside { grid-column: 2; flex-direction: row; align-items: center; justify-content: space-between; }"),
            "{block}"
        );
        assert!(
            block.contains(".aside-actions { justify-content: flex-start; }"),
            "{block}"
        );
        assert!(
            CSS.contains(
                "@media (min-width: 768px) { .catalog-row { grid-template-columns: 4.5rem minmax(0, 1fr) auto; } }"
            ),
            "desktop keeps the three-column row"
        );
    }

    #[test]
    fn catalog_and_start_controls_meet_touch_height() {
        let block = media_block(CSS, "max-width: 767px");
        assert!(
            block.contains(".logs-btn, .stop-btn, .start-btn { min-height: 2.75rem; }"),
            "{block}"
        );
    }

    #[test]
    fn served_session_page_has_the_compact_chrome_hooks() {
        let page = render_detail_page(&session_detail_fixture(), "valid");
        for needle in [
            "<body class=\"sk-page session-page\">",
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
            page.contains(
                "const image = \"https://repo.slopkit.dev/agents/deepwriter/tags/latest\";"
            ),
            "the chat receives the image ref"
        );
    }

    #[test]
    fn a_stale_avatar_falls_back_to_the_generated_mark() {
        let page = render_detail_page(&session_detail_fixture(), "valid");
        assert!(page.contains("data-avatar-fallback=\"/avatars/deepwriter.svg\""));
        assert!(page.contains("const swapAvatar"));
        let summary = render_summary_page(&[summary_fixture("echo-one", "idle")], "valid", &[], "");
        assert!(summary.contains("data-avatar-fallback=\"/avatars/echo.svg\""));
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
        let page = render_summary_page(&[], "valid", &agents, "");
        let options = embedded_options(&page);
        assert_eq!(options.len(), 2);
        assert_eq!(options[0]["label"], "deepwriter");
        assert_eq!(
            options[0]["value"],
            "https://repo.slopkit.dev/agents/deepwriter/tags/latest"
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
        let page = render_summary_page(&[], "valid", &agents, "");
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
        view.error = Some("could not pull 'operator:latest': anonymous GET 404".to_string());
        let page = render_detail_page(&view, "valid");
        assert!(page.contains("<p class=\"session-error\" id=\"session-error\">"));
        assert!(page.contains("could not pull &#x27;operator:latest&#x27;"));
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
        let page = render_summary_page(&[], "valid", &[], "");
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
            "",
        );
        assert!(page.contains("id=\"start-agent-error\""));
        assert!(page.contains("Pick an agent before starting."));
        assert!(
            !page.contains("typed && agentCombo?.hasAttribute(\"open\")"),
            "the old guard ignores a value typed before the click closed the list"
        );
        assert!(page.contains("let typedAgent = \"\""));
        assert!(page.contains("!value.includes(\"/\") && !value.includes(\":\")"));
    }

    #[test]
    fn the_start_form_points_to_settings_without_a_token() {
        let missing = start_form("missing", &[], false);
        assert!(missing.contains("Set an API token in"));
        assert!(missing.contains("data-open-settings"));
        let valid = start_form("valid", &[], false);
        assert!(!valid.contains("Set an API token in"));
    }

    #[test]
    fn the_agent_combobox_is_labelled_and_the_face_hides_input_text() {
        let page = render_summary_page(
            &[],
            "valid",
            &[start_agent_fixture("echo", "latest", true)],
            "",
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
        view.error = Some("could not pull operator:latest: GET 404".to_string());
        let page = render_summary_page(&[view], "valid", &[], "");
        assert!(page.contains("echo-broken"));
        assert!(page.contains("could not pull operator:latest"));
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
        let page = render_summary_page(&[view], "valid", &[], "");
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
        assert!(page.contains("deepwriter:latest") || page.contains(&agent.image));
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
        assert!(summary_view(&session, None).can_stop);
    }

    #[test]
    fn the_summary_shows_each_sessions_memory_and_a_dash_without_processes() {
        let dir = tempfile::tempdir().unwrap();
        let session = |id: &str| {
            let home = dir.path().join("data/sessions").join(id).join("home");
            let mut session = SessionRecord::new(
                id.into(),
                None,
                "echo".into(),
                "nix".into(),
                "2026-12-28T00:00:00Z".into(),
            );
            session.fs = Some(rig_runtime_core::session_fs::SessionFs {
                workdir_host_path: String::new(),
                home_dir: home.to_string_lossy().into_owned(),
                guest_workdir: String::new(),
                root_store_path: String::new(),
                nix_upper: None,
                nix_work: None,
                nix_state: None,
                nix_bin: None,
                materialize_path: None,
            });
            session
        };
        let sessions = [session("aaaa"), session("bbbb")];
        let proc = dir.path().join("proc");
        std::fs::create_dir_all(proc.join("10")).unwrap();
        std::fs::write(
            proc.join("10/mountinfo"),
            format!(
                "1959 1958 0:38 /@{} /home/agent rw - btrfs /dev/dm-0 rw\n",
                sessions[0].fs.as_ref().unwrap().home_dir
            ),
        )
        .unwrap();
        std::fs::write(proc.join("10/status"), "VmRSS:\t  2048 kB\n").unwrap();
        let views = summary_views(&sessions, &session_use::measure(&sessions, &proc));
        assert_eq!(views[0].memory, "2.0 MiB");
        assert_eq!(views[1].memory, "—");
    }

    #[test]
    fn the_summary_stats_sit_beside_the_title_on_a_wide_page() {
        let page = render_summary_page(&[], "valid", &[], "");
        assert!(
            page.contains("<div class=\"hero-row\">"),
            "the hero and the stats share one row container"
        );
        let hero = page.find("<div class=\"hero\">").expect("hero");
        let stats = page.find("id=\"stats-row\"").expect("stats");
        assert!(hero < stats, "the stats follow the title in source order");
        assert!(
            page.contains(".hero-row { display: flex; align-items: flex-end; justify-content: space-between; gap: 3rem; }"),
            "a wide page puts the stats on the right"
        );
    }

    #[test]
    fn the_stats_filter_the_list_and_count_archived_sessions() {
        let views = vec![
            summary_fixture("echo-idle", "idle"),
            summary_fixture("echo-old", "archived"),
        ];
        let page = render_summary_page(&views, "valid", &[], "");
        assert!(
            page.contains(r#"data-filter="" data-count="2" aria-pressed="true""#),
            "All is the default"
        );
        assert!(page.contains(r#"data-filter="archived" data-count="1" aria-pressed="false""#));
        assert!(
            page.contains(r#"data-filter="failed" data-count="0" aria-pressed="false" disabled"#)
        );
        assert!(page.contains(r#"<div id="session-list" data-filter="">"#));
        assert!(page.contains(r#"data-status="archived""#));
        assert!(!page.contains("Show archived"));
        assert!(!page.contains("Show all</button>"));
        assert!(page.contains("applySessionFilter"));

        let archived = render_summary_page(&views, "valid", &[], "archived");
        assert!(archived.contains(r#"data-filter="archived" data-count="1" aria-pressed="true""#));
        assert!(archived.contains(r#"data-filter="" data-count="2" aria-pressed="false""#));
        assert_eq!(page_summary::summary_filter(Some("bogus")), "");
    }

    #[test]
    fn new_session_opens_the_start_form_beside_the_list_heading() {
        let empty = render_summary_page(&[], "valid", &[], "");
        assert!(empty.contains(
            r#"<section class="start-panel" id="start-panel" aria-label="Start a session">"#
        ));
        assert!(empty.contains(r#"aria-controls="start-panel" aria-expanded="true""#));
        let busy = render_summary_page(&[summary_fixture("echo-idle", "idle")], "valid", &[], "");
        assert!(busy.contains(r#"aria-label="Start a session" hidden>"#));
        assert!(busy.contains(r#"aria-controls="start-panel" aria-expanded="false""#));
        let heading = busy
            .find(r#"<h2 class="list-title">Sessions</h2>"#)
            .expect("heading");
        let button = busy.find(r#"id="new-session""#).expect("button");
        let panel = busy.find(r#"id="start-panel""#).expect("panel");
        let list = busy.find(r#"id="session-list""#).expect("list");
        assert!(heading < button && button < panel && panel < list);
        let archived_only =
            render_summary_page(&[summary_fixture("echo-old", "archived")], "valid", &[], "");
        assert!(archived_only.contains(r#"aria-label="Start a session">"#));
    }

    #[test]
    fn the_session_name_links_to_the_session_page() {
        let view = summary_fixture("echo-one", "idle");
        let page = render_summary_page(&[view], "valid", &[], "");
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
            "https://repo.slopkit.dev/agents/agency-developer/tags/b0355d96",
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
    fn the_chat_follows_the_pages_colour_scheme() {
        let page = render_detail_page(&session_detail_fixture(), "valid");
        assert!(page.contains("<slopkit-chat"));
        // No fixed theme on the tag: a script sets it from the scheme before the
        // element upgrades, and the chat script follows later changes.
        assert!(!chat_tag(&page).contains("theme="));
        let tag = page.find("id=\"pane-session\"").expect("chat");
        let set = page
            .find("getElementById(\"pane-session\")?.setAttribute(\"theme\"")
            .expect("scheme script");
        assert!(set > tag, "the scheme script follows the chat tag");
        assert!(page.contains("scheme.addEventListener(\"change\""));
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
        let page = render_summary_page(&views, "valid", &[], "");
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
        let page = render_summary_page(&[view], "missing", &[], "");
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
        let valid = render_detail_page(&session_detail_fixture(), "valid");
        assert!(!valid.contains("<p class=\"session-auth-hint\">"));
        assert!(valid.contains("if (true) connect();"));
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

    /// An unknown agent gets the runtime's own error page, not a bare body.
    #[tokio::test]
    async fn an_unknown_agent_renders_an_error_page() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, body) = call_raw(state, get("/agents/ghost", None)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(
            body.contains("Agent not found"),
            "{}",
            &body[..body.len().min(200)]
        );
    }

    /// What a visitor saw when the page asked about each session of `all`,
    /// read whole: the sessions listed, by address.
    fn listed_before(state: &AppState, all: &[SessionRecord], cookie: &str) -> Vec<String> {
        let token = state.tokens.validate(cookie);
        let reaches = |s: &SessionRecord| token.as_ref().is_some_and(|t| t.reaches_session(s));
        let sees = (all.iter()).filter(|s| listed(s.status, true) && reaches(s));
        let mut seen: Vec<_> = sees.map(|s| s.address().to_string()).collect();
        seen.sort_unstable();
        seen
    }

    /// The measurement is shared, what a visitor sees is not.
    #[tokio::test]
    async fn every_visitor_sees_the_sessions_it_did_and_their_own_sizes() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let mut crowd = crowd(&state).await;
        let store = rig_runtime_core::store::SessionStore::open(dir.path()).unwrap();
        // A home of its own size for each.
        for (n, id) in crowd.sessions.iter().enumerate() {
            let home = dir.path().join(format!("home-{n}"));
            std::fs::create_dir(&home).unwrap();
            let file = std::fs::File::create(home.join("file")).unwrap();
            file.set_len((n as u64 + 1) * 1024).unwrap();
            let mut record = store.get(id).unwrap().unwrap();
            let fs = json!({"homeDir": home, "workdirHostPath": home, "rootStorePath": "/none"});
            record.fs = serde_json::from_value(fs).unwrap();
            store.upsert(&record).unwrap();
        }

        let (_, page) = call_raw(state.clone(), get_with_cookie("/", "nobody")).await;
        assert!(!page.contains("class=\"row-link\""));
        assert!(
            state.session_uses.unused(),
            "nothing to show: no measurement"
        );
        // The first page may come before the first measurement ends.
        let measured = async {
            let ask = || call_raw(state.clone(), get_with_cookie("/", "global-token"));
            while !ask().await.1.contains(" KiB") {}
        };
        let measured = tokio::time::timeout(std::time::Duration::from_secs(20), measured).await;
        measured.expect("sizes on the page");

        let mut after = "nothing";
        for step in 0.. {
            let all = state.registry.list().unwrap();
            let mut sizes = 0;
            for (who, cookie) in &crowd.callers {
                let (_, page) = call_raw(state.clone(), get_with_cookie("/", cookie)).await;
                let mut seen = Vec::new();
                for row in page.split("class=\"row-link\" href=\"/sessions/").skip(1) {
                    let name = row.split('"').next().unwrap();
                    let home = row.split("home</span>").nth(1).unwrap();
                    let home = home.split('<').next().unwrap();
                    let session = all.iter().find(|s| s.address() == name).unwrap();
                    let n = crowd.sessions.iter().position(|id| *id == session.id);
                    let own = format_size((n.unwrap() as u64 + 1) * 1024);
                    // A dash until the next measurement knows the session.
                    assert!(home == own || home == "—", "{name}: {home}, not {own}");
                    sizes += usize::from(home == own);
                    seen.push(name.to_string());
                }
                seen.sort_unstable();
                let before = listed_before(&state, &all, cookie);
                assert_eq!(seen, before, "{who} after: {after}");
            }
            assert!(sizes > 0, "no sizes after: {after}");
            match crowd.change(&state, step).await {
                Some(change) => after = change,
                None => break,
            }
        }
    }

    /// The page lists what the configured repositories publish alongside the
    /// local images, and the marker is on the catalog-only row.
    #[tokio::test]
    async fn the_homepage_lists_catalog_only_agents() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let body = r#"{"repo":"https://repo.test","agents":[{"kind":"agent","name":"operator","latest":"latest","description":"d","image":"https://repo.test/agents/operator/tags/latest","avatarUrl":""}],"layers":[]}"#;
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub repo");
        let port = listener.local_addr().expect("stub address").port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut socket) = stream else { return };
                let mut request = [0u8; 4096];
                let _ = socket.read(&mut request);
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes());
                let _ = socket.flush();
            }
        });
        let dir = crate::test_support::tempdir().unwrap();
        let mut state = test_state(dir.path());
        state.repositories = Arc::new(vec![format!("http://127.0.0.1:{port}")]);
        let (status, html) = call_raw(state, get("/", None)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("operator"), "the catalog row is on the page");
        assert!(html.contains("pulls on first start"));
        // The catalog row's hint is what the combobox renders as list text.
        assert!(html.contains("@latest · pulls on first start"));
    }

    /// A repository the runtime cannot reach must not take the page down.
    #[tokio::test]
    async fn an_unreachable_repository_still_serves_the_homepage() {
        let dir = crate::test_support::tempdir().unwrap();
        let mut state = test_state(dir.path());
        // Port 1 has nothing listening on it in the test container.
        state.repositories = Arc::new(vec!["http://127.0.0.1:1".to_string()]);
        let (status, html) = call_raw(state, get("/", None)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("Start a session"));
    }

    /// The picker stays free-text: a ref in no catalog is still accepted and
    /// creates a session, which then settles as `failed` because nothing serves
    /// it — the point is that it is submitted, not rejected.
    #[tokio::test]
    async fn a_pasted_ref_outside_every_catalog_still_creates() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, _) = call_raw(
            state.clone(),
            form_request(
                "/sessions",
                "agent=https%3A%2F%2Fnowhere.invalid%2Fagents%2Fghost%2Ftags%2Flatest&prompt=",
                Some("global-token"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        let created = state
            .registry
            .list()
            .expect("list")
            .into_iter()
            .find(|record| record.agent.contains("ghost/tags/latest"))
            .expect("the pasted ref was accepted");
        assert_eq!(
            created.agent,
            "https://nowhere.invalid/agents/ghost/tags/latest"
        );
    }

    /// An unauthenticated form post is still refused.
    #[tokio::test]
    async fn the_start_form_requires_the_token_cookie() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, _) = call_raw(
            state,
            form_request("/sessions", "agent=ghost%40latest&prompt=", None),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    /// A bad environment line keeps the chrome and a way back.
    #[tokio::test]
    async fn a_bad_environment_line_renders_an_html_page() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, body) = call_raw(
            state,
            form_request(
                "/sessions",
                "agent=echo&env=BROKEN+line",
                Some("global-token"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.contains("environment line 1"), "{body}");
        assert!(body.contains("Back to sessions"), "{body}");
        assert!(body.contains("Cannot start the session"), "{body}");
    }

    /// An unknown session renders a page instead of a bare string.
    #[tokio::test]
    async fn an_unknown_session_renders_an_html_page() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, body) = call_raw(state, get("/sessions/does-not-exist", None)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body.contains("Session not found"), "{body}");
        assert!(body.contains("Back to sessions"), "{body}");
    }

    /// A deployed page must not be reused from the browser cache.
    #[tokio::test]
    async fn html_pages_are_not_cached() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let response = router(state).oneshot(get("/", None)).await.expect("router");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|value| value.to_str().ok()),
            Some("no-store")
        );
    }

    /// A browser gets pages compressed; a client that does not ask, and every
    /// route outside this module, plain.
    #[tokio::test]
    async fn pages_are_compressed_for_a_client_that_asks() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let fetch = |path: &str, encodings: Option<&str>| {
            let mut request = get(path, None);
            if let Some(encodings) = encodings {
                request
                    .headers_mut()
                    .insert(header::ACCEPT_ENCODING, encodings.parse().unwrap());
            }
            let app = router(state.clone());
            async move {
                let response = app.oneshot(request).await.expect("router");
                assert_eq!(response.status(), StatusCode::OK);
                let gzip = response
                    .headers()
                    .get(header::CONTENT_ENCODING)
                    .is_some_and(|value| value == "gzip");
                let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap();
                (gzip, body)
            }
        };
        let (gzip, plain) = fetch("/", None).await;
        assert!(!gzip && plain.starts_with(b"<!"));
        let (gzip, small) = fetch("/", Some("gzip, deflate, br")).await;
        assert!(gzip && small.starts_with(&[0x1f, 0x8b]));
        assert!(small.len() * 3 < plain.len(), "{}", small.len());
        let (gzip, _) = fetch("/healthz", Some("gzip")).await;
        assert!(!gzip);
    }

    /// Saving the token on a session page returns to that page.
    #[tokio::test]
    async fn saving_the_token_returns_to_the_session_referer() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let request = Request::builder()
            .method("POST")
            .uri("/settings/token")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::REFERER, "http://localhost:7443/sessions/ui-live")
            .body(Body::from("token=dev"))
            .expect("form request");
        let response = router(state).oneshot(request).await.expect("router");
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            response
                .headers()
                .get(header::LOCATION)
                .and_then(|value| value.to_str().ok()),
            Some("/sessions/ui-live")
        );
    }

    /// A stale one-time login link is a page, not bare text.
    #[tokio::test]
    async fn an_expired_login_ticket_renders_a_page() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, body) = call_raw(state, get("/?login=bogus", None)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(body.contains("Login link expired"), "{body}");
        assert!(body.contains("Back to sessions"), "{body}");
    }

    /// The web UI's start form takes a JWT cookie with `web` and
    /// `session:create`: its `agents` list holds and its bag goes in.
    #[tokio::test]
    async fn a_jwt_cookie_starts_sessions_from_the_form() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let (token, jti) = mint_jwt(
            &state,
            json!({"scopes": ["web", "session:create"], "agents": ["deepwriter"]}),
        )
        .await;
        let (status, _) = call(
            state.clone(),
            put(
                &format!("/v1/tokens/{jti}/secrets/GITLAB_TOKEN"),
                "global-token",
                r#"{"value":"glpat-form"}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        let (status, page) = call_raw(
            state.clone(),
            form_request("/sessions", "agent=coder&prompt=", Some(&token)),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(page.contains("cannot create coder sessions"), "{page}");

        let (status, _) = call_raw(
            state.clone(),
            form_request("/sessions", "agent=deepwriter&prompt=", Some(&token)),
        )
        .await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        let record = state
            .registry
            .list()
            .unwrap()
            .into_iter()
            .find(|record| record.agent == "deepwriter")
            .expect("created");
        assert_eq!(record.token_jti.as_deref(), Some(jti.as_str()));
        assert_eq!(record.secret_env()["GITLAB_TOKEN"], "glpat-form");

        // The page offers the form to it; stopping stays administrative.
        let (_, html) = call_raw(state.clone(), get_with_cookie("/", &token)).await;
        assert!(html.contains("It starts sessions"), "settings panel");
        assert!(!html.contains("Set an API token in"), "the form is enabled");
        let (status, _) = call_raw(
            state.clone(),
            form_request(&format!("/sessions/{}/stop", record.id), "", Some(&token)),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Without `web` the cookie starts nothing.
        let (no_web, _) = mint_jwt(&state, json!({"scopes": ["session:create"]})).await;
        let (status, _) = call_raw(
            state.clone(),
            form_request("/sessions", "agent=deepwriter&prompt=", Some(&no_web)),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
}
