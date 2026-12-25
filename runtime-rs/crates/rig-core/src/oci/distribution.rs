//! A small OCI Distribution client: what `rig agent push` and an OCI pull
//! need, and no more.
//!
//! Blobs are checked with `HEAD` before upload, so two agents that share
//! glibc upload it once. Small blobs go up in one `PUT`; large ones in
//! chunks, so a 200 MB layer never sits in memory. Auth follows the
//! registry's `WWW-Authenticate` challenge: a bearer token from its realm
//! (anonymous, or with credentials), or basic auth.
//!
//! Credentials come from `RIG_REGISTRY_USERNAME` / `RIG_REGISTRY_PASSWORD`,
//! else the `auths` of Docker's `config.json` or Podman's `auth.json`.
//! Plain HTTP is used only for `localhost` and loopback hosts, or hosts
//! listed in `RIG_INSECURE_REGISTRIES`.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use sha2::{Digest, Sha256};

use crate::core::error::RigError;
use crate::oci::manifest::{INDEX_MEDIA_TYPE, MANIFEST_MEDIA_TYPE};

/// Blobs at or below this size go up in one request.
const MONOLITHIC: u64 = 32 * 1024 * 1024;
const CHUNK: usize = 16 * 1024 * 1024;
const DOCKER_MANIFEST: &str = "application/vnd.docker.distribution.manifest.v2+json";
const DOCKER_LIST: &str = "application/vnd.docker.distribution.manifest.list.v2+json";

/// `registry/repository[:tag][#sha256:…]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OciRef {
    /// `ghcr.io`, `localhost:5000`.
    pub registry: String,
    /// `acme/deepwriter`.
    pub repository: String,
    pub tag: Option<String>,
    pub digest: Option<String>,
}

impl OciRef {
    pub fn parse(raw: &str) -> Result<Self, RigError> {
        let bad = |why: &str| RigError::new(format!("'{raw}' is not an OCI image ref: {why}"));
        let trimmed = raw.trim().trim_start_matches("oci://");
        let (body, digest) = match trimmed.split_once('#') {
            Some((body, digest)) => (body, Some(digest.to_string())),
            None => (trimmed, None),
        };
        if let Some(digest) = &digest {
            let hex = digest.strip_prefix("sha256:").unwrap_or("");
            if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(bad("the digest must be sha256:<64 hex>"));
            }
        }
        let (registry, rest) = body
            .split_once('/')
            .ok_or_else(|| bad("no registry host"))?;
        if !is_registry_host(registry) {
            return Err(bad("the first segment is not a registry host"));
        }
        let last_slash = rest.rfind('/').map(|i| i + 1).unwrap_or(0);
        let (repository, tag) = match rest[last_slash..].rfind(':') {
            Some(colon) => (
                &rest[..last_slash + colon],
                Some(rest[last_slash + colon + 1..].to_string()),
            ),
            None => (rest, None),
        };
        let valid = |s: &str| {
            !s.is_empty()
                && s.split('/').all(|part| {
                    // `.`/`..` would name another repository once the URL is
                    // normalized than the one recorded and matched.
                    !part.is_empty()
                        && part != "."
                        && part != ".."
                        && part.bytes().all(|b| {
                            b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b)
                        })
                })
        };
        if !valid(repository) {
            return Err(bad("the repository must be lowercase path segments"));
        }
        if let Some(tag) = &tag {
            if tag.is_empty()
                || tag.len() > 128
                || !tag
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            {
                return Err(bad("invalid tag"));
            }
        }
        Ok(Self {
            registry: registry.to_ascii_lowercase(),
            repository: repository.to_string(),
            tag,
            digest,
        })
    }

    /// The manifest reference to fetch: the digest when pinned, else the tag.
    pub fn reference(&self) -> String {
        self.digest
            .clone()
            .or_else(|| self.tag.clone())
            .unwrap_or_else(|| "latest".into())
    }

    /// The tag a pulled image is listed under: its own, else the pin's
    /// short form (`sha256-0123456789ab`), else `latest`.
    pub fn inventory_tag(&self) -> String {
        match (&self.tag, &self.digest) {
            (Some(tag), _) => tag.clone(),
            (None, Some(digest)) => {
                let hex = digest.trim_start_matches("sha256:");
                format!("sha256-{}", &hex[..hex.len().min(12)])
            }
            (None, None) => "latest".into(),
        }
    }

    pub fn tag_or_latest(&self) -> &str {
        self.tag.as_deref().unwrap_or("latest")
    }

    /// The image's last path segment: `deepwriter` of `ghcr.io/acme/deepwriter`.
    pub fn name(&self) -> &str {
        self.repository
            .rsplit('/')
            .next()
            .unwrap_or(&self.repository)
    }

    /// `oci://registry/repository:tag`, the inventory key of a pulled OCI
    /// image: the string a user types to run it again. A digest-only ref
    /// keeps its digest, so a pin never poses as `:latest`.
    pub fn display(&self) -> String {
        if let (None, Some(digest)) = (&self.tag, &self.digest) {
            return format!("oci://{}/{}#{digest}", self.registry, self.repository);
        }
        format!(
            "oci://{}/{}:{}",
            self.registry,
            self.repository,
            self.tag_or_latest()
        )
    }
}

