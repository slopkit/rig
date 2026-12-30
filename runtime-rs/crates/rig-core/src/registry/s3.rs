// SigV4 S3 client over reqwest (rustls). No S3 SDK, no OpenSSL.

use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::time::Duration;

use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};

use crate::core::digest::{hmac_sha256, hmac_sha256_hex, sha256_hex};
use crate::core::error::RigError;
use crate::core::time::now_amz_date;

/// SigV4 keeps the RFC 3986 unreserved set literal.
const S3_UNRESERVED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');
/// Canonical URI paths keep `/` too.
const S3_PATH: &AsciiSet = &S3_UNRESERVED.remove(b'/');

/// SHA-256 of the empty payload, the `x-amz-content-sha256` for bodyless requests.
pub const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

const SERVICE: &str = "s3";
const DEFAULT_REGION: &str = "us-east-1";

#[derive(Debug, Clone, Default)]
pub struct S3Credentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: Option<String>,
    pub region: Option<String>,
    pub endpoint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitS3Repo {
    pub bucket: String,
    pub bucket_prefix: String,
    pub endpoint_hint: Option<String>,
}

fn virtual_host_regex() -> &'static regex::Regex {
    static R: OnceLock<regex::Regex> = OnceLock::new();
    R.get_or_init(|| regex::Regex::new(r"(?i)^(.+)\.s3([.-][a-z0-9-]+)?\.amazonaws\.com$").unwrap())
}

/// Split an image repository base into S3 bucket/prefix and endpoint hint.
/// Ported from `image-ref.ts` `splitS3Repo`.
pub fn split_s3_repo(repo: &str) -> SplitS3Repo {
    if let Some(rest) = repo.strip_prefix("s3://") {
        return match rest.split_once('/') {
            None => SplitS3Repo {
                bucket: rest.to_string(),
                bucket_prefix: String::new(),
                endpoint_hint: None,
            },
            Some((bucket, prefix)) => SplitS3Repo {
                bucket: bucket.to_string(),
                bucket_prefix: prefix.strip_suffix('/').unwrap_or(prefix).to_string(),
                endpoint_hint: None,
            },
        };
    }

    let parsed = url::Url::parse(repo)
        .unwrap_or_else(|_| url::Url::parse("https://invalid.invalid").expect("static URL parses"));
    let host = parsed.host_str().unwrap_or("").to_string();
    let path = parsed
        .path()
        .trim_start_matches('/')
        .trim_end_matches('/')
        .to_string();

    if let Some(caps) = virtual_host_regex().captures(&host) {
        return SplitS3Repo {
            bucket: caps[1].to_string(),
            bucket_prefix: path,
            endpoint_hint: Some(format!("https://{host}")),
        };
    }

    let mut parts = path.splitn(2, '/');
    let first = parts.next().unwrap_or("");
    let rest = parts.next().unwrap_or("");
    SplitS3Repo {
        bucket: if first.is_empty() {
            host.clone()
        } else {
            first.to_string()
        },
        bucket_prefix: rest.to_string(),
        endpoint_hint: Some(format!("{}://{}", parsed.scheme(), host)),
    }
}

/// Anonymous HTTPS URL for a public-read key.
/// Ported from `image-ref.ts` `publicObjectUrl`.
pub fn public_object_url(repo: &str, key: &str) -> String {
    if crate::core::url::has_http_scheme(repo) {
        let base = repo.strip_suffix('/').unwrap_or(repo);
        let split = split_s3_repo(repo);
        let rel = if !split.bucket_prefix.is_empty()
            && key.starts_with(&format!("{}/", split.bucket_prefix))
        {
            &key[split.bucket_prefix.len() + 1..]
        } else {
            key
        };
        return format!("{base}/{rel}");
    }

    let split = split_s3_repo(repo);
    if let Some(hint) = split.endpoint_hint.as_deref() {
        if !hint.contains("amazonaws.com") {
            return format!("{}/{}/{}", hint.trim_end_matches('/'), split.bucket, key);
        }
    }
    format!("https://{}.s3.amazonaws.com/{}", split.bucket, key)
}

