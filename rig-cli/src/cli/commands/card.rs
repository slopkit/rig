//! `rig card serve`: build preview business cards for the workspace and serve
//! them over a tiny local HTTP server.
//!
//! Port of the `card` case in `rig/src/index.ts` plus `generateLocalCards` in
//! `rig/src/lib/card-serve.ts`. Preview cards reuse the published card shapes
//! with placeholder store paths (`/nix/store/preview-…`) and sizes so the
//! website can be inspected without a registry.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};

use crate::core::card::{fake_pulls, CardVersion, RepoCatalog};
use crate::core::error::RigError;
use crate::core::output::Output;
use crate::core::root::require_kit_root;
use crate::core::time::now_rfc3339_millis;
use crate::core::url::percent_decode;
use crate::registry::avatar::{avatar_file, AvatarFile};
use crate::registry::card_build::{
    build_agent_card, build_layer_card, catalog_entry_from_card, empty_catalog, layer_ref,
    spec_avatar_url, upsert_catalog_entry, AgentCardOptions, LayerCardOptions,
};
use crate::registry::card_html::{render_artifact_card, render_repo_home};
use rig_nix::eval::{eval_catalog, Catalog};

/// Default preview repository, matching `generateLocalCards`.
pub const DEFAULT_REPO: &str = "s3://kit-local/preview";
/// Default moving tag for preview cards.
pub const DEFAULT_TAG: &str = "latest";
/// Default listen port for `rig card serve`.
pub const DEFAULT_PORT: u16 = 43191;
/// Placeholder layer size in the preview (256 KiB).
pub const LAYER_PREVIEW_SIZE: u64 = 256 * 1024;
/// Placeholder agent size in the preview (12 MiB).
pub const AGENT_PREVIEW_SIZE: u64 = 12 * 1024 * 1024;