impl std::fmt::Display for OciRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.registry, self.repository)?;
        if let Some(tag) = &self.tag {
            write!(f, ":{tag}")?;
        }
        if let Some(digest) = &self.digest {
            write!(f, "#{digest}")?;
        }
        Ok(())
    }
}

/// `ghcr.io`, `registry.example.com:5000`, `localhost`, `localhost:5000`.
pub fn is_registry_host(segment: &str) -> bool {
    let host = segment.split(':').next().unwrap_or(segment);
    !host.is_empty()
        && !host.starts_with('.')
        && !host.ends_with('.')
        && !host.contains("..")
        && (host.contains('.') || host == "localhost" || segment.contains(':'))
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b))
}

fn plain_http(registry: &str) -> bool {
    let host = registry
        .rsplit_once(':')
        .map(|(h, _)| h)
        .unwrap_or(registry);
    if host == "localhost" || host.starts_with("127.") || host == "[::1]" {
        return true;
    }
    crate::core::env::var("RIG_INSECURE_REGISTRIES")
        .unwrap_or_default()
        .split(',')
        .any(|entry| entry.trim() == registry)
}

/// A registry repository with its auth state.
pub struct Registry {
    client: reqwest::Client,
    base: String,
    reference: OciRef,
    credentials: Option<(String, String)>,
    authorization: Mutex<Option<String>>,
    /// Ask for push rights when a token is fetched.
    push: bool,
    /// Repositories of this registry blobs may be mounted from: a token asks
    /// to pull them too.
    mount_sources: Vec<String>,
}

/// How a blob reached the registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sent {
    /// The repository already had it.
    Present,
    /// Linked from another repository of the same registry, no bytes sent.
    Mounted,
    Uploaded,
}

impl Registry {
    pub fn new(reference: &OciRef, push: bool) -> Result<Self, RigError> {
        let scheme = if plain_http(&reference.registry) {
            "http"
        } else {
            "https"
        };
        Ok(Self {
            client: crate::core::http::streaming_client(
                Duration::from_secs(20),
                Duration::from_secs(120),
            )?,
            base: format!("{scheme}://{}", reference.registry),
            reference: reference.clone(),
            credentials: credentials_for(&reference.registry),
            authorization: Mutex::new(None),
            push,
            mount_sources: Vec::new(),
        })
    }

    /// Allow mounting blobs from `repositories` (they join the token scope).
    pub fn with_mount_sources(mut self, repositories: Vec<String>) -> Self {
        self.mount_sources = repositories
            .into_iter()
            .filter(|r| *r != self.reference.repository)
            .collect();
        self
    }

    pub fn repository(&self) -> &str {
        &self.reference.repository
    }

    fn url(&self, path: &str) -> String {
        format!("{}/v2/{}/{path}", self.base, self.reference.repository)
    }

