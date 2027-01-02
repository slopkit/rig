//! Attach / shell over the runtime WebSocket PTY.
//!
//! Wire contract (`runtime/src/attach*.ts`): raw bytes in both directions;
//! terminal resize is a 5-byte frame `0x1E, cols>>8, cols, rows>>8, rows`.
//! Shell sends `[rig-runtime] pty ready` after spawn and
//! `[rig-runtime] shell exited` on teardown; attach sends
//! `[rig-runtime] attach ready`.

use std::io::{Read, Write};
use std::sync::Arc;

use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;

use crate::core::error::RigError;
use crate::runtime::endpoint::RuntimeEndpoint;
use rig_core::session_wire::AttachInfo;

/// ASCII RS, the resize control marker.
pub const RESIZE_KIND: u8 = 0x1E;

pub const PTY_READY: &str = "[rig-runtime] pty ready";
pub const SHELL_EXITED: &str = "[rig-runtime] shell exited";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    Attach,
    Shell,
}

#[derive(Debug, Clone)]
pub struct AttachOptions {
    pub surface: Surface,
    pub script_lines: Option<Vec<String>>,
    pub timeout_ms: u64,
    pub raw_secrets: bool,
}

pub fn encode_attach_resize(cols: u16, rows: u16) -> [u8; 5] {
    [
        RESIZE_KIND,
        (cols >> 8) as u8,
        cols as u8,
        (rows >> 8) as u8,
        rows as u8,
    ]
}

pub fn read_local_terminal_size() -> (u16, u16) {
    crossterm::terminal::size().unwrap_or((80, 24))
}

/// [`authenticated_ws_url`] for a session's `websocketPath`, plus the shell's
/// `raw_secrets` flag. The scheme upgrade and the token live in that one
/// function, so attach, shell, and exec cannot spell the URL differently.
pub fn ws_url(
    endpoint: &RuntimeEndpoint,
    websocket_path: &str,
    surface: Surface,
    raw_secrets: bool,
) -> String {
    let mut url = authenticated_ws_url(endpoint, websocket_path);
    if surface == Surface::Shell && raw_secrets {
        url.push_str("&raw_secrets=1");
    }
    url
}