/// Percent-encode per AWS SigV4 rules (unreserved `A-Za-z0-9-._~` unchanged).
/// When `encode_slash` is false, `/` is preserved (canonical URI path).
pub fn uri_encode(value: &str, encode_slash: bool) -> String {
    let set = if encode_slash { S3_UNRESERVED } else { S3_PATH };
    utf8_percent_encode(value, set).to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedRequest {
    pub authorization: String,
    pub signed_headers: String,
    pub canonical_request: String,
    pub string_to_sign: String,
}

/// Sign a request with AWS Signature Version 4. `headers` must include `host`,
/// `x-amz-date`, and any `x-amz-content-sha256` / `x-amz-security-token` that
/// the server must see. Names are matched case-insensitively and values trimmed.
#[allow(clippy::too_many_arguments)]
pub fn sign_v4(
    method: &str,
    canonical_uri: &str,
    canonical_query: &str,
    headers: &[(String, String)],
    payload_hash: &str,
    region: &str,
    service: &str,
    amz_date: &str,
    access_key_id: &str,
    secret_access_key: &str,
) -> SignedRequest {
    let mut grouped: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, value) in headers {
        grouped
            .entry(name.trim().to_ascii_lowercase())
            .or_default()
            .push(collapse_whitespace(value));
    }

    let mut canonical_headers = String::new();
    let mut signed_names: Vec<String> = Vec::with_capacity(grouped.len());
    for (name, values) in &grouped {
        canonical_headers.push_str(name);
        canonical_headers.push(':');
        canonical_headers.push_str(&values.join(","));
        canonical_headers.push('\n');
        signed_names.push(name.clone());
    }
    let signed_headers = signed_names.join(";");

    let canonical_request = format!(
        "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
    );

    let date_stamp = amz_date.get(..8).unwrap_or(amz_date);
    let scope = format!("{date_stamp}/{region}/{service}/aws4_request");
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        sha256_hex(canonical_request.as_bytes())
    );

    let k_date = hmac_sha256(
        format!("AWS4{secret_access_key}").as_bytes(),
        date_stamp.as_bytes(),
    );
    let k_region = hmac_sha256(&k_date, region.as_bytes());
    let k_service = hmac_sha256(&k_region, service.as_bytes());
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let signature = hmac_sha256_hex(&k_signing, string_to_sign.as_bytes());

    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={access_key_id}/{scope}, SignedHeaders={signed_headers}, Signature={signature}"
    );

    SignedRequest {
        authorization,
        signed_headers,
        canonical_request,
        string_to_sign,
    }
}