    /// Send, answering one auth challenge.
    async fn send(
        &self,
        build: impl Fn(&reqwest::Client) -> reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, RigError> {
        let attach = |request: reqwest::RequestBuilder| match self
            .authorization
            .lock()
            .expect("auth")
            .clone()
        {
            Some(value) => request.header("authorization", value),
            None => request,
        };
        let response = attach(build(&self.client))
            .send()
            .await
            .map_err(|e| self.transport(e))?;
        if response.status() != reqwest::StatusCode::UNAUTHORIZED {
            return Ok(response);
        }
        let challenge = response
            .headers()
            .get("www-authenticate")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let value = self.authorize(&challenge).await?;
        *self.authorization.lock().expect("auth") = Some(value);
        attach(build(&self.client))
            .send()
            .await
            .map_err(|e| self.transport(e))
    }

    fn transport(&self, e: reqwest::Error) -> RigError {
        RigError::new(format!("{}: {e}", self.reference.registry))
    }

    async fn authorize(&self, challenge: &str) -> Result<String, RigError> {
        let (scheme, params) = challenge.split_once(' ').unwrap_or((challenge, ""));
        if scheme.eq_ignore_ascii_case("basic") {
            let Some((user, pass)) = &self.credentials else {
                return Err(self.denied("needs a login"));
            };
            return Ok(format!(
                "Basic {}",
                STANDARD.encode(format!("{user}:{pass}"))
            ));
        }
        if !scheme.eq_ignore_ascii_case("bearer") {
            return Err(self.denied("asks for an unsupported auth scheme"));
        }
        let params = parse_challenge(params);
        let realm = params
            .get("realm")
            .ok_or_else(|| self.denied("sent a bearer challenge without a realm"))?;
        let actions = if self.push { "pull,push" } else { "pull" };
        let mut query = vec![(
            "scope".to_string(),
            format!("repository:{}:{actions}", self.reference.repository),
        )];
        for source in &self.mount_sources {
            query.push(("scope".into(), format!("repository:{source}:pull")));
        }
        if let Some(service) = params.get("service") {
            query.push(("service".into(), service.clone()));
        }
        let mut request = self.client.get(realm).query(&query);
        if let Some((user, pass)) = &self.credentials {
            request = request.basic_auth(user, Some(pass));
        }
        let response = request.send().await.map_err(|e| self.transport(e))?;
        if !response.status().is_success() {
            return Err(self.denied(&format!("refused a token ({})", response.status())));
        }
        let body: serde_json::Value = response
            .json()
            .await
            .map_err(|e| RigError::new(format!("{}: invalid token response: {e}", realm)))?;
        let token = body
            .get("token")
            .or_else(|| body.get("access_token"))
            .and_then(|t| t.as_str())
            .ok_or_else(|| self.denied("returned no token"))?;
        Ok(format!("Bearer {token}"))
    }

    fn denied(&self, what: &str) -> RigError {
        let hint = if self.credentials.is_some() {
            "check the credentials"
        } else {
            "log in with `docker login` or set RIG_REGISTRY_USERNAME and RIG_REGISTRY_PASSWORD"
        };
        RigError::new(format!("{} {what}; {hint}", self.reference.registry))
    }

    async fn check(
        &self,
        response: reqwest::Response,
        what: &str,
    ) -> Result<reqwest::Response, RigError> {
        if response.status().is_success() {
            return Ok(response);
        }
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        let detail = body
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(300)
            .collect::<String>();
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Err(self.denied(&format!("denied {what} ({status})")));
        }
        Err(RigError::new(format!(
            "{} {what} failed: {status} {detail}",
            self.reference.registry
        )))
    }

    pub async fn has_blob(&self, digest: &str) -> Result<bool, RigError> {
        let url = self.url(&format!("blobs/{digest}"));
        let response = self.send(|c| c.head(&url)).await?;
        match response.status() {
            s if s.is_success() => Ok(true),
            reqwest::StatusCode::NOT_FOUND => Ok(false),
            _ => self.check(response, "a blob check").await.map(|_| false),
        }
    }