/// A rustls config that accepts any certificate. Used only for localhost, whose
/// runtime dev cert is self-signed.
#[derive(Debug)]
struct NoVerify(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for NoVerify {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

fn insecure_connector() -> tokio_tungstenite::Connector {
    // rustls 0.23.48 deprecates ring's provider (no post-quantum key exchange); SlopKit stays on ring by choice.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .expect("safe protocol versions")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(NoVerify(provider)))
        .with_no_client_auth();
    tokio_tungstenite::Connector::Rustls(Arc::new(config))
}

/// Public roots plus any corporate/OS anchor, so attach works behind a
/// TLS-inspecting proxy.
fn secure_connector() -> Result<tokio_tungstenite::Connector, RigError> {
    let config = crate::core::tls::client_config()?;
    Ok(tokio_tungstenite::Connector::Rustls(Arc::new(config)))
}

pub(crate) type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Open an authenticated WebSocket to a runtime path, with the endpoint's TLS
/// trust. Shared by attach, shell, and exec.
pub(crate) async fn connect_ws_path(
    endpoint: &RuntimeEndpoint,
    path: &str,
) -> Result<Ws, RigError> {
    let url = authenticated_ws_url(endpoint, path);
    let mut request = url
        .into_client_request()
        .map_err(|e| RigError::new(format!("invalid websocket URL: {e}")))?;
    // The query token is a fallback the runtime accepts for *session* tokens on
    // some paths. `/v1/acp` only takes the administrative token as a header, so
    // send it as one; attach and shell accept the header too.
    if !endpoint.token.is_empty() {
        use tokio_tungstenite::tungstenite::http::{header::AUTHORIZATION, HeaderValue};
        match HeaderValue::from_str(&format!("Bearer {}", endpoint.token)) {
            Ok(value) => {
                request.headers_mut().insert(AUTHORIZATION, value);
            }
            Err(_) => {
                return Err(RigError::new(
                    "the runtime token cannot be sent as an Authorization header",
                ));
            }
        }
    }
    open_ws(endpoint, request, |e| connect_error_message(&e, endpoint)).await
}

/// How long a runtime may take to answer a WebSocket request, as for every other
/// request of [`super::client::RuntimeClient`]. The answer waits for nothing
/// there, and without a limit a network that drops packets holds an editor's
/// `rig acp` for minutes, and a runtime that hangs holds it for good.
const OPEN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

async fn open_ws(
    endpoint: &RuntimeEndpoint,
    request: tokio_tungstenite::tungstenite::handshake::client::Request,
    message: impl Fn(String) -> String,
) -> Result<Ws, RigError> {
    let connector = Some(if endpoint.insecure_tls {
        insecure_connector()
    } else {
        secure_connector()?
    });
    let open = tokio_tungstenite::connect_async_tls_with_config(request, None, true, connector);
    match tokio::time::timeout(OPEN_TIMEOUT, open).await {
        Ok(Ok((ws, _response))) => Ok(ws),
        Ok(Err(e)) => Err(RigError::new(message(e.to_string()))),
        Err(_) => Err(RigError::with_hint(
            format!(
                "{} did not answer within {} seconds",
                endpoint.base_url,
                OPEN_TIMEOUT.as_secs()
            ),
            "is the runtime up? run `rig runtime start`",
        )),
    }
}

/// A TLS failure on a remote runtime is almost always a certificate the CLI does
/// not trust, so name the knob instead of leaving the user with the rustls text.
pub(crate) fn connect_error_message(detail: &str, endpoint: &RuntimeEndpoint) -> String {
    let lowered = detail.to_ascii_lowercase();
    let untrusted = lowered.contains("certificate")
        || lowered.contains("unknownissuer")
        || lowered.contains("invalid peer certificate");
    if untrusted {
        return format!(
            "websocket error: {detail} (a self-signed runtime certificate needs \
             RIG_RUNTIME_INSECURE_TLS=1)"
        );
    }
    // A 401 says nothing about which token was sent, so say it here: the length
    // alone separates "no token" from "a token the runtime does not accept", and
    // an old build that sent the token only in the query string looks identical.
    if lowered.contains("401") || lowered.contains("unauthorized") {
        let source = match std::env::var("RIG_RUNTIME_URL").ok() {
            Some(url) if url == endpoint.base_url => "RIG_RUNTIME_URL",
            _ => "the saved runtime",
        };
        return format!(
            "websocket error: {detail} ({} rejected the token: {} characters from {source}; \
             the token must be accepted by that runtime and sent as a header, which needs a \
             build from 0.4.171 or later — check `rig version`)",
            endpoint.base_url,
            endpoint.token.chars().count(),
        );
    }
    format!("websocket error: {detail}")
}

/// WebSocket URL for a runtime path, with the endpoint token in the query
/// (browsers and tungstenite cannot always set headers on an upgrade).
pub(crate) fn authenticated_ws_url(endpoint: &RuntimeEndpoint, path: &str) -> String {
    let base = if let Some(rest) = endpoint.base_url.strip_prefix("https") {
        format!("wss{rest}")
    } else if let Some(rest) = endpoint.base_url.strip_prefix("http") {
        format!("ws{rest}")
    } else {
        endpoint.base_url.clone()
    };
    let path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    serializer.append_pair("access_token", &endpoint.token);
    format!(
        "{}{}?{}",
        base.trim_end_matches('/'),
        path,
        serializer.finish()
    )
}

async fn connect(
    endpoint: &RuntimeEndpoint,
    info: &AttachInfo,
    surface: Surface,
    raw_secrets: bool,
) -> Result<Ws, RigError> {
    let url = ws_url(endpoint, &info.websocket_path, surface, raw_secrets);
    let request = url
        .into_client_request()
        .map_err(|e| RigError::new(format!("invalid attach URL: {e}")))?;
    open_ws(endpoint, request, |e| {
        format!("attach websocket error: {e}")
    })
    .await
}

/// Attach, returning the accumulated output (used by `--script`).
pub async fn run(
    endpoint: &RuntimeEndpoint,
    info: &AttachInfo,
    opts: AttachOptions,
) -> Result<String, RigError> {
    if !info.live {
        let surface = match opts.surface {
            Surface::Attach => "attach",
            Surface::Shell => "shell",
        };
        return Err(RigError::new(format!(
            "cannot {surface}: session status is '{}' ({surface} requires running or idle)",
            info.status
        )));
    }

    let mut ws = connect(endpoint, info, opts.surface, opts.raw_secrets).await?;
    let (cols, rows) = read_local_terminal_size();
    let _ = ws
        .send(Message::Binary(encode_attach_resize(cols, rows).to_vec()))
        .await;

    if let Some(lines) = opts.script_lines.clone() {
        return script_mode(ws, lines, opts.timeout_ms).await;
    }
    interactive_mode(ws).await
}

async fn script_mode(mut ws: Ws, lines: Vec<String>, timeout_ms: u64) -> Result<String, RigError> {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    let mut output = String::new();
    let mut started = false;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(remaining, ws.next()).await {
            Err(_) => return Err(RigError::new("attach timed out")),
            Ok(None) => return Ok(output),
            Ok(Some(Err(e))) => return Err(RigError::new(format!("attach websocket error: {e}"))),
            Ok(Some(Ok(message))) => {
                let chunk = message_text(message);
                output.push_str(&chunk);
                if !started && output.contains(PTY_READY) {
                    started = true;
                    for line in &lines {
                        let text = if line.ends_with('\n') {
                            line.clone()
                        } else {
                            format!("{line}\n")
                        };
                        let _ = ws.send(Message::Binary(text.into_bytes())).await;
                    }
                }
                if output.contains(SHELL_EXITED) {
                    let _ = ws.close(None).await;
                    return Ok(output);
                }
            }
        }
    }
}

fn message_text(message: Message) -> String {
    match message {
        Message::Binary(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Message::Text(text) => text.to_string(),
        _ => String::new(),
    }
}

/// RAII guard: restore the terminal even if the loop errors.
struct RawModeGuard;

impl RawModeGuard {
    fn enable() -> std::io::Result<Self> {
        crossterm::terminal::enable_raw_mode()?;
        Ok(RawModeGuard)
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        let _ = crossterm::terminal::disable_raw_mode();
    }
}

async fn interactive_mode(mut ws: Ws) -> Result<String, RigError> {
    use tokio::sync::mpsc::unbounded_channel;

    let _guard = RawModeGuard::enable()
        .map_err(|e| RigError::new(format!("cannot enable raw mode: {e}")))?;
    let (input_tx, mut input_rx) = unbounded_channel::<Vec<u8>>();

    // stdin bytes
    let stdin_tx = input_tx.clone();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin();
        let mut buf = [0u8; 4096];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if stdin_tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    // SIGWINCH → resize frames. `input_tx` is reused for control bytes.
    let signals = signal_hook::iterator::Signals::new([signal_hook::consts::SIGWINCH]);
    let resize_tx = input_tx.clone();
    if let Ok(mut signals) = signals {
        std::thread::spawn(move || {
            for _ in signals.forever() {
                let (cols, rows) = read_local_terminal_size();
                if resize_tx
                    .send(encode_attach_resize(cols, rows).to_vec())
                    .is_err()
                {
                    break;
                }
            }
        });
    }

    let mut output = String::new();
    let stdout = std::io::stdout();
    loop {
        tokio::select! {
            outgoing = input_rx.recv() => {
                match outgoing {
                    Some(bytes) => { let _ = ws.send(Message::Binary(bytes)).await; }
                    None => break,
                }
            }
            incoming = ws.next() => {
                match incoming {
                    None => break,
                    Some(Err(e)) => return Err(RigError::new(format!("attach websocket error: {e}"))),
                    Some(Ok(message)) => {
                        let chunk = message_text(message);
                        if !chunk.is_empty() {
                            output.push_str(&chunk);
                            let mut lock = stdout.lock();
                            let _ = lock.write_all(chunk.as_bytes());
                            let _ = lock.flush();
                        }
                    }
                }
            }
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_runtime_that_never_answers_ends_the_wait() {
        // Accepts the connection, and that is all.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = RuntimeEndpoint {
            base_url: format!("http://{}", silent.local_addr().unwrap()),
            token: "t".to_string(),
            insecure_tls: false,
        };
        let limit = OPEN_TIMEOUT * 2;
        let open = tokio::time::timeout(limit, connect_ws_path(&endpoint, "/v1/acp"));
        let error = open.await.expect("no limit").unwrap_err();
        assert!(
            error.message.contains("did not answer within 15 seconds"),
            "{}",
            error.message
        );
    }

    #[test]
    fn resize_frame_is_five_bytes_big_endian() {
        assert_eq!(encode_attach_resize(80, 24), [0x1E, 0, 80, 0, 24]);
        assert_eq!(
            encode_attach_resize(0x1234, 0x5678),
            [0x1E, 0x12, 0x34, 0x56, 0x78]
        );
    }

    #[test]
    fn ws_url_upgrades_scheme_and_adds_token() {
        let endpoint = RuntimeEndpoint {
            base_url: "https://127.0.0.1:7443".to_string(),
            token: "dev".to_string(),
            insecure_tls: true,
        };
        assert_eq!(
            ws_url(
                &endpoint,
                "/v1/sessions/x/attach/ws",
                Surface::Attach,
                false
            ),
            "wss://127.0.0.1:7443/v1/sessions/x/attach/ws?access_token=dev"
        );
        assert_eq!(
            ws_url(&endpoint, "/v1/sessions/x/shell/ws", Surface::Shell, true),
            "wss://127.0.0.1:7443/v1/sessions/x/shell/ws?access_token=dev&raw_secrets=1"
        );
    }

    fn endpoint(base_url: &str) -> RuntimeEndpoint {
        RuntimeEndpoint {
            base_url: base_url.to_string(),
            token: "abc123".to_string(),
            insecure_tls: false,
        }
    }

    #[test]
    fn a_401_names_the_endpoint_and_the_token_length() {
        let message = connect_error_message(
            "HTTP error: 401 Unauthorized",
            &endpoint("https://rig-runtime.slopkit.dev"),
        );
        assert!(
            message.contains("https://rig-runtime.slopkit.dev"),
            "{message}"
        );
        assert!(message.contains("6 characters"), "{message}");
        assert!(message.contains("rig version"), "{message}");
        assert!(
            !message.contains("abc123"),
            "the token itself must not leak"
        );
    }

    #[test]
    fn a_certificate_failure_names_the_knob() {
        let message = connect_error_message(
            "Tls(\"invalid peer certificate: UnknownIssuer\")",
            &endpoint("https://r.example"),
        );
        assert!(message.contains("RIG_RUNTIME_INSECURE_TLS"), "{message}");
        let plain = connect_error_message(
            "Connection refused (os error 111)",
            &endpoint("https://r.example"),
        );
        assert!(!plain.contains("RIG_RUNTIME_INSECURE_TLS"), "{plain}");
    }
}