fn collapse_whitespace(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub struct S3Client {
    http: reqwest::Client,
    creds: S3Credentials,
    bucket: String,
    region: String,
    endpoint: Option<String>,
}

struct ResolvedUrl {
    url: String,
    canonical_uri: String,
    host: String,
}

struct PreparedRequest {
    url: String,
    headers: Vec<(String, String)>,
}

impl S3Client {
    pub fn new(
        creds: S3Credentials,
        bucket: impl Into<String>,
        region: impl Into<String>,
        endpoint: Option<String>,
    ) -> Result<Self, RigError> {
        // Large NAR uploads/downloads: bound connect and idle-read, not total.
        let http =
            crate::core::http::streaming_client(Duration::from_secs(10), Duration::from_secs(60))?;
        Ok(Self {
            http,
            creds,
            bucket: bucket.into(),
            region: region.into(),
            endpoint,
        })
    }

    /// Build a client for a repository base, using credential region/endpoint
    /// overrides and the repo's endpoint hint.
    pub fn for_repo(repo: &str, creds: S3Credentials) -> Result<Self, RigError> {
        let split = split_s3_repo(repo);
        let region = creds
            .region
            .clone()
            .unwrap_or_else(|| DEFAULT_REGION.to_string());
        let endpoint = creds.endpoint.clone().or(split.endpoint_hint);
        Self::new(creds, split.bucket, region, endpoint)
    }

    /// Path-style for non-AWS hosts; virtual-hosted for AWS.
    fn resolve_url(&self, key: &str) -> Result<ResolvedUrl, RigError> {
        let encoded_key = uri_encode(key, false);
        match self.endpoint.as_deref() {
            None => {
                let host = if self.region == DEFAULT_REGION {
                    format!("{}.s3.amazonaws.com", self.bucket)
                } else {
                    format!("{}.s3.{}.amazonaws.com", self.bucket, self.region)
                };
                Ok(ResolvedUrl {
                    url: format!("https://{host}/{encoded_key}"),
                    canonical_uri: format!("/{encoded_key}"),
                    host,
                })
            }
            Some(endpoint) => {
                let parsed = url::Url::parse(endpoint)
                    .map_err(|e| RigError::new(format!("invalid S3 endpoint '{endpoint}': {e}")))?;
                let host = parsed.host_str().unwrap_or("").to_string();
                if host.is_empty() {
                    return Err(RigError::new(format!(
                        "S3 endpoint '{endpoint}' has no host"
                    )));
                }
                let authority = match parsed.port() {
                    Some(port) => format!("{host}:{port}"),
                    None => host.clone(),
                };
                let scheme = parsed.scheme();

                if host == "s3.amazonaws.com" || host.ends_with(".amazonaws.com") {
                    let virtual_authority = if host.starts_with(&format!("{}.", self.bucket)) {
                        authority.clone()
                    } else {
                        format!("{}.{}", self.bucket, authority)
                    };
                    Ok(ResolvedUrl {
                        url: format!("{scheme}://{virtual_authority}/{encoded_key}"),
                        canonical_uri: format!("/{encoded_key}"),
                        host: virtual_authority,
                    })
                } else {
                    let encoded_bucket = uri_encode(&self.bucket, true);
                    Ok(ResolvedUrl {
                        url: format!("{scheme}://{authority}/{encoded_bucket}/{encoded_key}"),
                        canonical_uri: format!("/{encoded_bucket}/{encoded_key}"),
                        host: authority,
                    })
                }
            }
        }
    }

    /// `query` is the canonical query string: sorted by name, both sides
    /// already percent-encoded. Empty for an object request.
    fn prepare(
        &self,
        method: &str,
        key: &str,
        query: &str,
        payload_hash: &str,
        extra: &[(&str, &str)],
    ) -> Result<PreparedRequest, RigError> {
        let target = self.resolve_url(key)?;
        let amz_date = now_amz_date();
        let mut canonical_headers: Vec<(String, String)> = vec![
            ("host".to_string(), target.host.clone()),
            ("x-amz-content-sha256".to_string(), payload_hash.to_string()),
            ("x-amz-date".to_string(), amz_date.clone()),
        ];
        if let Some(token) = self.creds.session_token.as_deref() {
            if !token.is_empty() {
                canonical_headers.push(("x-amz-security-token".to_string(), token.to_string()));
            }
        }
        for (name, value) in extra {
            canonical_headers.push((name.to_string(), value.to_string()));
        }

        let signed = sign_v4(
            method,
            &target.canonical_uri,
            query,
            &canonical_headers,
            payload_hash,
            &self.region,
            SERVICE,
            &amz_date,
            &self.creds.access_key_id,
            &self.creds.secret_access_key,
        );

        let mut headers: Vec<(String, String)> = canonical_headers
            .into_iter()
            .filter(|(name, _)| !name.eq_ignore_ascii_case("host"))
            .collect();
        headers.push(("authorization".to_string(), signed.authorization));

        let url = if query.is_empty() {
            target.url
        } else {
            format!("{}?{query}", target.url)
        };
        Ok(PreparedRequest { url, headers })
    }

    /// Send one signed request, retrying transient failures.
    ///
    /// An agent publish runs one thread per layer, so a burst of TLS handshakes
    /// to the S3 endpoint can drop one connection; a single dropped request must
    /// not abort the whole publish. S3 also returns 5xx/429 for transient
    /// pressure, which is just as retryable as a dropped socket. The first retry
    /// is immediate, then the backoff stretches to three minutes so a server
    /// that went down has time to come back. Every attempt is re-signed because
    /// the `x-amz-date` may have advanced by the time it is retried.
    async fn send_with_retry(
        &self,
        method: reqwest::Method,
        key: &str,
        query: &str,
        payload_hash: &str,
        extra: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<reqwest::Response, RigError> {
        let mut last_error: Option<reqwest::Error> = None;
        for attempt in 1..=S3_MAX_ATTEMPTS {
            let prepared = self.prepare(method.as_str(), key, query, payload_hash, extra)?;
            let mut request = self.http.request(method.clone(), &prepared.url);
            if let Some(bytes) = body {
                request = request.body(bytes.to_vec());
            }
            let request = apply_headers(request, &prepared.headers);
            match request.send().await {
                Ok(response) => {
                    let status = response.status();
                    if !retryable_status(status) || attempt == S3_MAX_ATTEMPTS {
                        return Ok(response);
                    }
                    // Drain the error body before reusing the connection. The
                    // caller would only read it if this were the last attempt.
                    let _ = response.bytes().await;
                    let delay = retry_delay(attempt);
                    log_retry(
                        method.as_str(),
                        key,
                        &format!("HTTP {status}"),
                        attempt,
                        delay,
                    );
                    tokio::time::sleep(delay).await;
                }
                Err(error) => {
                    let transient = error.is_timeout() || error.is_connect() || error.is_request();
                    if !transient || attempt == S3_MAX_ATTEMPTS {
                        return Err(transport_error(method.as_str(), key, error));
                    }
                    let delay = retry_delay(attempt);
                    log_retry(method.as_str(), key, &error.to_string(), attempt, delay);
                    last_error = Some(error);
                    tokio::time::sleep(delay).await;
                }
            }
        }
        Err(transport_error(
            method.as_str(),
            key,
            last_error.expect("at least one attempt"),
        ))
    }

    /// Upload `bytes`, always setting `x-amz-acl: public-read`.
    pub async fn put(&self, key: &str, bytes: &[u8], content_type: &str) -> Result<(), RigError> {
        let payload_hash = sha256_hex(bytes);
        let response = self
            .send_with_retry(
                reqwest::Method::PUT,
                key,
                "",
                &payload_hash,
                &[("content-type", content_type), ("x-amz-acl", "public-read")],
                Some(bytes),
            )
            .await?;
        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        let body = response.text().await.unwrap_or_default();
        Err(RigError::new(format!(
            "S3 PUT {key} failed: {status} {body}"
        )))
    }

    /// Fetch an object. `None` on 404.
    pub async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, RigError> {
        let response = self
            .send_with_retry(reqwest::Method::GET, key, "", EMPTY_SHA256, &[], None)
            .await?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(RigError::new(format!(
                "S3 GET {key} failed: {status} {body}"
            )));
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|e| RigError::new(format!("S3 GET {key} read failed: {e}")))?;
        Ok(Some(bytes.to_vec()))
    }

    /// Size of an existing object in bytes, `None` when the key is missing.
    ///
    /// A server that answers without `Content-Length` reports `u64::MAX`, so a
    /// caller comparing sizes never mistakes "unknown" for "the same bytes".
    pub async fn head_size(&self, key: &str) -> Result<Option<u64>, RigError> {
        let response = self
            .send_with_retry(reqwest::Method::HEAD, key, "", EMPTY_SHA256, &[], None)
            .await?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(RigError::new(format!("S3 HEAD {key} failed: {status}")));
        }
        Ok(Some(
            response
                .headers()
                .get(reqwest::header::CONTENT_LENGTH)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse().ok())
                .unwrap_or(u64::MAX),
        ))
    }

    /// True when the object exists.
    pub async fn head(&self, key: &str) -> Result<bool, RigError> {
        Ok(self.head_size(key).await?.is_some())
    }

    /// Delete an object (idempotent; a missing key is not an error).
    pub async fn delete(&self, key: &str) -> Result<(), RigError> {
        let response = self
            .send_with_retry(reqwest::Method::DELETE, key, "", EMPTY_SHA256, &[], None)
            .await?;
        let status = response.status();
        if status.is_success() || status == reqwest::StatusCode::NOT_FOUND {
            return Ok(());
        }
        let body = response.text().await.unwrap_or_default();
        Err(RigError::new(format!(
            "S3 DELETE {key} failed: {status} {body}"
        )))
    }

    /// Every object under `prefix`, in key order, following continuation tokens.
    pub async fn list(&self, prefix: &str) -> Result<Vec<ListedObject>, RigError> {
        let mut objects = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let query = list_query(prefix, token.as_deref());
            let response = self
                .send_with_retry(reqwest::Method::GET, "", &query, EMPTY_SHA256, &[], None)
                .await?;
            let status = response.status();
            let body = response
                .text()
                .await
                .map_err(|e| RigError::new(format!("S3 LIST {prefix} read failed: {e}")))?;
            if !status.is_success() {
                return Err(RigError::new(format!(
                    "S3 LIST {prefix} failed: {status} {body}"
                )));
            }
            let page: ListPage = quick_xml::de::from_str(&body)
                .map_err(|e| RigError::new(format!("S3 LIST {prefix} is not a listing: {e}")))?;
            objects.extend(page.contents);
            match page.next_continuation_token.filter(|_| page.is_truncated) {
                Some(next) => token = Some(next),
                None => return Ok(objects),
            }
        }
    }
}

