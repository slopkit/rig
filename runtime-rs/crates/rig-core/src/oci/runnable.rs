//! A second manifest that `docker run`, `podman run` and Kubernetes start.
//!
//! Docker caps an image at about 125 layers, so the closure is grouped the way
//! nix2container and `dockerTools` do it: the most popular store paths (those
//! the most other paths depend on) keep their own layer — the very blobs the
//! rig manifest uses, so they are stored once — and the rest share one. Two
//! small layers make the closure a root filesystem: links from `/bin`, `/usr`,
//! … into the session root, and a writable copy of the agent's home with
//! `copies.json` applied, as session create does. The entrypoint is the
//! agent's work service.
//!
//! What the rig runtime adds and a container lacks — sandbox enforcement,
//! secrets resolution, session records, transcripts, triggers, suspend — is
//! the runtime's, not the image's.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::core::error::RigError;
use crate::oci::image::{store_path_source, BlobStore, ImageConfig};
use crate::oci::layer::{encode_layer, store_path_base, EncodedLayer, Modes, LAYER_MEDIA_TYPE};
use crate::oci::manifest::{
    canonical_json, Descriptor, ImageManifest, Platform, StorePathInfo, ANNOTATION_TITLE,
    MANIFEST_MEDIA_TYPE,
};

pub const IMAGE_CONFIG_MEDIA_TYPE: &str = "application/vnd.oci.image.config.v1+json";
/// Docker's limit is ~125; stay well under it.
pub const MAX_LAYERS: usize = 100;
/// Layers that are not single store paths: the group, the links, the home.
const EXTRA_LAYERS: usize = 3;
pub const HOME: &str = "/home/agent";

/// Store paths ranked by popularity: how many closure members depend on
/// each, itself included. Ties break by path, so the ranking is stable.
pub fn rank_by_popularity(closure: &[StorePathInfo]) -> Vec<usize> {
    let index: HashMap<&str, usize> = closure
        .iter()
        .enumerate()
        .map(|(i, info)| (info.store_path.as_str(), i))
        .collect();
    let mut popularity = vec![0usize; closure.len()];
    for start in 0..closure.len() {
        // Everything `start` reaches, `start` included, gains one.
        let mut seen = BTreeSet::new();
        let mut stack = vec![start];
        while let Some(at) = stack.pop() {
            if !seen.insert(at) {
                continue;
            }
            for reference in &closure[at].references {
                if let Some(&next) = index.get(reference.as_str()) {
                    stack.push(next);
                }
            }
        }
        for reached in seen {
            popularity[reached] += 1;
        }
    }
    let mut order: Vec<usize> = (0..closure.len()).collect();
    order.sort_by(|&a, &b| {
        popularity[b]
            .cmp(&popularity[a])
            .then_with(|| closure[a].store_path.cmp(&closure[b].store_path))
    });
    order
}

/// Split the ranking into paths with their own layer and the rest.
pub fn group(closure: &[StorePathInfo], max_layers: usize) -> (Vec<usize>, Vec<usize>) {
    let ranked = rank_by_popularity(closure);
    let singles = max_layers.saturating_sub(EXTRA_LAYERS).min(ranked.len());
    let (own, shared) = ranked.split_at(singles);
    let mut shared = shared.to_vec();
    shared.sort_by(|&a, &b| closure[a].store_path.cmp(&closure[b].store_path));
    (own.to_vec(), shared)
}