    /// Upload a blob (unless the registry has it) from a file.
    pub async fn push_blob_file(
        &self,
        digest: &str,
        size: u64,
        path: &Path,
        mount_from: Option<&str>,
    ) -> Result<Sent, RigError> {
        if self.has_blob(digest).await? {
            return Ok(Sent::Present);
        }
        let Some(mut location) = self.start_upload(digest, mount_from).await? else {
            return Ok(Sent::Mounted);
        };
        if size <= MONOLITHIC {
            let bytes = fs::read(path)
                .map_err(|e| RigError::new(format!("cannot read {}: {e}", path.display())))?;
            return self
                .finish(&location, digest, bytes)
                .await
                .map(|_| Sent::Uploaded);
        }
        let mut file = fs::File::open(path)
            .map_err(|e| RigError::new(format!("cannot read {}: {e}", path.display())))?;
        let mut offset = 0u64;
        loop {
            let mut chunk = vec![0u8; CHUNK];
            let n = read_full(&mut file, &mut chunk)
                .map_err(|e| RigError::new(format!("cannot read {}: {e}", path.display())))?;
            if n == 0 {
                break;
            }
            chunk.truncate(n);
            let end = offset + n as u64 - 1;
            let url = location.clone();
            let response = self
                .send(|c| {
                    c.patch(&url)
                        .header("content-type", "application/octet-stream")
                        .header("content-range", format!("{offset}-{end}"))
                        .body(chunk.clone())
                })
                .await?;
            let response = self.check(response, "a chunk upload").await?;
            location = self.absolute(next_location(&response).unwrap_or(location));
            offset += n as u64;
        }
        let url = with_digest(&location, digest);
        let response = self
            .send(|c| c.put(&url).header("content-length", "0"))
            .await?;
        self.check(response, "finishing an upload").await?;
        Ok(Sent::Uploaded)
    }

    /// Upload an in-memory blob (unless the registry has it).
    pub async fn push_blob_bytes(
        &self,
        digest: &str,
        bytes: &[u8],
        mount_from: Option<&str>,
    ) -> Result<Sent, RigError> {
        if self.has_blob(digest).await? {
            return Ok(Sent::Present);
        }
        let Some(location) = self.start_upload(digest, mount_from).await? else {
            return Ok(Sent::Mounted);
        };
        self.finish(&location, digest, bytes.to_vec())
            .await
            .map(|_| Sent::Uploaded)
    }

    /// Open an upload session. With `mount_from`, ask the registry to link
    /// the blob from that repository instead: `None` means it did (201); a
    /// registry that cannot mount opens an ordinary session (202), so the
    /// attempt costs no extra round trip.
    async fn start_upload(
        &self,
        digest: &str,
        mount_from: Option<&str>,
    ) -> Result<Option<String>, RigError> {
        let mut url = self.url("blobs/uploads/");
        if let Some(from) = mount_from.filter(|from| *from != self.reference.repository) {
            url.push_str(&format!("?mount={digest}&from={from}"));
        }
        let response = self
            .send(|c| c.post(&url).header("content-length", "0"))
            .await?;
        if response.status() == reqwest::StatusCode::CREATED {
            return Ok(None);
        }
        let response = self.check(response, "starting an upload").await?;
        next_location(&response)
            .map(|location| Some(self.absolute(location)))
            .ok_or_else(|| RigError::new("the registry started an upload without a Location"))
    }

    async fn finish(&self, location: &str, digest: &str, bytes: Vec<u8>) -> Result<(), RigError> {
        let url = with_digest(location, digest);
        let response = self
            .send(|c| {
                c.put(&url)
                    .header("content-type", "application/octet-stream")
                    .body(bytes.clone())
            })
            .await?;
        self.check(response, "an upload").await.map(|_| ())
    }

    fn absolute(&self, location: String) -> String {
        if location.starts_with("http://") || location.starts_with("https://") {
            location
        } else {
            format!("{}{location}", self.base)
        }
    }

    pub async fn put_manifest(
        &self,
        reference: &str,
        media_type: &str,
        bytes: &[u8],
    ) -> Result<(), RigError> {
        let url = self.url(&format!("manifests/{reference}"));
        let response = self
            .send(|c| {
                c.put(&url)
                    .header("content-type", media_type)
                    .body(bytes.to_vec())
            })
            .await?;
        self.check(response, "a manifest upload").await.map(|_| ())
    }

    /// A manifest or index by tag or digest: `(media type, bytes)`, or `None`
    /// when the registry does not have it. A digest reference is verified.
    pub async fn get_manifest(
        &self,
        reference: &str,
    ) -> Result<Option<(String, Vec<u8>)>, RigError> {
        let url = self.url(&format!("manifests/{reference}"));
        let accept = [
            INDEX_MEDIA_TYPE,
            MANIFEST_MEDIA_TYPE,
            DOCKER_LIST,
            DOCKER_MANIFEST,
        ]
        .join(", ");
        let response = self.send(|c| c.get(&url).header("accept", &accept)).await?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let response = self.check(response, "a manifest fetch").await?;
        let media_type = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_string();
        let bytes = response
            .bytes()
            .await
            .map_err(|e| self.transport(e))?
            .to_vec();
        if reference.starts_with("sha256:") {
            let got = crate::oci::layer::sha256_digest(&bytes);
            if got != reference {
                return Err(RigError::new(format!(
                    "{} served {reference} with bytes that hash to {got}",
                    self.reference.registry
                )));
            }
        }
        Ok(Some((media_type, bytes)))
    }

