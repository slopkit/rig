//! `rig pull <ref>`.
//!
//! An image ref resolves a published `card.json`, realizes the host closure
//! into `$RIG_DATA_DIR/store`, and records it in the pulled-image index. A
//! layer ref caches a flake ref (`flake-ref.json`).

use std::path::Path;

use crate::core::nix_system::host_nix_system;
use crate::core::output::Output;
use crate::core::paths::Paths;
use crate::registry::local_images::{open_rig_db, record_pulled_image, PulledImage};
use crate::registry::pull::{
    find_kit_config, is_image_pull_ref, layer_cache_dir, load_kit_config, pull_image, pull_layer,
    realize_pulled_image, KitConfig,
};

pub fn run(root: &Path, reference: &str, out: &Output) -> i32 {
    let config_path = find_kit_config(root).unwrap_or_else(|| root.join("rig.toml"));
    let cfg = match load_kit_config(&config_path) {
        Ok(cfg) => cfg,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };
    if is_image_pull_ref(reference, &cfg) {
        pull_published_image(reference, &cfg, out)
    } else {
        pull_flake_layer(reference, &cfg, out)
    }
}

fn pull_published_image(reference: &str, cfg: &KitConfig, out: &Output) -> i32 {
    let system = match host_nix_system() {
        Ok(system) => system,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };
    let paths = Paths::from_env();
    let result = match pull_image(reference, cfg, system) {
        Ok(result) => result,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };
    if let Err(err) = realize_pulled_image(&result, &paths.data_dir().join("store")) {
        out.error(&err);
        return 1;
    }

    let mut db = match open_rig_db(paths.data_dir()) {
        Ok(db) => db,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };
    if let Err(err) = record_pulled_image(
        &mut db,
        &PulledImage {
            image: result.image.clone(),
            card: result.card.clone(),
            store_path: result.store_path.clone(),
            materialize_store_path: result.materialize_store_path.clone(),
        },
    ) {
        out.error(&err);
        return 1;
    }

    match &result.store_path {
        Some(store_path) => out.human(&format!(
            "pulled {} storePath={} cache={}",
            result.image, store_path, result.cache_url
        )),
        None => out.human(&format!(
            "pulled {} (no session root) cache={}",
            result.image, result.cache_url
        )),
    }
    0
}

fn pull_flake_layer(reference: &str, cfg: &KitConfig, out: &Output) -> i32 {
    match pull_layer(reference, cfg, &layer_cache_dir()) {
        Ok(dest) => {
            out.human(&dest.to_string_lossy());
            0
        }
        Err(err) => {
            out.error(&err);
            1
        }
    }
}