/// One object of a bucket listing.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ListedObject {
    pub key: String,
    /// Changes when the object's bytes do.
    #[serde(rename = "ETag", default)]
    pub etag: String,
}

/// The parts of a `ListObjectsV2` answer this client reads.
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ListPage {
    #[serde(default)]
    contents: Vec<ListedObject>,
    #[serde(default)]
    is_truncated: bool,
    #[serde(default)]
    next_continuation_token: Option<String>,
}

/// The canonical query of one `ListObjectsV2` page: names in sorted order.
fn list_query(prefix: &str, token: Option<&str>) -> String {
    let mut query = String::new();
    if let Some(token) = token {
        query.push_str(&format!("continuation-token={}&", uri_encode(token, true)));
    }
    query.push_str(&format!("list-type=2&prefix={}", uri_encode(prefix, true)));
    query
}

fn apply_headers(
    mut request: reqwest::RequestBuilder,
    headers: &[(String, String)],
) -> reqwest::RequestBuilder {
    for (name, value) in headers {
        request = request.header(name.as_str(), value.as_str());
    }
    request
}

/// Attempts per S3 request: the first try, an immediate retry, then three
/// slower retries.
const S3_MAX_ATTEMPTS: u32 = 5;

/// HTTP statuses that describe a temporary condition, not a decision about the
/// object. 404 and 403 must stay visible to the caller; 408/425/429 and 5xx are
/// worth another signed attempt.
fn retryable_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 408 | 425 | 429 | 500 | 502 | 503 | 504)
}