/// Build the runnable manifest for `config` (an agent with a root and a
/// home) and write its blobs. Returns the manifest.
pub fn build_runnable(
    blobs: &BlobStore,
    config: &ImageConfig,
    closure: &[StorePathInfo],
    real_root: Option<&Path>,
    rig_digest: &str,
) -> Result<ImageManifest, RigError> {
    let platform = Platform::from_nix_system(&config.system)
        .filter(|p| p.os == "linux")
        .ok_or_else(|| {
            RigError::new(format!(
                "a runnable image needs a Linux system, not {}",
                config.system
            ))
        })?;
    let (Some(root), Some(home)) = (&config.store_path, &config.materialize_store_path) else {
        return Err(RigError::new(
            "a runnable image needs an agent with a session root and a home",
        ));
    };
    let io_err = |what: &str, e: io::Error| RigError::new(format!("cannot encode {what}: {e}"));
    let source = |path: &str| store_path_source(real_root, path);

    let (own, shared) = group(closure, MAX_LAYERS);
    let mut layers: Vec<EncodedLayer> = Vec::new();
    for &i in &own {
        let info = &closure[i];
        layers.push(
            blobs
                .layer(&info.store_path, &source(&info.store_path))
                .map_err(|e| io_err(&info.store_path, e))?,
        );
    }
    if !shared.is_empty() {
        let names: Vec<String> = shared
            .iter()
            .map(|&i| closure[i].store_path.clone())
            .collect();
        let label = format!("group-{}", store_path_base(&names[0]).unwrap_or("paths"));
        let encoded = blobs
            .keyed_layer(&label, &format!("group\n{}", names.join("\n")), |out| {
                encode_layer(out, |tree| {
                    tree.store_parents()?;
                    for path in &names {
                        let base = store_path_base(path)?;
                        tree.tree(
                            &source(path),
                            format!("nix/store/{base}").as_bytes(),
                            Modes::Store,
                        )?;
                    }
                    Ok(())
                })
            })
            .map_err(|e| io_err("the grouped layer", e))?;
        layers.push(encoded);
    }
    layers.push(
        blobs
            .keyed_layer("links", &format!("links\n{root}"), |out| {
                encode_layer(out, |tree| root_links(tree, root, &source(root)))
            })
            .map_err(|e| io_err("the root links", e))?,
    );
    let home_source = source(home);
    let copies = read_copies(&home_source)?;
    layers.push(
        blobs
            .keyed_layer("home", &format!("home\n{home}"), |out| {
                encode_layer(out, |tree| {
                    tree.dir(b"home", 0o755)?;
                    let mut replace = |rel: &[u8], _: &Path| -> io::Result<Option<PathBuf>> {
                        Ok(copies
                            .get(&String::from_utf8_lossy(rel).into_owned())
                            .map(|store_path| source(store_path)))
                    };
                    tree.tree_with(&home_source, b"home/agent", Modes::Writable, &mut replace)?;
                    if !home_source.join("workdir").exists() {
                        tree.dir(b"home/agent/workdir", 0o755)?;
                    }
                    Ok(())
                })
            })
            .map_err(|e| io_err("the home", e))?,
    );

    let process = harness_process(&home_source)?;
    let mut env: BTreeMap<String, String> = process.env;
    env.insert("HOME".into(), HOME.into());
    env.insert("USER".into(), "agent".into());
    let mut path = vec![format!("{HOME}/bin")];
    path.extend(runtime_path(&home_source));
    path.extend(["/bin".to_string(), "/usr/bin".to_string()]);
    env.entry("PATH".into()).or_insert_with(|| path.join(":"));
    let image_config = json!({
        "architecture": platform.architecture,
        "os": platform.os,
        "config": {
            "Entrypoint": process.command,
            "Env": env.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>(),
            "WorkingDir": format!("{HOME}/workdir"),
            "Labels": { "org.slopkit.rig.image": rig_digest, "org.slopkit.rig.name": config.name },
        },
        "rootfs": {
            "type": "layers",
            "diff_ids": layers.iter().map(|l| l.diff_id.clone()).collect::<Vec<_>>(),
        },
    });
    let config_descriptor = blobs
        .put(IMAGE_CONFIG_MEDIA_TYPE, &canonical_json(&image_config))
        .map_err(|e| io_err("the runnable config", e))?;
    let mut annotations = BTreeMap::new();
    annotations.insert(ANNOTATION_TITLE.to_string(), config.name.clone());
    // Built by hand: layer order is the `diff_ids` order, never re-sorted.
    let manifest = ImageManifest {
        schema_version: 2,
        media_type: MANIFEST_MEDIA_TYPE.to_string(),
        artifact_type: None,
        config: config_descriptor,
        layers: layers
            .into_iter()
            .map(|layer| Descriptor {
                media_type: LAYER_MEDIA_TYPE.to_string(),
                digest: layer.digest,
                size: layer.size,
                artifact_type: None,
                platform: None,
                annotations: BTreeMap::new(),
            })
            .collect(),
        subject: None,
        annotations,
    };
    blobs
        .put(&manifest.media_type, &manifest.to_bytes())
        .map_err(|e| io_err("the runnable manifest", e))?;
    Ok(manifest)
}