    pub async fn get_blob_bytes(&self, digest: &str) -> Result<Vec<u8>, RigError> {
        let url = self.url(&format!("blobs/{digest}"));
        let response = self.send(|c| c.get(&url)).await?;
        let response = self.check(response, "a blob fetch").await?;
        let bytes = response
            .bytes()
            .await
            .map_err(|e| self.transport(e))?
            .to_vec();
        let got = crate::oci::layer::sha256_digest(&bytes);
        if got != digest {
            return Err(RigError::new(format!("blob {digest} downloaded as {got}")));
        }
        Ok(bytes)
    }

    /// Stream a blob to `path`, checking its digest.
    pub async fn get_blob_to(&self, digest: &str, path: &Path) -> Result<(), RigError> {
        let url = self.url(&format!("blobs/{digest}"));
        let response = self.send(|c| c.get(&url)).await?;
        let mut response = self.check(response, "a blob fetch").await?;
        let partial = path.with_extension("partial");
        let mut file = fs::File::create(&partial)
            .map_err(|e| RigError::new(format!("cannot create {}: {e}", partial.display())))?;
        let mut hasher = Sha256::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| self.transport(e))? {
            hasher.update(&chunk);
            file.write_all(&chunk)
                .map_err(|e| RigError::new(format!("cannot write {}: {e}", partial.display())))?;
        }
        let got = format!("sha256:{}", hex::encode(hasher.finalize()));
        if got != digest {
            let _ = fs::remove_file(&partial);
            return Err(RigError::new(format!("blob {digest} downloaded as {got}")));
        }
        fs::rename(&partial, path)
            .map_err(|e| RigError::new(format!("cannot write {}: {e}", path.display())))
    }
}

fn read_full(file: &mut fs::File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..])? {
            0 => break,
            n => filled += n,
        }
    }
    Ok(filled)
}

fn next_location(response: &reqwest::Response) -> Option<String> {
    response
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

fn with_digest(location: &str, digest: &str) -> String {
    let separator = if location.contains('?') { '&' } else { '?' };
    format!("{location}{separator}digest={digest}")
}

/// `realm="…",service="…"` → map.
fn parse_challenge(params: &str) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    let mut rest = params.trim();
    while !rest.is_empty() {
        let Some((key, after)) = rest.split_once('=') else {
            break;
        };
        let key = key
            .trim()
            .trim_start_matches(',')
            .trim()
            .to_ascii_lowercase();
        let (value, tail) = if let Some(quoted) = after.strip_prefix('"') {
            match quoted.find('"') {
                Some(end) => (&quoted[..end], &quoted[end + 1..]),
                None => (quoted, ""),
            }
        } else {
            match after.find(',') {
                Some(end) => (&after[..end], &after[end..]),
                None => (after, ""),
            }
        };
        out.insert(key, value.to_string());
        rest = tail.trim_start_matches(',').trim();
    }
    out
}

/// Credentials for a registry host, from the environment or a container
/// engine's auth file.
fn credentials_for(registry: &str) -> Option<(String, String)> {
    if let (Ok(user), Ok(pass)) = (
        crate::core::env::var("RIG_REGISTRY_USERNAME"),
        crate::core::env::var("RIG_REGISTRY_PASSWORD"),
    ) {
        if !user.is_empty() {
            return Some((user, pass));
        }
    }
    auth_files()
        .into_iter()
        .find_map(|path| auth_from_file(&path, registry))
}