/// Run `rig card serve`. Returns the process exit code.
pub fn run(root: &Path, port: Option<u16>, out: &Output) -> i32 {
    match serve_command(root, port, out) {
        Ok(()) => 0,
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

fn serve_command(root: &Path, port: Option<u16>, _out: &Output) -> Result<(), RigError> {
    require_kit_root(root, "rig card serve")?;
    let out_dir = root.join(".rig").join("cards");
    generate_local_cards(root, &out_dir)?;
    serve(&out_dir, port.unwrap_or(DEFAULT_PORT))
}

/// Evaluate `root` and write preview cards for every catalog layer and agent
/// into `out_dir`. Returns the written catalog.
pub fn generate_local_cards(root: &Path, out_dir: &Path) -> Result<RepoCatalog, RigError> {
    generate_local_cards_in(root, out_dir, DEFAULT_REPO, DEFAULT_TAG)
}

/// [`generate_local_cards`] with an explicit repository and tag.
pub fn generate_local_cards_in(
    root: &Path,
    out_dir: &Path,
    repo: &str,
    tag: &str,
) -> Result<RepoCatalog, RigError> {
    let catalog = eval_catalog(root)?;
    generate_cards_from_catalog(root, out_dir, &catalog, repo, tag)
}

/// Build preview cards from an already-evaluated catalog. Split out so tests
/// can inject a catalog without invoking Nix.
pub fn generate_cards_from_catalog(
    root: &Path,
    out_dir: &Path,
    nix_catalog: &Catalog,
    repo: &str,
    tag: &str,
) -> Result<RepoCatalog, RigError> {
    let mut catalog = empty_catalog(repo);
    let cache_url = format!("{}/cache", repo.trim_end_matches('/'));
    std::fs::create_dir_all(out_dir)
        .map_err(|e| RigError::new(format!("cannot create {}: {e}", out_dir.display())))?;

    for (name, layer) in &nix_catalog.layers {
        let published_at = now_rfc3339_millis();
        let mut card = build_layer_card(LayerCardOptions {
            root,
            repo,
            layer,
            tag,
            nar_hash: None,
            store_path: Some(&format!("/nix/store/preview-kit-layer-{name}-root")),
            cache_url: &cache_url,
            size_bytes: LAYER_PREVIEW_SIZE,
            versions: vec![CardVersion {
                tag: tag.to_string(),
                published_at,
                size_bytes: LAYER_PREVIEW_SIZE,
                pulls: fake_pulls(name, tag),
            }],
            flake: None,
        });
        let avatar = avatar_file(root, name);
        card.avatar_url = avatar.file.to_string();
        for dep in &mut card.layers {
            dep.card_url = format!("../../../../layers/{}/tags/{tag}", dep.name);
        }
        write_artifact(out_dir, "layers", name, tag, &card, &avatar)?;
        upsert_catalog_entry(
            &mut catalog,
            crate::core::card::RepoCatalogEntry {
                avatar_url: format!("layers/{name}/tags/{tag}/{}", avatar.file),
                ..catalog_entry_from_card(&card)
            },
        );
    }

    for (name, agent) in &nix_catalog.agents {
        let published_at = now_rfc3339_millis();
        let layer_refs = agent
            .compose
            .iter()
            .map(|layer_name| {
                layer_ref(
                    repo,
                    layer_name,
                    tag,
                    &format!("/nix/store/preview-kit-layer-{layer_name}-root"),
                    None,
                )
            })
            .collect();
        let mut card = build_agent_card(AgentCardOptions {
            root,
            repo,
            agent,
            catalog: nix_catalog,
            tag,
            nar_hash: None,
            store_path: &format!("/nix/store/preview-kit-agent-{name}-root"),
            materialize_store_path: None,
            cache_url: &cache_url,
            size_bytes: AGENT_PREVIEW_SIZE,
            home_size_bytes: None,
            layer_refs,
            versions: vec![CardVersion {
                tag: tag.to_string(),
                published_at,
                size_bytes: AGENT_PREVIEW_SIZE,
                pulls: fake_pulls(name, tag),
            }],
        });
        let avatar = avatar_file(root, name);
        // A spec avatar is the card's image, and `publish` keeps it there, so the
        // preview keeps it too. The generated file is only named here when the
        // card has no spec avatar: `publish` writes an absolute URL and the
        // preview needs a sibling file name.
        let spec_avatar = spec_avatar_url(agent.avatar.as_deref()).is_some();
        if !spec_avatar {
            card.avatar_url = avatar.file.to_string();
        }
        for dep in &mut card.layers {
            dep.card_url = format!("../../../../layers/{}/tags/{tag}", dep.name);
        }
        write_artifact(out_dir, "agents", name, tag, &card, &avatar)?;
        upsert_catalog_entry(
            &mut catalog,
            crate::core::card::RepoCatalogEntry {
                avatar_url: if spec_avatar {
                    card.avatar_url.clone()
                } else {
                    format!("agents/{name}/tags/{tag}/{}", avatar.file)
                },
                ..catalog_entry_from_card(&card)
            },
        );
    }

    let catalog_json = serde_json::to_string_pretty(&catalog)
        .map_err(|e| RigError::new(format!("cannot encode catalog.json: {e}")))?;
    write_file(&out_dir.join("catalog.json"), catalog_json.as_bytes())?;
    write_file(
        &out_dir.join("index.html"),
        render_repo_home(&catalog).as_bytes(),
    )?;
    let repo_avatar = avatar_file(root, "repo");
    write_file(&out_dir.join(repo_avatar.file), &repo_avatar.bytes)?;

    Ok(catalog)
}

fn write_artifact(
    out_dir: &Path,
    kind_dir: &str,
    name: &str,
    tag: &str,
    card: &crate::core::card::ArtifactCard,
    avatar: &AvatarFile,
) -> Result<(), RigError> {
    let dir = out_dir.join(kind_dir).join(name).join("tags").join(tag);
    let json = serde_json::to_string_pretty(card)
        .map_err(|e| RigError::new(format!("cannot encode card.json: {e}")))?;
    write_file(&dir.join("card.json"), json.as_bytes())?;
    write_file(
        &dir.join("index.html"),
        render_artifact_card(card).as_bytes(),
    )?;
    write_file(&dir.join(avatar.file), &avatar.bytes)?;
    Ok(())
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), RigError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| RigError::new(format!("cannot create {}: {e}", parent.display())))?;
    }
    std::fs::write(path, bytes)
        .map_err(|e| RigError::new(format!("cannot write {}: {e}", path.display())))
}