/// The first retry is immediate (a dropped connection is usually a blip), then
/// 30s, 60s and 90s, so the last retry lands three minutes after the first
/// failure. A server that is simply down needs minutes, not 250ms.
fn retry_delay(attempt: u32) -> Duration {
    match attempt {
        1 => Duration::ZERO,
        2 => Duration::from_secs(30),
        3 => Duration::from_secs(60),
        _ => Duration::from_secs(90),
    }
}

/// Retry feedback goes to stderr so a publish shows why it is waiting instead
/// of looking hung.
fn log_retry(method: &str, key: &str, detail: &str, attempt: u32, delay: Duration) {
    let next = attempt + 1;
    if delay.is_zero() {
        eprintln!(
            "rig: S3 {method} {key}: {detail}; retrying immediately (attempt {next}/{S3_MAX_ATTEMPTS})"
        );
    } else {
        eprintln!(
            "rig: S3 {method} {key}: {detail}; retrying in {}s (attempt {next}/{S3_MAX_ATTEMPTS})",
            delay.as_secs()
        );
    }
}

fn transport_error(method: &str, key: &str, error: reqwest::Error) -> RigError {
    RigError::new(format!("S3 {method} {key} request failed: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_ACCESS: &str = "AKIDEXAMPLE";
    const TEST_SECRET: &str = "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY";
    const TEST_DATE: &str = "20150830T123600Z";
    const TEST_TOKEN: &str = "AQoDYXdzEPT//////////wEXAMPLEtc764bNrC9SAPBSM22wDOk4x4HIZ8j4FZTwdQWLWsKWHGBuFqwAeMicRXmxfpSPfIeoIYRqTflfKD8YUuwthAx7mSEI/qkPpKPi/kMcGdQrmGdeehM4IC1NtBmUpp2wUE8phUZampKsburEDy0KPkyQDYwT7WZ0wq5VSXDvp75YU9HFvlRd8Tx6q6fE8YQcHNVXAkiY9q6d+xo0rKwT38xVqr7ZD0u0iPPkUL64lIZbqBAz+scqKmlzm8FDrypNC9Yjc8fPOLn9FX9KSYvKTr4rvx3iSIlTJabIQwj2ICCR/oLxBA==";

    fn h(name: &str, value: &str) -> (String, String) {
        (name.to_string(), value.to_string())
    }

    #[test]
    fn sign_v4_matches_aws_get_vanilla_vector() {
        let headers = vec![
            h("host", "example.amazonaws.com"),
            h("x-amz-date", TEST_DATE),
        ];
        let signed = sign_v4(
            "GET",
            "/",
            "",
            &headers,
            EMPTY_SHA256,
            "us-east-1",
            "service",
            TEST_DATE,
            TEST_ACCESS,
            TEST_SECRET,
        );
        assert_eq!(
            signed.canonical_request,
            "GET\n/\n\nhost:example.amazonaws.com\nx-amz-date:20150830T123600Z\n\nhost;x-amz-date\ne3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            signed.string_to_sign,
            "AWS4-HMAC-SHA256\n20150830T123600Z\n20150830/us-east-1/service/aws4_request\nbb579772317eb040ac9ed261061d46c1f17a8133879d6129b6e1c25292927e63"
        );
        assert_eq!(signed.signed_headers, "host;x-amz-date");
        assert_eq!(
            signed.authorization,
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/service/aws4_request, SignedHeaders=host;x-amz-date, Signature=5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31"
        );
    }

    #[test]
    fn sign_v4_matches_aws_session_token_vector() {
        let headers = vec![
            h("host", "example.amazonaws.com"),
            h("x-amz-date", TEST_DATE),
            h("x-amz-security-token", TEST_TOKEN),
        ];
        let signed = sign_v4(
            "POST",
            "/",
            "",
            &headers,
            EMPTY_SHA256,
            "us-east-1",
            "service",
            TEST_DATE,
            TEST_ACCESS,
            TEST_SECRET,
        );
        assert_eq!(
            signed.signed_headers,
            "host;x-amz-date;x-amz-security-token"
        );
        assert_eq!(
            signed.authorization,
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/service/aws4_request, SignedHeaders=host;x-amz-date;x-amz-security-token, Signature=85d96828115b5dc0cfc3bd16ad9e210dd772bbebba041836c64533a82be05ead"
        );
    }

    #[test]
    fn sign_v4_put_with_session_token() {
        // Expected signature produced by an independent reference implementation
        // (Python hmac/hashlib) for this exact canonical request.
        let body = br#"{"hello":"world"}"#;
        let payload_hash = sha256_hex(body);
        assert_eq!(
            payload_hash,
            "93a23971a914e5eacbf0a8d25154cda309c3c1c72fbb9914d47c60f3cb681588"
        );
        let headers = vec![
            h("content-type", "application/json"),
            h("host", "repo.slopkit.dev"),
            h("x-amz-acl", "public-read"),
            h("x-amz-content-sha256", &payload_hash),
            h("x-amz-date", TEST_DATE),
            h("x-amz-security-token", TEST_TOKEN),
        ];
        let signed = sign_v4(
            "PUT",
            "/bucket/agents/x@latest/card.json",
            "",
            &headers,
            &payload_hash,
            "us-east-1",
            "s3",
            TEST_DATE,
            TEST_ACCESS,
            TEST_SECRET,
        );
        assert!(signed.signed_headers.contains("x-amz-security-token"));
        assert_eq!(
            signed.authorization,
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/s3/aws4_request, SignedHeaders=content-type;host;x-amz-acl;x-amz-content-sha256;x-amz-date;x-amz-security-token, Signature=be3fd92ce73c2a4270a7edefede3e2f0a7eec4adf37c5bda2ecefa0cbd0c0d3f"
        );
    }

    #[test]
    fn split_s3_repo_table() {
        let cases: &[(&str, &str, &str, Option<&str>)] = &[
            ("s3://bucket/a/b", "bucket", "a/b", None),
            ("s3://bucket", "bucket", "", None),
            ("s3://bucket/", "bucket", "", None),
            (
                "https://repo.slopkit.dev",
                "repo.slopkit.dev",
                "",
                Some("https://repo.slopkit.dev"),
            ),
            (
                "https://repo.slopkit.dev/",
                "repo.slopkit.dev",
                "",
                Some("https://repo.slopkit.dev"),
            ),
            (
                "https://bucket.s3.amazonaws.com/prefix",
                "bucket",
                "prefix",
                Some("https://bucket.s3.amazonaws.com"),
            ),
            (
                "https://bucket.s3.us-east-1.amazonaws.com/a/b",
                "bucket",
                "a/b",
                Some("https://bucket.s3.us-east-1.amazonaws.com"),
            ),
            (
                "https://path.example.com/mybucket/prefix",
                "mybucket",
                "prefix",
                Some("https://path.example.com"),
            ),
        ];
        for (repo, bucket, prefix, hint) in cases {
            let got = split_s3_repo(repo);
            assert_eq!(got.bucket, *bucket, "bucket for {repo}");
            assert_eq!(got.bucket_prefix, *prefix, "prefix for {repo}");
            assert_eq!(got.endpoint_hint.as_deref(), *hint, "hint for {repo}");
        }
    }

    #[test]
    fn public_object_url_table() {
        assert_eq!(
            public_object_url("https://repo.slopkit.dev", "agents/x/tags/latest"),
            "https://repo.slopkit.dev/agents/x/tags/latest"
        );
        assert_eq!(
            public_object_url("https://repo.slopkit.dev/", "catalog.json"),
            "https://repo.slopkit.dev/catalog.json"
        );
        assert_eq!(
            public_object_url("s3://bucket", "key"),
            "https://bucket.s3.amazonaws.com/key"
        );
        assert_eq!(
            public_object_url("s3://bucket/prefix", "prefix/nars/x.nar"),
            "https://bucket.s3.amazonaws.com/prefix/nars/x.nar"
        );
        assert_eq!(
            public_object_url(
                "https://bucket.s3.amazonaws.com/prefix",
                "prefix/catalog.json"
            ),
            "https://bucket.s3.amazonaws.com/prefix/catalog.json"
        );
        assert_eq!(
            public_object_url("https://bucket.s3.amazonaws.com/prefix", "other"),
            "https://bucket.s3.amazonaws.com/prefix/other"
        );
    }

    #[test]
    fn uri_encode_keeps_unreserved_and_slashes() {
        assert_eq!(uri_encode("agents/x@latest", false), "agents/x%40latest");
        assert_eq!(uri_encode("a b", false), "a%20b");
        assert_eq!(uri_encode("a/b", true), "a%2Fb");
        assert_eq!(uri_encode("AZaz09-._~", false), "AZaz09-._~");
    }

    #[test]
    fn resolves_path_style_and_virtual_hosted_urls() {
        let creds = S3Credentials {
            access_key_id: "a".into(),
            secret_access_key: "b".into(),
            ..Default::default()
        };
        let custom = S3Client::new(
            creds.clone(),
            "repo.slopkit.dev",
            "us-east-1",
            Some("https://repo.slopkit.dev".into()),
        )
        .unwrap();
        let resolved = custom.resolve_url("catalog.json").unwrap();
        assert_eq!(
            resolved.url,
            "https://repo.slopkit.dev/repo.slopkit.dev/catalog.json"
        );
        assert_eq!(resolved.canonical_uri, "/repo.slopkit.dev/catalog.json");
        assert_eq!(resolved.host, "repo.slopkit.dev");

        let aws = S3Client::new(creds, "bucket", "us-east-1", None).unwrap();
        let resolved = aws.resolve_url("nars/x.nar").unwrap();
        assert_eq!(resolved.url, "https://bucket.s3.amazonaws.com/nars/x.nar");
        assert_eq!(resolved.canonical_uri, "/nars/x.nar");
        assert_eq!(resolved.host, "bucket.s3.amazonaws.com");
    }

    #[test]
    fn only_temporary_statuses_retry() {
        for code in [408, 425, 429, 500, 502, 503, 504] {
            assert!(
                retryable_status(reqwest::StatusCode::from_u16(code).unwrap()),
                "{code} should retry"
            );
        }
        for code in [200, 301, 400, 401, 403, 404, 409, 501, 505] {
            assert!(
                !retryable_status(reqwest::StatusCode::from_u16(code).unwrap()),
                "{code} should not retry"
            );
        }
    }

    #[test]
    fn retry_delay_backs_off_and_caps() {
        assert_eq!(retry_delay(1), Duration::ZERO);
        assert_eq!(retry_delay(2), Duration::from_secs(30));
        assert_eq!(retry_delay(3), Duration::from_secs(60));
        assert_eq!(retry_delay(4), Duration::from_secs(90));
        assert_eq!(retry_delay(9), Duration::from_secs(90));
    }

    /// Read one complete request (headers plus `content-length` body) so the
    /// client is not reset while it is still writing.
    fn read_request(stream: &mut std::net::TcpStream) {
        use std::io::Read;

        let mut data = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = stream.read(&mut buf).unwrap();
            if n == 0 {
                return;
            }
            data.extend_from_slice(&buf[..n]);
            if let Some(pos) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                let head_end = pos + 4;
                let head = String::from_utf8_lossy(&data[..head_end]).to_ascii_lowercase();
                let len = head
                    .lines()
                    .find_map(|line| {
                        line.strip_prefix("content-length:")
                            .map(|value| value.trim().parse::<usize>().unwrap_or(0))
                    })
                    .unwrap_or(0);
                while data.len() < head_end + len {
                    let n = stream.read(&mut buf).unwrap();
                    if n == 0 {
                        return;
                    }
                    data.extend_from_slice(&buf[..n]);
                }
                return;
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn put_retries_a_transient_5xx_then_succeeds() {
        use std::io::Write;
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for response in [
                "HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                "HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                read_request(&mut stream);
                stream.write_all(response.as_bytes()).unwrap();
            }
        });
        crate::core::tls::ensure_crypto_provider();
        let client = S3Client {
            // No request timeouts: `start_paused` would otherwise advance the
            // virtual clock past the connect timeout before real I/O finishes.
            http: reqwest::Client::new(),
            creds: S3Credentials {
                access_key_id: "a".into(),
                secret_access_key: "b".into(),
                ..Default::default()
            },
            bucket: "bucket".to_string(),
            region: "us-east-1".to_string(),
            endpoint: Some(format!("http://{addr}")),
        };
        client.put("key", b"x", "text/plain").await.unwrap();
        server.join().unwrap();
    }

    #[test]
    fn list_query_is_sorted_and_encoded() {
        assert_eq!(
            list_query("a b/catalog/", None),
            "list-type=2&prefix=a%20b%2Fcatalog%2F"
        );
        assert_eq!(
            list_query("catalog/", Some("t+/=")),
            "continuation-token=t%2B%2F%3D&list-type=2&prefix=catalog%2F"
        );
    }

    #[test]
    fn a_listing_page_parses_with_and_without_objects() {
        let page: ListPage = quick_xml::de::from_str(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
  <Name>repo</Name><Prefix>catalog/</Prefix><KeyCount>2</KeyCount>
  <IsTruncated>true</IsTruncated><NextContinuationToken>abc=</NextContinuationToken>
  <Contents><Key>catalog/a&amp;b.json</Key><LastModified>x</LastModified><ETag>&quot;1&quot;</ETag><Size>3</Size></Contents>
  <Contents><Key>catalog/c.json</Key><ETag>&quot;2&quot;</ETag></Contents>
</ListBucketResult>"#,
        )
        .unwrap();
        assert!(page.is_truncated);
        assert_eq!(page.next_continuation_token.as_deref(), Some("abc="));
        assert_eq!(
            page.contents,
            vec![
                ListedObject {
                    key: "catalog/a&b.json".into(),
                    etag: "\"1\"".into()
                },
                ListedObject {
                    key: "catalog/c.json".into(),
                    etag: "\"2\"".into()
                },
            ]
        );
        let empty: ListPage = quick_xml::de::from_str(
            "<ListBucketResult><IsTruncated>false</IsTruncated></ListBucketResult>",
        )
        .unwrap();
        assert!(empty.contents.is_empty() && !empty.is_truncated);
    }
}
