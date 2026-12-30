//! Throwaway trees for registry tests.
//!
//! A test that publishes or archives a layer needs a source directory on disk.
//! `tempfile` is not a dependency of this binary, so this is the smallest thing
//! that gives one: a tagged directory under the system temp dir that removes
//! itself on drop.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use axum::body::Body;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;

use crate::core::async_rt::block_on;
use crate::registry::s3::{S3Client, S3Credentials};

/// One temporary directory, removed when the test's value drops.
pub(crate) struct TempTree(PathBuf);

impl TempTree {
    pub(crate) fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("rig-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        Self(dir)
    }

    /// Write one file, creating its parent directories.
    pub(crate) fn write(&self, rel: &str, body: &str) {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent");
        }
        std::fs::write(path, body).expect("write");
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempTree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

type Objects = Arc<Mutex<HashMap<String, Vec<u8>>>>;

/// Another publisher's write: when the first path is next put, the second path
/// gets these bytes too.
type Interleaved = Arc<Mutex<Option<(String, String, Vec<u8>)>>>;

/// A `ListObjectsV2` answer over the objects whose key starts with `prefix`.
fn listing(objects: &HashMap<String, Vec<u8>>, query: &str) -> String {
    let prefix = url::form_urlencoded::parse(query.as_bytes())
        .find(|(name, _)| name == "prefix")
        .map(|(_, value)| value.into_owned())
        .unwrap_or_default();
    let mut keys: Vec<_> = objects
        .iter()
        .filter_map(|(path, bytes)| Some((path.strip_prefix("/repo/")?, bytes)))
        .filter(|(key, _)| key.starts_with(&prefix))
        .collect();
    keys.sort();
    let contents: String = keys
        .into_iter()
        .map(|(key, bytes)| {
            let etag = rig_core::core::digest::sha256_hex(bytes);
            format!("<Contents><Key>{key}</Key><ETag>{etag}</ETag></Contents>")
        })
        .collect();
    format!("<ListBucketResult><IsTruncated>false</IsTruncated>{contents}</ListBucketResult>")
}

/// A stub S3 on loopback: one object map, read by HEAD, GET and LIST, written
/// by PUT and DELETE. Object paths carry the bucket (`/repo/<key>`).
pub(crate) struct StubS3 {
    pub(crate) client: S3Client,
    objects: Objects,
    interleaved: Interleaved,
    server: tokio::task::JoinHandle<()>,
}

impl StubS3 {
    pub(crate) fn start() -> Self {
        async fn serve(
            State((objects, interleaved)): State<(Objects, Interleaved)>,
            method: Method,
            uri: Uri,
            body: axum::body::Bytes,
        ) -> Response {
            let path = uri.path().to_string();
            match method {
                Method::GET if path == "/repo/" => {
                    let query = uri.query().unwrap_or_default();
                    listing(&objects.lock().unwrap(), query).into_response()
                }
                Method::HEAD | Method::GET => match objects.lock().unwrap().get(&path) {
                    Some(bytes) => Response::new(Body::from(bytes.clone())),
                    None => StatusCode::NOT_FOUND.into_response(),
                },
                Method::PUT => {
                    let mut objects = objects.lock().unwrap();
                    let mut interleaved = interleaved.lock().unwrap();
                    if interleaved.as_ref().is_some_and(|(on, ..)| *on == path) {
                        let (_, key, bytes) = interleaved.take().expect("checked is_some");
                        objects.insert(key, bytes);
                    }
                    objects.insert(path, body.to_vec());
                    StatusCode::OK.into_response()
                }
                Method::DELETE => {
                    objects.lock().unwrap().remove(&path);
                    StatusCode::NO_CONTENT.into_response()
                }
                _ => StatusCode::NOT_IMPLEMENTED.into_response(),
            }
        }

        let objects = Objects::default();
        let interleaved = Interleaved::default();
        let (address, server) = block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let app = Router::new()
                .fallback(serve)
                .with_state((objects.clone(), interleaved.clone()));
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            (address, server)
        });
        let client = S3Client::new(
            S3Credentials {
                access_key_id: "key".to_string(),
                secret_access_key: "secret".to_string(),
                session_token: None,
                region: None,
                endpoint: None,
            },
            "repo",
            "garage",
            Some(format!("http://{address}")),
        )
        .unwrap();
        Self {
            client,
            objects,
            interleaved,
            server,
        }
    }

    /// Write `key` as another publisher would, while `on` is being put.
    pub(crate) fn on_next_put(&self, on: &str, key: &str, text: &str) {
        *self.interleaved.lock().unwrap() = Some((
            format!("/repo/{on}"),
            format!("/repo/{key}"),
            text.as_bytes().to_vec(),
        ));
    }

    pub(crate) fn objects(&self) -> MutexGuard<'_, HashMap<String, Vec<u8>>> {
        self.objects.lock().unwrap()
    }

    pub(crate) fn put(&self, key: &str, text: &str) {
        self.objects()
            .insert(format!("/repo/{key}"), text.as_bytes().to_vec());
    }

    pub(crate) fn get(&self, key: &str) -> Option<String> {
        self.objects()
            .get(&format!("/repo/{key}"))
            .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
    }
}

impl Drop for StubS3 {
    fn drop(&mut self) {
        self.server.abort();
    }
}