// ---------------------------------------------------------------------------
// HTTP server
// ---------------------------------------------------------------------------

/// Bind `127.0.0.1:<port>`, print the preview URL, and serve forever.
pub fn serve(out_dir: &Path, port: u16) -> Result<(), RigError> {
    let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|e| {
        RigError::new(format!(
            "cannot bind 127.0.0.1:{port} (is another preview running?): {e}"
        ))
    })?;
    let actual = listener
        .local_addr()
        .map(|addr| addr.port())
        .unwrap_or(port);
    println!("card preview → http://127.0.0.1:{actual}/");
    serve_listener(listener, out_dir)
}

/// Accept connections on `listener` until it stops. Exposed for tests, which
/// bind port 0.
pub fn serve_listener(listener: TcpListener, out_dir: &Path) -> Result<(), RigError> {
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let out_dir = out_dir.to_path_buf();
                std::thread::spawn(move || {
                    let _ = handle_connection(stream, &out_dir);
                });
            }
            Err(_) => continue,
        }
    }
    Ok(())
}

fn handle_connection(mut stream: TcpStream, out_dir: &Path) -> std::io::Result<()> {
    // A stalled client must not hold its thread forever; the preview server is
    // loopback-only and local requests are immediate.
    stream.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 {
            break;
        }
        if header == "\r\n" || header == "\n" {
            break;
        }
    }
    let target = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .to_string();
    let response = response_for(out_dir, &target);
    stream.write_all(&response)?;
    stream.flush()
}

/// Build the raw HTTP response for a request target. Mirrors the TS fetch
/// handler: `/` → `/index.html`, trailing `/` → append `index.html`, then
/// `outDir/<path>` else `outDir/<path>/index.html`, else 404.
fn response_for(out_dir: &Path, target: &str) -> Vec<u8> {
    match resolve_file(out_dir, target) {
        Some(path) => match std::fs::read(&path) {
            Ok(body) => http_response(200, "OK", content_type(&path), &body),
            Err(_) => http_response(404, "Not Found", "text/plain; charset=utf-8", b"not found"),
        },
        None => http_response(404, "Not Found", "text/plain; charset=utf-8", b"not found"),
    }
}

/// Resolve a request target to a file under `out_dir`, or `None` for a 404.
pub fn resolve_file(out_dir: &Path, target: &str) -> Option<PathBuf> {
    let without_query = target.split(['?', '#']).next().unwrap_or(target);
    let mapped = if without_query == "/" {
        "/index.html".to_string()
    } else if without_query.ends_with('/') {
        format!("{without_query}index.html")
    } else {
        without_query.to_string()
    };
    let decoded = percent_decode(mapped.trim_start_matches('/'));
    let candidate = safe_join(out_dir, &decoded)?;
    if candidate.is_file() {
        return Some(candidate);
    }
    let index = safe_join(out_dir, &format!("{decoded}/index.html"))?;
    if index.is_file() {
        return Some(index);
    }
    None
}

