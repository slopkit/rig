//! `nix path-info --json --recursive`: the NAR hash, NAR size and references
//! of every path in a closure, which an OCI image records per layer.
//!
//! Lix and Nix before 2.19 print an array of objects with a `path` field; Nix
//! 2.19 and later print an object keyed by path. Both read the same.

use std::path::Path;

use serde_json::Value;

use crate::command;
use crate::process::failure_detail;
use crate::Error;

/// One valid store path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathInfo {
    pub path: String,
    /// SRI (`sha256-…=`), whichever form nix printed, so the same path
    /// annotates the same way under Nix and Lix.
    pub nar_hash: String,
    pub nar_size: u64,
    /// Full store paths, the path itself included when it refers to itself.
    pub references: Vec<String>,
}

pub fn closure_argv(nix: &Path, store: Option<&str>, paths: &[String]) -> Vec<String> {
    let mut argv = command::local_prefix(nix);
    argv.push("path-info".into());
    if let Some(store) = store {
        argv.push("--store".into());
        argv.push(store.into());
    }
    argv.push("--json".into());
    argv.push("--recursive".into());
    argv.extend(paths.iter().cloned());
    argv
}

/// Parse either output shape, sorted by path.
pub fn parse(stdout: &[u8]) -> Result<Vec<PathInfo>, Error> {
    let value: Value = serde_json::from_slice(stdout)
        .map_err(|e| Error::new(format!("nix path-info printed invalid JSON: {e}")))?;
    let entries: Vec<(String, Value)> = match value {
        Value::Array(items) => items
            .into_iter()
            .filter_map(|item| {
                let path = item.get("path")?.as_str()?.to_string();
                Some((path, item))
            })
            .collect(),
        Value::Object(map) => map.into_iter().collect(),
        _ => return Err(Error::new("nix path-info printed neither a list nor a map")),
    };
    let mut infos = Vec::with_capacity(entries.len());
    for (path, item) in entries {
        if item.is_null() || item.get("valid").and_then(Value::as_bool) == Some(false) {
            return Err(Error::new(format!("{path} is not valid in the store")));
        }
        let nar_hash = item
            .get("narHash")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::new(format!("nix path-info gave {path} no narHash")))?;
        let nar_hash = crate::hash::normalize_sri(nar_hash)?;
        let nar_size = item
            .get("narSize")
            .and_then(Value::as_u64)
            .ok_or_else(|| Error::new(format!("nix path-info gave {path} no narSize")))?;
        let mut references: Vec<String> = item
            .get("references")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|reference| {
                if reference.starts_with('/') {
                    reference.to_string()
                } else {
                    format!("/nix/store/{reference}")
                }
            })
            .collect();
        references.sort();
        infos.push(PathInfo {
            path,
            nar_hash,
            nar_size,
            references,
        });
    }
    infos.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(infos)
}

/// The closure of `paths` in the default store, or in `store` (a `--store`
/// URI or a chroot store directory).
pub fn closure(paths: &[String], store: Option<&str>) -> Result<Vec<PathInfo>, Error> {
    crate::store_path::check_all(paths)?;
    let nix = crate::bin::resolve_nix()?;
    let argv = closure_argv(&nix, store, paths);
    let output = command::run(&argv, &command::cache_dir(), None)?;
    if !output.status.success() {
        return Err(Error::new(format!(
            "nix path-info failed: {}",
            failure_detail(&output)
        )));
    }
    parse(&output.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_shape_parses() {
        let out = br#"[{"path":"/nix/store/b-bash","narHash":"sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=","narSize":10,"references":["/nix/store/g-glibc","/nix/store/b-bash"]},
                       {"path":"/nix/store/g-glibc","narHash":"sha256:0mdqa9w1p6cmli6976v4wi0sw9r4p5prkj7lzfd1877wk11c9c73","narSize":5,"references":[]}]"#;
        let infos = parse(out).unwrap();
        assert_eq!(infos[0].path, "/nix/store/b-bash");
        assert_eq!(
            infos[0].references,
            ["/nix/store/b-bash", "/nix/store/g-glibc"]
        );
        assert_eq!(infos[1].nar_size, 5);
        assert_eq!(
            infos[1].nar_hash, infos[0].nar_hash,
            "a nix32 hash reads as the same SRI"
        );
    }

    #[test]
    fn the_map_shape_parses_and_sorts() {
        let out = br#"{"/nix/store/z-z":{"narHash":"sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=","narSize":1,"references":["a-a"]},
                       "/nix/store/a-a":{"narHash":"sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=","narSize":2,"references":[]}}"#;
        let infos = parse(out).unwrap();
        assert_eq!(infos[0].path, "/nix/store/a-a");
        assert_eq!(infos[1].references, ["/nix/store/a-a"]);
    }

    #[test]
    fn an_invalid_path_is_an_error() {
        assert!(parse(br#"{"/nix/store/a-a":null}"#).is_err());
        assert!(parse(br#"[{"path":"/nix/store/a-a","valid":false}]"#).is_err());
    }

    #[test]
    fn the_argv_names_the_store() {
        let argv = closure_argv(
            Path::new("nix"),
            Some("/data/store"),
            &["/nix/store/a-a".into()],
        );
        assert!(argv.windows(2).any(|w| w == ["--store", "/data/store"]));
        assert!(argv.contains(&"--recursive".to_string()));
    }
}