/// `/<entry>` → `/nix/store/<root>/<entry>` for each top-level entry of the
/// session root, plus `/tmp`, and `/etc/passwd` when the root has no `etc`.
fn root_links(tree: &mut crate::oci::layer::TreeWriter, root: &str, real: &Path) -> io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(real)?
        .map(|entry| entry.map(|e| e.file_name()))
        .collect::<io::Result<_>>()?;
    entries.sort_by(|a, b| a.as_encoded_bytes().cmp(b.as_encoded_bytes()));
    let mut has_etc = false;
    for name in &entries {
        let bytes = name.as_encoded_bytes();
        if matches!(bytes, b"tmp" | b"home" | b"nix" | b"proc" | b"sys" | b"dev") {
            continue;
        }
        has_etc |= bytes == b"etc";
        let mut target = root.as_bytes().to_vec();
        target.push(b'/');
        target.extend_from_slice(bytes);
        tree.symlink(bytes, &target)?;
    }
    if !has_etc {
        tree.dir(b"etc", 0o755)?;
        tree.file(b"etc/group", 0o644, b"root:x:0:\nnogroup:x:65534:\n")?;
        tree.file(
            b"etc/passwd",
            0o644,
            format!("root:x:0:0:agent:{HOME}:/bin/bash\nnobody:x:65534:65534:nobody:/var/empty:/bin/false\n").as_bytes(),
        )?;
    }
    tree.dir(b"tmp", 0o1777)
}

/// `copies.json`: home-relative dest → store path.
fn read_copies(home: &Path) -> Result<HashMap<String, String>, RigError> {
    let Ok(text) = fs::read_to_string(home.join("copies.json")) else {
        return Ok(HashMap::new());
    };
    let parsed: BTreeMap<String, Value> = serde_json::from_str(&text)
        .map_err(|e| RigError::new(format!("copies.json is invalid: {e}")))?;
    Ok(parsed
        .into_iter()
        .filter_map(|(dest, store)| {
            Some((
                dest.trim_matches('/').to_string(),
                store.as_str()?.to_string(),
            ))
        })
        .collect())
}

