//! `rig pull <ref>`.
//!
//! An image ref resolves a published `card.json`, realizes the host closure
//! into `$RIG_DATA_DIR/store`, and records it in the pulled-image index. A
//! layer ref caches a flake ref (`flake-ref.json`).

use std::path::Path;
use std::time::Instant;

use crate::core::error::RigError;
use crate::core::output::Output;
use crate::core::paths::Paths;
use crate::registry::local_images::{open_rig_db, record_pulled_image, PulledImage};
use crate::registry::pull::{
    find_kit_config, is_image_pull_ref, layer_cache_dir, load_kit_config, pull_image, pull_layer,
    realize_pulled_image, KitConfig,
};
use rig_core::analytics::event::{AgentKind, AnalyticsErrorCategory, AnalyticsResult};
use rig_core::analytics::lifecycle::{self, PullCompleted};
use rig_core::analytics::sanitize::sanitize_agent_ref;
use rig_nix::system::host_nix_system;

pub fn run(root: &Path, reference: &str, out: &Output) -> i32 {
    let started = Instant::now();
    let config_path = find_kit_config(root).unwrap_or_else(|| root.join("rig.toml"));
    let cfg = match load_kit_config(&config_path) {
        Ok(cfg) => cfg,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };
    if is_image_pull_ref(reference, &cfg) {
        pull_published_image(reference, &cfg, out, started)
    } else {
        pull_flake_layer(reference, &cfg, out, started)
    }
}

fn pull_published_image(reference: &str, cfg: &KitConfig, out: &Output, started: Instant) -> i32 {
    let system = match host_nix_system() {
        Ok(system) => system,
        Err(err) => {
            let err = RigError::from(err);
            emit_failure(reference, AgentKind::Agent, &err, started);
            out.error(&err);
            return 1;
        }
    };
    let paths = Paths::from_env();
    let result = match pull_image(reference, cfg, system) {
        Ok(result) => result,
        Err(err) => {
            emit_failure(reference, AgentKind::Agent, &err, started);
            out.error(&err);
            return 1;
        }
    };
    if let Err(err) = realize_pulled_image(&result, &paths.data_dir().join("store")) {
        emit_failure(reference, AgentKind::Agent, &err, started);
        out.error(&err);
        return 1;
    }

    let mut db = match open_rig_db(paths.data_dir()) {
        Ok(db) => db,
        Err(err) => {
            emit_failure(reference, AgentKind::Agent, &err, started);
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
        emit_failure(reference, AgentKind::Agent, &err, started);
        out.error(&err);
        return 1;
    }

    emit_success(
        &result.image,
        image_kind(result.card.kind),
        Some(result.card.size_bytes),
        started,
    );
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

fn pull_flake_layer(reference: &str, cfg: &KitConfig, out: &Output, started: Instant) -> i32 {
    match pull_layer(reference, cfg, &layer_cache_dir()) {
        Ok(dest) => {
            emit_success(reference, AgentKind::Layer, None, started);
            out.human(&dest.to_string_lossy());
            0
        }
        Err(err) => {
            emit_failure(reference, AgentKind::Layer, &err, started);
            out.error(&err);
            1
        }
    }
}

/// Map the card's image kind onto the analytics kind.
fn image_kind(kind: crate::core::image_ref::ImageKind) -> AgentKind {
    match kind {
        crate::core::image_ref::ImageKind::Agent => AgentKind::Agent,
        crate::core::image_ref::ImageKind::Layer => AgentKind::Layer,
    }
}

fn emit_success(reference: &str, kind: AgentKind, bytes: Option<u64>, started: Instant) {
    let Some((name, tag)) = sanitize_agent_ref(reference) else {
        return;
    };
    lifecycle::record_pull(PullCompleted {
        name,
        kind,
        tag,
        result: AnalyticsResult::Success,
        bytes,
        error_category: AnalyticsErrorCategory::None,
        duration_ms: lifecycle::elapsed_ms(started),
    });
}

fn emit_failure(reference: &str, kind: AgentKind, err: &RigError, started: Instant) {
    let Some((name, tag)) = sanitize_agent_ref(reference) else {
        return;
    };
    lifecycle::record_pull(PullCompleted {
        name,
        kind,
        tag,
        result: AnalyticsResult::Failure,
        bytes: None,
        error_category: lifecycle::error_category_for(err),
        duration_ms: lifecycle::elapsed_ms(started),
    });
}