fn auth_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Some(dir) = crate::core::env::var_os("DOCKER_CONFIG") {
        files.push(PathBuf::from(dir).join("config.json"));
    } else if let Some(home) = crate::core::env::var_os("HOME") {
        files.push(PathBuf::from(home).join(".docker/config.json"));
    }
    if let Some(runtime) = crate::core::env::var_os("XDG_RUNTIME_DIR") {
        files.push(PathBuf::from(runtime).join("containers/auth.json"));
    }
    if let Some(config) = crate::core::env::var_os("XDG_CONFIG_HOME") {
        files.push(PathBuf::from(config).join("containers/auth.json"));
    }
    files
}

fn auth_from_file(path: &Path, registry: &str) -> Option<(String, String)> {
    let text = fs::read_to_string(path).ok()?;
    let parsed: serde_json::Value = serde_json::from_str(&text).ok()?;
    let auths = parsed.get("auths")?.as_object()?;
    let entry = auths.iter().find_map(|(key, value)| {
        let host = key
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .split('/')
            .next()
            .unwrap_or(key);
        (host == registry).then_some(value)
    })?;
    let encoded = entry.get("auth")?.as_str()?;
    let decoded = String::from_utf8(STANDARD.decode(encoded).ok()?).ok()?;
    let (user, pass) = decoded.split_once(':')?;
    Some((user.to_string(), pass.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ref_with_dot_segments_is_refused() {
        for bad in [
            "oci://ghcr.io/acme/../other:1",
            "oci://ghcr.io/acme/./x",
            "oci://ghcr.io./acme/x",
            "oci://ghcr.io/acme/%2e%2e/x",
            "oci://ghcr.io/acme//x",
        ] {
            assert!(OciRef::parse(bad).is_err(), "{bad} must be refused");
        }
        assert!(OciRef::parse("oci://ghcr.io/acme/x.y:1").is_ok());
    }

    #[test]
    fn refs_parse_into_registry_repository_tag_and_digest() {
        let r = OciRef::parse("ghcr.io/acme/deepwriter:v2").unwrap();
        assert_eq!(
            (r.registry.as_str(), r.repository.as_str(), r.tag.as_deref()),
            ("ghcr.io", "acme/deepwriter", Some("v2"))
        );
        assert_eq!(r.name(), "deepwriter");
        let r = OciRef::parse("localhost:5000/deepwriter").unwrap();
        assert_eq!(r.registry, "localhost:5000");
        assert_eq!(r.reference(), "latest");
        let pin = format!("sha256:{}", "a".repeat(64));
        let r = OciRef::parse(&format!("ghcr.io/acme/x#{pin}")).unwrap();
        assert_eq!(r.reference(), pin);
        assert_eq!(r.to_string(), format!("ghcr.io/acme/x#{pin}"));
        // A pin is listed by its digest, never as `:latest`.
        assert_eq!(r.display(), format!("oci://ghcr.io/acme/x#{pin}"));
        assert_eq!(r.inventory_tag(), "sha256-aaaaaaaaaaaa");
        let r = OciRef::parse("oci://ghcr.io/acme/x:v2").unwrap();
        assert_eq!(r.display(), "oci://ghcr.io/acme/x:v2");
        assert_eq!(r.inventory_tag(), "v2");
        for bad in [
            "deepwriter",
            "acme/deepwriter:v2",
            "ghcr.io/Acme/x",
            "ghcr.io/x#sha256:12",
        ] {
            assert!(OciRef::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_bearer_challenge_parses() {
        let params = parse_challenge(
            r#"realm="https://ghcr.io/token",service="ghcr.io",scope="repository:acme/x:pull""#,
        );
        assert_eq!(params["realm"], "https://ghcr.io/token");
        assert_eq!(params["service"], "ghcr.io");
        assert_eq!(params["scope"], "repository:acme/x:pull");
    }

    #[test]
    fn only_loopback_registries_use_plain_http() {
        assert!(plain_http("localhost:5000"));
        assert!(plain_http("127.0.0.1:5000"));
        assert!(!plain_http("ghcr.io"));
    }

    #[test]
    fn docker_auths_are_read_by_host() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let auth = STANDARD.encode("me:secret");
        fs::write(
            &path,
            format!(r#"{{"auths":{{"https://ghcr.io":{{"auth":"{auth}"}}}}}}"#),
        )
        .unwrap();
        assert_eq!(
            auth_from_file(&path, "ghcr.io"),
            Some(("me".into(), "secret".into()))
        );
        assert_eq!(auth_from_file(&path, "quay.io"), None);
    }
}