fn runtime_path(home: &Path) -> Vec<String> {
    fs::read_to_string(home.join("runtime.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|v| v.get("path").and_then(Value::as_str).map(str::to_string))
        .map(|path| path.split(':').map(str::to_string).collect())
        .unwrap_or_default()
}

/// What the container runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessProcess {
    pub command: Vec<String>,
    pub env: BTreeMap<String, String>,
}

/// The agent's work service from `services.json` (the first by name that
/// takes work), with `./` paths resolved against the home as the runtime
/// does; a login shell when the agent declares none.
pub fn harness_process(home: &Path) -> Result<HarnessProcess, RigError> {
    let shell = HarnessProcess {
        command: vec!["/bin/bash".into(), "-l".into()],
        env: BTreeMap::new(),
    };
    let Ok(text) = fs::read_to_string(home.join("services.json")) else {
        return Ok(shell);
    };
    let parsed: Value = serde_json::from_str(&text)
        .map_err(|e| RigError::new(format!("services.json is invalid: {e}")))?;
    let Some(services) = parsed.get("services").and_then(Value::as_object) else {
        return Ok(shell);
    };
    let mut names: Vec<&String> = services.keys().collect();
    names.sort();
    for name in names {
        let service = &services[name];
        if service.get("work").is_none() {
            continue;
        }
        let command: Vec<String> = service
            .get("command")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|arg| match arg.strip_prefix("./") {
                Some(rest) => format!("{HOME}/{rest}"),
                None => arg.to_string(),
            })
            .collect();
        if command.is_empty() {
            continue;
        }
        let env = service
            .get("env")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
            .collect();
        return Ok(HarnessProcess { command, env });
    }
    Ok(shell)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(path: &str, refs: &[&str]) -> StorePathInfo {
        StorePathInfo {
            store_path: format!("/nix/store/{path}"),
            nar_hash: String::new(),
            nar_size: 0,
            references: refs.iter().map(|r| format!("/nix/store/{r}")).collect(),
        }
    }

    #[test]
    fn the_most_depended_on_paths_rank_first() {
        let closure = vec![
            info("a-app", &["g-glibc", "b-bash"]),
            info("b-bash", &["g-glibc"]),
            info("g-glibc", &[]),
            info("z-tool", &["g-glibc"]),
        ];
        let ranked: Vec<&str> = rank_by_popularity(&closure)
            .into_iter()
            .map(|i| closure[i].store_path.as_str())
            .collect();
        assert_eq!(ranked[0], "/nix/store/g-glibc");
        assert_eq!(ranked[1], "/nix/store/b-bash");
        let (own, shared) = group(&closure, EXTRA_LAYERS + 2);
        assert_eq!(own.len(), 2);
        assert_eq!(shared.len(), 2);
        let (own, shared) = group(&closure, MAX_LAYERS);
        assert_eq!((own.len(), shared.len()), (4, 0));
    }

    #[test]
    fn the_work_service_is_the_entrypoint() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            harness_process(dir.path()).unwrap().command,
            ["/bin/bash", "-l"]
        );
        fs::write(
            dir.path().join("services.json"),
            r#"{"services":{"mcp":{"command":["x"]},"opencode":{"command":["bash","./harness/opencode/acp.sh"],"env":{"OPENCODE_ACP_LISTEN":"127.0.0.1:4096"},"work":{"kind":"acp"}}}}"#,
        )
        .unwrap();
        let process = harness_process(dir.path()).unwrap();
        assert_eq!(
            process.command,
            ["bash", "/home/agent/harness/opencode/acp.sh"]
        );
        assert_eq!(process.env["OPENCODE_ACP_LISTEN"], "127.0.0.1:4096");
    }

    /// Unpack a layer blob into `(name, kind, link target or contents)`.
    fn entries(blobs: &BlobStore, digest: &str) -> Vec<(String, char, String)> {
        let bytes = blobs.read(digest).unwrap();
        let tar = zstd::decode_all(&bytes[..]).unwrap();
        let mut archive = tar::Archive::new(&tar[..]);
        archive
            .entries()
            .unwrap()
            .map(|e| {
                let mut e = e.unwrap();
                let name = String::from_utf8_lossy(&e.path_bytes()).into_owned();
                let kind = e.header().entry_type();
                let detail = if kind.is_symlink() {
                    String::from_utf8_lossy(&e.link_name_bytes().unwrap()).into_owned()
                } else {
                    let mut text = String::new();
                    let _ = io::Read::read_to_string(&mut e, &mut text);
                    text
                };
                let kind = if kind.is_dir() {
                    'd'
                } else if kind.is_symlink() {
                    'l'
                } else {
                    'f'
                };
                (name, kind, detail)
            })
            .collect()
    }

    #[test]
    fn a_runnable_image_is_a_root_filesystem_with_the_home_applied() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store");
        let path = |base: &str| format!("/nix/store/{base}");
        let real = |base: &str| store.join("nix/store").join(base);
        let root = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-root";
        let home = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-home";
        let plugin = "cccccccccccccccccccccccccccccccc-plugin";
        fs::create_dir_all(real(root).join("bin")).unwrap();
        fs::write(real(root).join("bin/bash"), b"#!bash").unwrap();
        fs::create_dir_all(real(plugin)).unwrap();
        fs::write(real(plugin).join("index.js"), b"plugin").unwrap();
        fs::create_dir_all(real(home).join(".config/opencode")).unwrap();
        fs::write(
            real(home).join("copies.json"),
            format!(r#"{{".config/opencode/node_modules":"{}"}}"#, path(plugin)),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            path(plugin),
            real(home).join(".config/opencode/node_modules"),
        )
        .unwrap();
        let closure = vec![info(root, &[]), info(home, &[plugin]), info(plugin, &[])];
        let config = ImageConfig {
            kind: "agent".into(),
            name: "demo".into(),
            system: "x86_64-linux".into(),
            store_path: Some(path(root)),
            materialize_store_path: Some(path(home)),
        };
        let blobs = BlobStore::new(dir.path().join("blobs"));
        let manifest =
            build_runnable(&blobs, &config, &closure, Some(&store), "sha256:rig").unwrap();
        // Three single paths, then links and home (no group: under the cap).
        assert_eq!(manifest.layers.len(), 5);
        let image_config: Value =
            serde_json::from_slice(&blobs.read(&manifest.config.digest).unwrap()).unwrap();
        assert_eq!(
            image_config["rootfs"]["diff_ids"].as_array().unwrap().len(),
            manifest.layers.len(),
            "one diff_id per layer, in order"
        );
        assert_eq!(
            image_config["config"]["Entrypoint"],
            json!(["/bin/bash", "-l"])
        );
        assert_eq!(
            image_config["config"]["Labels"]["org.slopkit.rig.image"],
            "sha256:rig"
        );

        let links = entries(&blobs, &manifest.layers[3].digest);
        assert!(
            links.contains(&("bin".into(), 'l', format!("{}/bin", path(root)))),
            "{links:?}"
        );
        assert!(links.iter().any(|(n, _, _)| n == "etc/passwd"), "{links:?}");
        assert!(links.iter().any(|(n, k, _)| n == "tmp/" && *k == 'd'));

        let home_entries = entries(&blobs, &manifest.layers[4].digest);
        assert!(
            home_entries.contains(&(
                "home/agent/.config/opencode/node_modules/index.js".into(),
                'f',
                "plugin".into()
            )),
            "copies.json dests are real, writable copies: {home_entries:?}"
        );
        assert!(home_entries
            .iter()
            .any(|(n, _, _)| n == "home/agent/workdir/"));
    }
}