/// Join `rel` onto `out_dir`, rejecting `..` so the preview cannot escape.
fn safe_join(out_dir: &Path, rel: &str) -> Option<PathBuf> {
    let mut path = out_dir.to_path_buf();
    for component in rel.split('/') {
        if component.is_empty() || component == "." {
            continue;
        }
        if component == ".." {
            return None;
        }
        path.push(component);
    }
    Some(path)
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|ext| ext.to_str()) {
        Some("html") | Some("htm") => "text/html; charset=utf-8",
        Some("json") => "application/json",
        Some("png") => "image/png",
        Some("svg") => "image/svg+xml",
        Some("css") => "text/css; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn http_response(status: u16, reason: &str, content_type: &str, body: &[u8]) -> Vec<u8> {
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nContent-Type: {content_type}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let mut out = head.into_bytes();
    out.extend_from_slice(body);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rig_nix::eval::{AgentMeta, LayerMeta};
    use std::io::Read;

    fn tmp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rig-card-serve-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn preview_catalog() -> Catalog {
        let mut layer = LayerMeta {
            name: "alpha".to_string(),
            description: "Alpha layer".to_string(),
            ..LayerMeta::default()
        };
        layer.depends = vec!["base".to_string()];
        let mut base = LayerMeta {
            name: "base".to_string(),
            description: "Base layer".to_string(),
            ..LayerMeta::default()
        };
        base.depends = Vec::new();

        let agent = AgentMeta {
            name: "bravo".to_string(),
            description: "Bravo agent".to_string(),
            compose_declared: vec!["base".to_string(), "alpha".to_string()],
            compose: vec!["base".to_string(), "alpha".to_string()],
            layers: [
                ("base".to_string(), base.clone()),
                ("alpha".to_string(), layer.clone()),
            ]
            .into_iter()
            .collect(),
            ..AgentMeta::default()
        };

        let mut catalog = Catalog::default();
        catalog.layers.insert("base".to_string(), base);
        catalog.layers.insert("alpha".to_string(), layer);
        catalog.agents.insert("bravo".to_string(), agent);
        catalog
    }

    #[test]
    fn writes_preview_cards_and_catalog() {
        let root = tmp("gen-root");
        let out_dir = tmp("gen-out");
        let catalog = generate_cards_from_catalog(
            &root,
            &out_dir,
            &preview_catalog(),
            DEFAULT_REPO,
            DEFAULT_TAG,
        )
        .unwrap();

        for file in [
            "layers/base/tags/latest/card.json",
            "layers/base/tags/latest/index.html",
            "layers/base/tags/latest/avatar.svg",
            "layers/alpha/tags/latest/card.json",
            "layers/alpha/tags/latest/avatar.svg",
            "agents/bravo/tags/latest/card.json",
            "agents/bravo/tags/latest/index.html",
            "agents/bravo/tags/latest/avatar.svg",
            "catalog.json",
            "index.html",
            "avatar.svg",
        ] {
            assert!(out_dir.join(file).is_file(), "missing {file}");
        }

        let layer_card: serde_json::Value = serde_json::from_slice(
            &std::fs::read(out_dir.join("layers/alpha/tags/latest/card.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(layer_card["name"], "alpha");
        assert_eq!(
            layer_card["storePath"],
            "/nix/store/preview-kit-layer-alpha-root"
        );
        assert_eq!(layer_card["sizeBytes"], LAYER_PREVIEW_SIZE);
        assert_eq!(layer_card["avatarUrl"], "avatar.svg");
        assert_eq!(
            layer_card["layers"][0]["cardUrl"],
            "../../../../layers/base/tags/latest"
        );

        let agent_card: serde_json::Value = serde_json::from_slice(
            &std::fs::read(out_dir.join("agents/bravo/tags/latest/card.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            agent_card["storePath"],
            "/nix/store/preview-kit-agent-bravo-root"
        );
        assert_eq!(agent_card["sizeBytes"], AGENT_PREVIEW_SIZE);

        assert_eq!(catalog.repo, DEFAULT_REPO);
        assert_eq!(catalog.layers.len(), 2);
        assert_eq!(catalog.agents.len(), 1);
        let alpha = catalog
            .layers
            .iter()
            .find(|entry| entry.name == "alpha")
            .unwrap();
        assert_eq!(alpha.avatar_url, "layers/alpha/tags/latest/avatar.svg");
        assert_eq!(
            catalog.agents[0].avatar_url,
            "agents/bravo/tags/latest/avatar.svg"
        );

        let written: serde_json::Value =
            serde_json::from_slice(&std::fs::read(out_dir.join("catalog.json")).unwrap()).unwrap();
        assert_eq!(written["repo"], DEFAULT_REPO);
        assert_eq!(written["layers"].as_array().unwrap().len(), 2);

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&out_dir);
    }

    #[test]
    fn preview_keeps_a_spec_avatar_url() {
        // `publish` writes the spec avatar URL into the card, so the preview and
        // the catalog entry must name it too instead of the generated file.
        let root = tmp("spec-avatar-root");
        let out_dir = tmp("spec-avatar-out");
        let mut catalog = preview_catalog();
        let spec = "https://agency.slopkit.dev/avatars/bravo.png".to_string();
        catalog.agents.get_mut("bravo").unwrap().avatar = Some(spec.clone());

        let generated =
            generate_cards_from_catalog(&root, &out_dir, &catalog, DEFAULT_REPO, DEFAULT_TAG)
                .unwrap();

        let card: serde_json::Value = serde_json::from_slice(
            &std::fs::read(out_dir.join("agents/bravo/tags/latest/card.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(card["avatarUrl"], spec);
        assert_eq!(generated.agents[0].avatar_url, spec);

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&out_dir);
    }

    #[test]
    fn resolve_file_applies_ts_path_mapping() {
        let out_dir = tmp("resolve");
        write_file(&out_dir.join("index.html"), b"home").unwrap();
        write_file(&out_dir.join("layers/base/tags/latest/index.html"), b"card").unwrap();
        write_file(&out_dir.join("layers/base/tags/latest/card.json"), b"{}").unwrap();

        assert_eq!(
            resolve_file(&out_dir, "/").unwrap(),
            out_dir.join("index.html")
        );
        assert_eq!(
            resolve_file(&out_dir, "/layers/base/tags/latest/").unwrap(),
            out_dir.join("layers/base/tags/latest/index.html")
        );
        assert_eq!(
            resolve_file(&out_dir, "/layers/base/tags/latest/card.json?x=1").unwrap(),
            out_dir.join("layers/base/tags/latest/card.json")
        );
        assert_eq!(
            resolve_file(&out_dir, "/layers/base/tags/latest").unwrap(),
            out_dir.join("layers/base/tags/latest/index.html")
        );
        assert!(resolve_file(&out_dir, "/nope").is_none());
        assert!(resolve_file(&out_dir, "/../secret").is_none());

        let _ = std::fs::remove_dir_all(&out_dir);
    }

    #[test]
    fn resolve_file_decodes_before_it_splits() {
        let out_dir = tmp("resolve-encoded");
        write_file(&out_dir.join("layers/base/latest/card.json"), b"{}").unwrap();
        write_file(&out_dir.join("plus+name.txt"), b"plus").unwrap();

        // An encoded separator is a separator by the time `safe_join` sees it.
        assert_eq!(
            resolve_file(&out_dir, "/layers/base%2flatest/card.json").unwrap(),
            out_dir.join("layers/base/latest/card.json")
        );
        // So an encoded traversal is refused, not read as one flat filename.
        assert!(resolve_file(&out_dir, "/%2e%2e%2fsecret").is_none());
        assert!(resolve_file(&out_dir, "/layers/%2E%2E/card.json").is_none());
        // A `+` in a filename is a `+`, never a space.
        assert_eq!(
            resolve_file(&out_dir, "/plus+name.txt").unwrap(),
            out_dir.join("plus+name.txt")
        );

        let _ = std::fs::remove_dir_all(&out_dir);
    }

    fn http_get(port: u16, target: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let request =
            format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    }

    #[test]
    fn server_returns_200_for_known_and_404_for_unknown() {
        let out_dir = tmp("http");
        write_file(&out_dir.join("index.html"), b"home").unwrap();
        write_file(&out_dir.join("layers/base/tags/latest/card.json"), b"{}").unwrap();

        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let dir = out_dir.clone();
        std::thread::spawn(move || {
            let _ = serve_listener(listener, &dir);
        });

        let ok = http_get(port, "/layers/base/tags/latest/card.json");
        assert!(ok.starts_with("HTTP/1.1 200 OK"), "got: {ok:?}");
        assert!(ok.contains("application/json"), "got: {ok:?}");

        let home = http_get(port, "/");
        assert!(home.starts_with("HTTP/1.1 200 OK"), "got: {home:?}");
        assert!(home.ends_with("home"), "got: {home:?}");

        let missing = http_get(port, "/does-not-exist");
        assert!(
            missing.starts_with("HTTP/1.1 404 Not Found"),
            "got: {missing:?}"
        );

        let _ = std::fs::remove_dir_all(&out_dir);
    }
}
