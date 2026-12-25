//! `rig repo remove <name|image>` and `rig repo prune`.

use std::path::Path;

use crate::core::output::Output;
use crate::registry::prune::prune_repo;
use crate::registry::publish::{
    load_catalog, remove_repo_artifact, resolve_repo_remove_target, s3_client_for_repo,
    S3CatalogFetch, DEFAULT_REPOSITORY,
};
use rig_core::session::secrets_s3::load_s3_credentials;

pub fn run(root: &Path, target: &str, repo: Option<&str>, dry_run: bool, out: &Output) -> i32 {
    let default_repo = repo.unwrap_or(DEFAULT_REPOSITORY);
    let creds = match load_s3_credentials(root) {
        Ok(creds) => creds,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };
    let default_client = match s3_client_for_repo(default_repo, creds.clone()) {
        Ok(client) => client,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };
    let default_catalog = match load_catalog(
        default_repo,
        &S3CatalogFetch {
            client: &default_client,
        },
    ) {
        Ok(catalog) => catalog,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };
    let resolved = match resolve_repo_remove_target(target, default_repo, &default_catalog) {
        Ok(resolved) => resolved,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };

    let same_repo = resolved.repo == default_repo;
    let client = if same_repo {
        default_client
    } else {
        match s3_client_for_repo(&resolved.repo, creds) {
            Ok(client) => client,
            Err(err) => {
                out.error(&err);
                return 1;
            }
        }
    };
    let catalog = if same_repo {
        default_catalog
    } else {
        match load_catalog(&resolved.repo, &S3CatalogFetch { client: &client }) {
            Ok(catalog) => catalog,
            Err(err) => {
                out.error(&err);
                return 1;
            }
        }
    };

    match remove_repo_artifact(
        root,
        &client,
        &resolved.repo,
        resolved.kind,
        &resolved.name,
        dry_run,
        catalog,
    ) {
        Ok(result) => {
            out.human(&format!(
                "{} {} {} from {}",
                if result.dry_run {
                    "would remove"
                } else {
                    "removed"
                },
                result.kind.as_str(),
                result.name,
                result.repo
            ));
            if !result.catalog_entry_removed {
                out.human("  (no catalog entry found — deleted card objects only)");
            }
            0
        }
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

pub fn prune(root: &Path, repo: Option<&str>, dry_run: bool, out: &Output) -> i32 {
    let repo = repo.unwrap_or(DEFAULT_REPOSITORY);
    let result = load_s3_credentials(root)
        .and_then(|creds| s3_client_for_repo(repo, creds))
        .and_then(|client| {
            let catalog = load_catalog(repo, &S3CatalogFetch { client: &client })?;
            prune_repo(root, &client, catalog, dry_run)
        });
    match result {
        Ok(result) => {
            let verb = if result.dry_run {
                "would drop"
            } else {
                "dropped"
            };
            out.human(&format!(
                "{verb} {} of {} tags from {}; {} entries left the catalog; {} cards {}",
                result.dropped.len(),
                result.checked,
                result.repo,
                result.removed_entries.len(),
                result.cards_rewritten,
                if result.dry_run {
                    "to rewrite"
                } else {
                    "rewritten"
                },
            ));
            for (kind, name) in &result.removed_entries {
                out.human(&format!(
                    "  {verb} {}s/{name} (no tag has a card)",
                    kind.as_str()
                ));
            }
            0
        }
        Err(err) => {
            out.error(&err);
            1
        }
    }
}
