//! Nix backend: raw host/devenv sessions in a bubblewrap root.
//!
//! Ported from `runtime/src/backends/nix.ts`. Resolves the agent's materialize
//! tree and session root (from a registry image or the workspace catalog),
//! prepares the session home, and starts its services.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use rig_core::core::error::RigError;
use rig_core::core::image_ref::is_session_image_ref;
use rig_core::core::time::now_rfc3339_millis;
use rig_core::registry::local_images::{
    find_local_pull, open_rig_db, record_pulled_image, replacement_of_retired, PulledImage,
};
use rig_core::registry::pull::{
    load_user_repositories, local_pull_result, pull_image, realize_pulled_image,
    realized_if_present, resolve_image_name, verify_pinned_digest, KitConfig, PullPlan, PullPolicy,
    PullResult, RealizedImage,
};
use rig_core::registry::store_trust::{is_trusted_pull, TRUSTED_REGISTRIES_ENV};
use rig_nix::build::build_out_path;
use rig_nix::eval::{eval_agent_names, eval_catalog, eval_one_agent, AgentMeta, Catalog};
use rig_nix::system::host_nix_system;

use crate::backends::{ensure_suspendable, Backend, Capabilities, Fetch};
use crate::harness_runner::{context_env_from_context, session_secrets_for_root};
use crate::log::runtime_log;
use crate::sandbox::apply_sandbox_policy;
use crate::secret_guard::stop_secret_guard_socket;
use crate::session::{SessionRecord, SessionSpec, SessionStatus};
use crate::session_fs::{prepare_session_fs_deferred, PrepareInput, SessionFs};
use crate::session_logs::{session_log_store, LogAppend, LogCategory, ProcessChannel};
use crate::session_services::{
    session_has_agent_process, start_session_services, stop_session_services, StartServicesOpts,
};
use rig_core::session_wire::WorkdirSpec;

pub struct NixBackend {
    pub workspace_root: PathBuf,
    pub data_dir: PathBuf,
}

#[derive(Debug, Clone)]
pub struct ResolvedOutputs {
    pub materialize: String,
    pub root: String,
    pub avatar_url: Option<String>,
    /// This host's manifest digest, for an image whose card has one.
    pub digest: Option<String>,
}

enum AgentSource {
    Image(String),
    Catalog(String),
}

use crate::backends::Fetch as Registries;

/// A root runtime fetches an image as itself, on the pod network: a tenant's
/// ref naming any host would reach LAN, cluster and metadata addresses and
/// read the answer back in the error. So a tenant names only a registry the
/// operator trusts ([`TRUSTED_REGISTRIES_ENV`]); every candidate a bare name
/// expands to must be one, and an OCI ref never is. An image already in the
/// store still runs (the pull plans fall back to it).
fn untrusted_pull_refusal(reference: &str) -> Result<(), RigError> {
    let refused = || {
        RigError::new(format!(
            "{reference}: only the administrative token pulls from a registry outside {TRUSTED_REGISTRIES_ENV}"
        ))
    };
    if rig_core::oci::registry::is_oci_ref(reference) {
        return Err(refused());
    }
    let cfg = KitConfig {
        registries: BTreeMap::new(),
        repositories: load_user_repositories(),
    };
    let candidates = resolve_image_name(reference, &cfg, None)?;
    if candidates.is_empty() || candidates.iter().any(|c| !is_trusted_pull(&c.repo)) {
        return Err(refused());
    }
    Ok(())
}

fn session_agent_source(agent: &str, workspace_root: &Path) -> AgentSource {
    let trimmed = agent.trim();
    if is_session_image_ref(trimmed) {
        return AgentSource::Image(trimmed.to_string());
    }
    let authoring =
        workspace_root.join("flake.nix").exists() && workspace_root.join(".git").exists();
    if authoring {
        AgentSource::Catalog(trimmed.to_string())
    } else {
        AgentSource::Image(format!("{trimmed}:latest"))
    }
}

/// The workspace agent `name`, by its directory name, in any case. `alone`
/// evaluates one agent. When it does not answer, `names` tells whether the
/// agent is absent or written in another case. Whatever those leave open, a
/// broken agent above all, the whole `catalog` decides, and its error is the
/// one to show.
fn catalog_agent(
    name: &str,
    alone: impl Fn(&str) -> Result<AgentMeta, rig_nix::Error>,
    names: impl FnOnce() -> Result<BTreeMap<String, String>, rig_nix::Error>,
    catalog: impl FnOnce() -> Result<Catalog, rig_nix::Error>,
) -> Result<AgentMeta, RigError> {
    if let Ok(agent) = alone(name) {
        return Ok(agent);
    }
    let missing = || RigError::new(format!("agent '{name}' is not in the workspace catalog"));
    if let Some(names) = names().ok().filter(|names| !names.contains_key(name)) {
        let key = names.keys().find(|key| key.eq_ignore_ascii_case(name));
        if let Ok(agent) = alone(key.ok_or_else(missing)?) {
            return Ok(agent);
        }
    }
    let mut agents = catalog()?.agents;
    if let Some(agent) = agents.remove(name) {
        return Ok(agent);
    }
    agents
        .into_iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, agent)| agent)
        .ok_or_else(missing)
}

/// A root runtime evaluates and builds a catalog as root, with no sandbox and
/// no daemon: an impure flake reads any file (`path:/…` inputs land in the
/// store every session reads) and its builders run as root. So it never
/// builds one from under the data dir, where every tenant's sessions write
/// (workdirs, homes, overlays), whoever asks. The routes also refuse a
/// client workspace from any token but the administrative one.
fn catalog_build_refusal(workspace: &Path, data_dir: &Path) -> Result<(), RigError> {
    refuse_catalog_under(workspace, data_dir, crate::session_ns::runtime_is_root())
}

fn refuse_catalog_under(workspace: &Path, data_dir: &Path, root: bool) -> Result<(), RigError> {
    if !root {
        return Ok(());
    }
    let canonical =
        |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let (workspace, data_dir) = (canonical(workspace), canonical(data_dir));
    if workspace.starts_with(&data_dir) {
        return Err(RigError::new(format!(
            "a root runtime builds no catalog from {}: sessions write there",
            workspace.display()
        )));
    }
    Ok(())
}

/// A client-supplied workspace must be an absolute directory holding a flake;
/// anything else is refused rather than silently building the runtime's own.
fn workspace_dir(dir: &str) -> Result<PathBuf, RigError> {
    let path = PathBuf::from(dir);
    if !path.is_absolute() {
        return Err(RigError::new(format!(
            "workspace '{dir}' must be an absolute path"
        )));
    }
    if !path.join("flake.nix").is_file() {
        return Err(RigError::new(format!(
            "workspace '{dir}' has no flake.nix on the runtime host — a remote runtime cannot build a local catalog agent; publish it or run it on a local runtime"
        )));
    }
    Ok(path)
}

impl NixBackend {
    /// Resolve the agent's materialize tree and session root. Resolution shells
    /// out to `nix` and uses `block_on` internally, so it must run off the tokio
    /// workers: building a runtime inside a runtime panics. Run it on a blocking
    /// thread with an owned backend.
    async fn resolve_outputs(
        &self,
        agent: &str,
        workspace: Option<&str>,
        pull: Option<PullPolicy>,
        registries: Registries,
    ) -> Result<ResolvedOutputs, RigError> {
        let backend = NixBackend {
            workspace_root: match workspace {
                Some(dir) => workspace_dir(dir)?,
                None => self.workspace_root.clone(),
            },
            data_dir: self.data_dir.clone(),
        };
        let agent = agent.to_string();
        let client_workspace = workspace.is_some();
        tokio::task::spawn_blocking(move || {
            // A workspace the client named is authoring by definition, even
            // when it is a subdirectory of a git checkout.
            let source = if client_workspace && !is_session_image_ref(agent.trim()) {
                AgentSource::Catalog(agent.trim().to_string())
            } else {
                session_agent_source(&agent, &backend.workspace_root)
            };
            match source {
                AgentSource::Image(reference) if registries == Registries::StoreOnly => {
                    backend.resolve_image_outputs(&reference, Some(PullPolicy::Never), registries)
                }
                AgentSource::Image(reference) => {
                    backend.resolve_image_outputs(&reference, pull, registries)
                }
                AgentSource::Catalog(_) if registries == Registries::StoreOnly => Err(
                    RigError::new("an unauthenticated request builds no catalog agent"),
                ),
                AgentSource::Catalog(name) => {
                    catalog_build_refusal(&backend.workspace_root, &backend.data_dir)?;
                    backend.resolve_catalog_outputs(&name)
                }
            }
        })
        .await
        .map_err(|e| RigError::new(format!("session resolve task failed: {e}")))?
    }

    fn resolve_image_outputs(
        &self,
        reference: &str,
        pull: Option<PullPolicy>,
        registries: Registries,
    ) -> Result<ResolvedOutputs, RigError> {
        if !is_session_image_ref(reference) {
            return Err(RigError::new(format!("not an image ref: {reference}")));
        }
        let replacement = replacement_of_retired(&open_rig_db(&self.data_dir)?, reference)?;
        let reference = replacement.as_deref().unwrap_or(reference);
        let system = host_nix_system()?;
        let dest_store = self.data_dir.join("store");
        let pinned = reference.contains('#');
        let local = || -> Result<Option<(PullResult, RealizedImage)>, RigError> {
            let db = open_rig_db(&self.data_dir)?;
            let Some(found) = find_local_pull(&db, reference)? else {
                return Ok(None);
            };
            let pulled = local_pull_result(&found.image, found.card, system)?;
            if let Some((_, digest)) = reference.split_once('#') {
                verify_pinned_digest(&pulled.card, digest, system)?;
            }
            Ok(realized_if_present(&pulled, &dest_store).map(|realized| (pulled, realized)))
        };
        let (pulled, realized) = match PullPlan::for_ref(pull, pinned) {
            PullPlan::LocalOnly => local()?.ok_or_else(|| {
                RigError::new(format!(
                    "{reference} is not in this runtime's store and --pull never forbids fetching it"
                ))
            })?,
            PullPlan::LocalFirst => match local()? {
                Some(hit) => hit,
                None => self.pull_and_record(reference, system, registries)?,
            },
            PullPlan::RemoteOnly => self.pull_and_record(reference, system, registries)?,
            PullPlan::RemoteFirst => match self.pull_and_record(reference, system, registries) {
                Ok(hit) => hit,
                Err(err) => match local()? {
                    Some(hit) => {
                        runtime_log(format!(
                            "{reference}: registry unreachable ({}); running the local copy",
                            err.message
                        ));
                        hit
                    }
                    None => return Err(err),
                },
            },
        };
        Ok(ResolvedOutputs {
            materialize: realized.materialize.to_string_lossy().into_owned(),
            root: realized.root.to_string_lossy().into_owned(),
            avatar_url: Some(pulled.card.avatar_url.clone()).filter(|a| !a.is_empty()),
            digest: pulled.card.digest.clone(),
        })
    }

    /// Fetch the card and closure from the registry and record the pull.
    fn pull_and_record(
        &self,
        reference: &str,
        system: rig_nix::system::NixSystem,
        registries: Registries,
    ) -> Result<(PullResult, RealizedImage), RigError> {
        match registries {
            Registries::Any => {}
            Registries::Trusted => untrusted_pull_refusal(reference)?,
            Registries::StoreOnly => {
                return Err(RigError::new(format!(
                    "{reference} is not in this runtime's store"
                )))
            }
        }
        let started = std::time::Instant::now();
        if rig_core::oci::registry::is_oci_ref(reference) {
            let (pulled, realized, oci) = rig_core::oci::registry::pull_oci_and_record(
                reference,
                system.as_str(),
                &self.data_dir,
            )?;
            if !oci.copied.is_empty() {
                crate::analytics::record_run_pull(
                    &pulled.image,
                    pulled.card.kind,
                    None,
                    elapsed_ms(started),
                );
            }
            return Ok((pulled, realized));
        }
        let cfg = KitConfig {
            registries: BTreeMap::new(),
            repositories: load_user_repositories(),
        };
        let pulled = pull_image(reference, &cfg, system)?;
        if pulled.store_path.is_none() {
            return Err(RigError::new(format!(
                "card for {} has no storePath",
                pulled.image
            )));
        }
        let dest_store = self.data_dir.join("store");
        // Only a closure that is not in the store yet is a download; a start
        // that finds it present just refreshed the card.
        let fresh = realized_if_present(&pulled, &dest_store).is_none();
        let realized = realize_pulled_image(&pulled, &dest_store)?;
        if fresh {
            crate::analytics::record_run_pull(
                &pulled.image,
                pulled.card.kind,
                Some(pulled.card.size_bytes),
                elapsed_ms(started),
            );
        }
        let mut db = open_rig_db(&self.data_dir)?;
        record_pulled_image(
            &mut db,
            &PulledImage {
                image: pulled.image.clone(),
                card: pulled.card.clone(),
                store_path: pulled.store_path.clone(),
                materialize_store_path: pulled.materialize_store_path.clone(),
            },
        )?;
        Ok((pulled, realized))
    }

    fn resolve_catalog_outputs(&self, name: &str) -> Result<ResolvedOutputs, RigError> {
        let resolved = catalog_agent(
            name,
            |key| eval_one_agent(&self.workspace_root, key),
            || eval_agent_names(&self.workspace_root),
            || eval_catalog(&self.workspace_root),
        )?;
        let resolved_name = if resolved.name.is_empty() {
            name.to_string()
        } else {
            resolved.name.clone()
        };
        let installable = format!("{}#agents-{resolved_name}", self.workspace_root.display());
        let root_installable = format!(
            "{}#agents-{resolved_name}-root",
            self.workspace_root.display()
        );
        let materialize = build_out_path(&self.workspace_root, &installable)?;
        let root = build_out_path(&self.workspace_root, &root_installable)?;
        let avatar = resolved
            .avatar
            .clone()
            .unwrap_or_default()
            .trim()
            .to_string();
        Ok(ResolvedOutputs {
            materialize,
            root,
            avatar_url: (avatar.starts_with("http://") || avatar.starts_with("https://"))
                .then_some(avatar),
            digest: None,
        })
    }

    async fn start_runtime(&self, session: &SessionRecord) -> Result<(), RigError> {
        session.log_missing_secrets();
        // Its network before any of its processes: public addresses for the
        // operator's names, and the rules scoped to its image and tenant.
        crate::session_net::refresh_public_hosts(false).await;
        if let Some(root) = session
            .fs
            .as_ref()
            .and_then(|fs| crate::session_secrets::layer_root(session, Path::new(&fs.home_dir)))
        {
            let origin = crate::session_origin::LayerOrigin::of_root(
                &root,
                &session.agent,
                crate::session_secrets::tenants_of_session(session),
            );
            let id = session.id.clone();
            tokio::task::spawn_blocking(move || {
                crate::session_net::grant_session_rules(&id, &origin)
            })
            .await
            .map_err(|e| {
                RigError::new(format!("cannot open the session's network rules: {e}"))
            })??;
        }
        let secrets = match session.fs.as_ref() {
            Some(fs) => crate::session_secrets::layer_root(session, Path::new(&fs.home_dir))
                .map(|root| {
                    session_secrets_for_root(
                        &root,
                        &session.agent,
                        crate::session_secrets::tenants_of_session(session),
                    )
                })
                .unwrap_or_default(),
            None => Vec::new(),
        };
        // Layer secrets < token bag < create-time env (per-session secrets the
        // shared runtime env does not carry). File secrets are written into
        // the home here, at every start and resume, and are not env.
        let layered: BTreeMap<String, String> = match session.fs.as_ref() {
            Some(fs) => {
                let home = Path::new(&fs.home_dir);
                crate::session_secrets::write_secret_files(session, home);
                crate::session_secrets::session_secret_env(session, home)
                    .into_iter()
                    .collect()
            }
            None => {
                crate::harness_runner::withhold_runtime_secrets(&session.id, session.secret_env())
                    .into_iter()
                    .collect()
            }
        };
        // Hand the session its files (secret files were just written as the
        // runtime) before any of its processes starts as the session user.
        if let Some(fs) = session.fs.clone() {
            tokio::task::spawn_blocking(move || crate::session_ns::own_session_files(&fs))
                .await
                .map_err(|e| RigError::new(format!("cannot hand the session its files: {e}")))??;
        }
        // The evaluation runs as the session's user on a root runtime, so it
        // comes after the session holds its files.
        if let Some(fs) = session.fs.as_ref() {
            prepare_dev_env(&self.data_dir, &session.id, fs).await;
        }
        let mut service_env = layered;
        if let Some(fs) = session.fs.as_ref() {
            let home = Path::new(&fs.home_dir);
            let context = crate::session_context::read_session_context(home);
            for (key, value) in context_env_from_context(home, &context) {
                service_env.insert(key, value);
            }
        }
        let guest_workdir = session
            .fs
            .as_ref()
            .map(|fs| fs.guest_workdir().to_string())
            .unwrap_or_else(|| crate::bwrap::GUEST_WORKDIR.to_string());
        service_env.insert("CI_PROJECT_DIR".into(), guest_workdir);
        let gitlab_host = secrets
            .iter()
            .find(|(key, _)| key == "GITLAB_HOST")
            .map(|(_, value)| value.clone());
        if let Some(gitlab_host) = gitlab_host {
            service_env.insert(
                "CI_API_V4_URL".into(),
                format!("https://{gitlab_host}/api/v4"),
            );
        }

        start_session_services(
            session,
            StartServicesOpts {
                env: service_env,
                acp_handshake_timeout_ms: None,
                logs: None,
            },
        )
        .await
    }
}

/// Evaluate the workspace's dev environment before any process starts. A
/// failure is a line in the session's process log, never a failed session: the
/// agent still runs, without the workspace's tools.
async fn prepare_dev_env(data_dir: &Path, session_id: &str, fs: &crate::session_fs::SessionFs) {
    if fs.is_home_mapped() {
        // Its files are another session's, which changes them at will: the
        // runtime evaluates nothing there.
        note_process(
            session_id,
            "[rig-runtime] no workspace environment: the workdir is a home mapping",
        );
        return;
    }
    let data_dir = data_dir.to_path_buf();
    let workdir = PathBuf::from(&fs.workdir_host_path);
    let session_id_owned = session_id.to_string();
    let fs_owned = fs.clone();
    let Some(kind) = crate::dev_env::detect(&workdir) else {
        // A workdir that dropped its environment drops the old record too.
        let _ = crate::dev_env::prepare_session(&data_dir, &session_id_owned, &fs_owned);
        return;
    };
    let started = std::time::Instant::now();
    let result = tokio::task::spawn_blocking(move || {
        crate::dev_env::prepare_session(&data_dir, &session_id_owned, &fs_owned)
    })
    .await;
    match result {
        Ok(Ok(Some(env))) => note_process(
            session_id,
            &format!(
                "[rig-runtime] workspace environment ({kind:?}): {} variables{} in {} ms",
                env.vars.len(),
                if env.shell_hook.is_some() {
                    " and a shellHook"
                } else {
                    ""
                },
                started.elapsed().as_millis()
            ),
        ),
        Ok(Ok(None)) => {}
        Ok(Err(err)) => note_process(
            session_id,
            &format!("[rig-runtime] no workspace environment: {}", err.message),
        ),
        Err(err) => note_process(
            session_id,
            &format!("[rig-runtime] no workspace environment: {err}"),
        ),
    }
}

fn note_process(session_id: &str, text: &str) {
    let line = format!("{}\n", text.trim_end());
    session_log_store().append(
        session_id,
        LogAppend::process(ProcessChannel::Stdout, line).category(LogCategory::Runtime),
    );
}

#[async_trait]
impl Backend for NixBackend {
    fn id(&self) -> &'static str {
        "nix"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::nix()
    }

    async fn resolve_materialize(&self, agent: &str, fetch: Fetch) -> Result<String, RigError> {
        Ok(self
            .resolve_outputs(agent, None, None, fetch)
            .await?
            .materialize)
    }

    async fn resolve_root(&self, agent: &str, fetch: Fetch) -> Result<String, RigError> {
        Ok(self.resolve_outputs(agent, None, None, fetch).await?.root)
    }

    async fn create(&self, spec: &SessionSpec) -> Result<SessionRecord, RigError> {
        let label = spec.name.clone().unwrap_or_else(|| spec.id.clone());
        let workdir = spec.workdir.clone().unwrap_or(WorkdirSpec::Persistent {
            name: spec.id.clone(),
        });
        runtime_log(format!(
            "session {label} nix create start agent={} workdir.kind={}",
            spec.agent,
            workdir_kind(&workdir)
        ));
        let tenants = crate::session_origin::session_tenants(
            spec.bag.as_ref().map(|bag| bag.jti.as_str()),
            spec.creator_token.as_deref(),
            spec.trigger_key.as_deref(),
        );
        // The pull installs into the shared store and records the image: no
        // GC pass runs in between. The clone and the start that follow take
        // as long as they take, so the roots are held (`gc::hold_roots`)
        // until the record names them.
        let outputs = {
            let _store = crate::gc::store_lock().read().await;
            let outputs = self
                .resolve_outputs(
                    &spec.agent,
                    spec.workspace.as_deref(),
                    spec.pull,
                    Registries::for_tenants(&tenants),
                )
                .await?;
            // Live until the registry writes the record that names them
            // (`SessionRegistry::run_create_locked` releases them), however
            // old they are.
            crate::gc::hold_roots(&spec.id, &[&outputs.materialize, &outputs.root]);
            outputs
        };
        runtime_log(format!(
            "session {label} roots materialize={} root={}",
            outputs.materialize, outputs.root
        ));
        note_process(
            &spec.id,
            &format!(
                "roots materialize={} root={}",
                outputs.materialize, outputs.root
            ),
        );
        // The clone credential comes from the layer-declared secrets, resolved
        // from the runtime env via the materialized manifest — the runtime
        // names no agent-specific secret.
        let secrets =
            session_secrets_for_root(Path::new(&outputs.materialize), &spec.agent, tenants);
        // The clone's credential goes only to the clone URL's host
        // (`clone_credential`): the caller's own token (create or trigger env,
        // then its bag) to whatever it names, the operator's only to the
        // operator's GitLab.
        let (clone_token, gitlab_host) = match &workdir {
            WorkdirSpec::Clone { url, .. } => {
                let mut caller = spec
                    .bag
                    .as_ref()
                    .map(|bag| bag.values.clone())
                    .unwrap_or_default();
                caller.extend(spec.env.iter().map(|(k, v)| (k.clone(), v.clone())));
                let caller = crate::harness_runner::withhold_runtime_secrets(&spec.id, caller)
                    .into_iter()
                    .collect();
                crate::session_fs::clone_credential(url, &caller, &secrets)
            }
            _ => (None, None),
        };

        // A clone workdir keeps cloning while the home is copied and the agent
        // server boots; it is joined below, before the session is returned.
        // The home copy, store database copy and `nix copy` are blocking disk
        // and subprocess work: on the async workers a burst of creates (or the
        // recovery pass after a restart) parks every worker, `/healthz` stops
        // answering and the liveness probe kills the pod mid-recovery.
        let data_dir = self.data_dir.clone();
        let input = PrepareInput {
            session_id: spec.id.clone(),
            workdir: workdir.clone(),
            guest_workdir: spec.guest_workdir.clone(),
            root_store_path: outputs.root.clone(),
            materialize_store_path: outputs.materialize.clone(),
            clone_token,
            gitlab_host,
            home_seed: spec.home_seed.clone(),
        };
        // A root runtime's clone starts the session's holder (its network
        // namespace) early; a failed setup must not leave it running.
        let prepared =
            tokio::task::spawn_blocking(move || prepare_session_fs_deferred(&data_dir, &input))
                .await
                .map_err(|e| RigError::new(format!("session fs task failed: {e}")))
                .and_then(|result| result);
        let (fs, clone): (SessionFs, _) = match prepared {
            Ok(prepared) => prepared,
            Err(err) => {
                crate::session_ns::stop_session_namespace(&spec.id);
                return Err(err);
            }
        };
        runtime_log(format!(
            "session {label} fs ready home={} workdir={}",
            fs.home_dir, fs.workdir_host_path
        ));
        note_process(
            &spec.id,
            &format!(
                "fs ready home={} workdir={}",
                fs.home_dir, fs.workdir_host_path
            ),
        );

        let mut record = SessionRecord::new(
            spec.id.clone(),
            spec.name.clone(),
            spec.agent.clone(),
            "nix".to_string(),
            now_rfc3339_millis(),
        );
        // Processes are up but no turn is in flight: warm, so `idle` until work
        // arrives (the turn brackets `running` … `idle` itself).
        record.status = SessionStatus::Idle;
        record.work = spec.work.clone();
        record.env = spec.env.clone();
        // Who created it, before its first start: `start_runtime` resolves the
        // layer secrets for the record's tenants, and a record without its
        // creator reads as the operator's.
        record.own_as(spec);
        record.workdir = Some(workdir);
        record.fs = Some(fs);
        record.attach_url = Some(record.attach_url());
        record.acp_url = Some(record.acp_url());
        record.avatar_url = outputs.avatar_url.clone();
        record.workspace = spec.workspace.clone();
        record.image_digest = outputs.digest.clone();
        record.sandbox = Some(apply_sandbox_policy(&self.workspace_root, "nix"));

        if let Err(err) = self.start_runtime(&record).await {
            if let Some(clone) = clone {
                clone.abort();
            }
            crate::session_ns::stop_session_namespace(&record.id);
            return Err(err);
        }
        if let Some(clone) = clone {
            let cloned = tokio::task::spawn_blocking(move || clone.wait())
                .await
                .map_err(|e| RigError::new(format!("git clone failed: {e}")))
                .and_then(|result| result);
            if let Err(err) = cloned {
                // The server is up over a workdir it can never use.
                stop_session_services(&record).await;
                stop_secret_guard_socket(&record.id);
                crate::session_ns::stop_session_namespace(&record.id);
                return Err(err);
            }
        }
        runtime_log(format!("session {label} workdir ready"));
        Ok(record)
    }

    async fn suspend(&self, record: &mut SessionRecord) -> Result<(), RigError> {
        ensure_suspendable(record)?;
        // No RAM snapshot — park as idle.
        record.status = SessionStatus::Idle;
        Ok(())
    }

    async fn resume(&self, record: &mut SessionRecord) -> Result<(), RigError> {
        if !resume_accepts(record.status) {
            return Err(RigError::new(format!(
                "cannot resume session in status {}",
                record.status.as_str()
            )));
        }
        if !session_has_agent_process(&record.id) {
            stop_session_services(record).await;
            self.start_runtime(record).await?;
        }
        // Resumed warm but idle: the next turn brackets `running` … `idle`.
        record.status = SessionStatus::Idle;
        Ok(())
    }

    async fn ensure_started(&self, record: &mut SessionRecord) -> Result<(), RigError> {
        if record.fs.is_none() {
            return Ok(());
        }
        if !session_has_agent_process(&record.id) {
            self.start_runtime(record).await?;
            record.status = SessionStatus::Running;
        }
        Ok(())
    }

    async fn stop(&self, record: &mut SessionRecord) -> Result<(), RigError> {
        stop_session_services(record).await;
        stop_secret_guard_socket(&record.id);
        crate::session_ns::stop_session_namespace(&record.id);
        record.status = SessionStatus::Stopped;
        Ok(())
    }

    async fn park(&self, record: &mut SessionRecord) -> Result<(), RigError> {
        stop_session_services(record).await;
        stop_secret_guard_socket(&record.id);
        crate::session_ns::stop_session_namespace(&record.id);
        Ok(())
    }
}

fn resume_accepts(status: SessionStatus) -> bool {
    matches!(
        status,
        SessionStatus::Idle
            | SessionStatus::Suspended
            | SessionStatus::Archived
            | SessionStatus::Stopped
    )
}

fn workdir_kind(workdir: &WorkdirSpec) -> &'static str {
    match workdir {
        WorkdirSpec::Host { .. } => "host",
        WorkdirSpec::Clone { .. } => "clone",
        WorkdirSpec::Persistent { .. } => "persistent",
    }
}

fn elapsed_ms(started: std::time::Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tenant_names_only_a_trusted_registry() {
        assert!(untrusted_pull_refusal("https://repo.slopkit.dev/agents/echo/tags/latest").is_ok());
        for bad in [
            "https://hister.local.wito.dev/agents/x/tags/latest",
            "http://169.254.169.254/agents/x/tags/latest",
            "https://kubernetes.default.svc/agents/x/tags/latest",
            "oci://ghcr.io/acme/agent:1",
        ] {
            let err = untrusted_pull_refusal(bad).expect_err(bad);
            assert!(
                err.message.contains("administrative token"),
                "{}",
                err.message
            );
        }
    }

    #[test]
    fn a_catalog_agent_is_evaluated_alone_and_a_broken_one_has_the_catalogs_error() {
        let agent = || AgentMeta {
            name: "echo".to_string(),
            ..Default::default()
        };
        let alone = |key: &str| match key {
            "Echo" => Ok(agent()),
            _ => Err(rig_nix::Error::new("not there or broken")),
        };
        let names = || {
            Ok(["Echo", "Broken"]
                .map(|key| (key.to_string(), key.to_string()))
                .into())
        };
        let unasked = || panic!("asked for the whole catalog");
        let found = catalog_agent("Echo", alone, || panic!("asked for every name"), unasked);
        assert_eq!(found.unwrap().name, "echo");
        let other_case = catalog_agent("echo", alone, names, unasked);
        assert_eq!(other_case.unwrap().name, "echo");
        let missing = catalog_agent("nope", alone, names, unasked);
        assert_eq!(
            missing.unwrap_err().message,
            "agent 'nope' is not in the workspace catalog"
        );
        for broken in ["Broken", "broken"] {
            let whole = || Err(rig_nix::Error::new("what nix says"));
            let err = catalog_agent(broken, alone, names, whole).unwrap_err();
            assert_eq!(err.message, "what nix says");
        }
        // No names to go by: the whole catalog answers, as it always did.
        let whole = || {
            Ok(Catalog {
                agents: [("Echo".to_string(), agent())].into(),
                ..Default::default()
            })
        };
        let no_names = || Err(rig_nix::Error::new("no names"));
        let broken = |_: &str| Err(rig_nix::Error::new("no"));
        assert_eq!(
            catalog_agent("ECHO", broken, no_names, whole).unwrap().name,
            "echo"
        );
    }

    /// The quick lookups against the whole evaluation, with a real nix: over
    /// this repository's own agents, and over small flakes that are broken or
    /// odd in one place each. The same names, fields and error texts.
    #[test]
    #[ignore = "needs nix, and evaluates this repository's whole catalog"]
    fn quick_lookups_answer_what_the_whole_catalog_answers() {
        use rig_core::session::agent::{resolve_agent_name, resolve_session_agent};
        use rig_nix::eval::{eval_agent_summaries, eval_layer_summaries};
        let good = |name: &str| {
            format!(
                r#"{{ name = "{name}"; description = "d"; compose = [ "base" ]; publish = false; }}"#
            )
        };
        let layer = r#"{ name = "base"; description = "b"; compose = [ ]; publish = true; }"#;
        let flake = |agents: &str, layers: &str| {
            format!("{{ outputs = _: {{ rig.catalog = {{ agents = {{ {agents} }}; layers = {{ {layers} }}; }}; }}; }}")
        };
        let base = format!("base = {layer};");
        let one = format!("a = {};", good("a"));
        let flakes = [
            (
                "healthy",
                flake(&format!("{one} B = {};", good("B")), &base),
            ),
            (
                "renamed",
                flake(&format!("{one} dir = {};", good("other")), &base),
            ),
            (
                "swapped",
                flake(&format!("a = {}; b = {};", good("b"), good("a")), &base),
            ),
            ("empty", flake("", "")),
            (
                "odd-name",
                flake(&format!(r#"{one} "x%y z" = {};"#, good("x%y z")), &base),
            ),
            (
                "throws",
                flake(&format!(r#"{one} bad = throw "bad agent";"#), &base),
            ),
            (
                "field-throws",
                flake(
                    &format!(
                        r#"{one} bad = {} // {{ skills = throw "bad skill"; }};"#,
                        good("bad")
                    ),
                    &base,
                ),
            ),
            (
                "name-throws",
                flake(
                    &format!(
                        r#"{one} bad = {} // {{ name = throw "bad name"; }};"#,
                        good("bad")
                    ),
                    &base,
                ),
            ),
            (
                "null-field",
                flake(
                    &format!("{one} bad = {} // {{ compose = null; }};", good("bad")),
                    &base,
                ),
            ),
            (
                "bare",
                flake(r#"a = { name = "a"; };"#, r#"base = { name = "base"; };"#),
            ),
            ("layer-throws", flake(&one, r#"base = throw "bad layer";"#)),
            ("undefined", flake("a = nowhere;", &base)),
            ("no-catalog", "{ outputs = _: { }; }".to_string()),
            (
                "no-agents",
                "{ outputs = _: { rig.catalog.layers = { }; }; }".to_string(),
            ),
            ("syntax", "{ outputs = _: {".to_string()),
        ];
        let dir = tempfile::tempdir().unwrap();
        let mut roots = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")];
        for (name, text) in &flakes {
            let root = dir.path().join(name);
            std::fs::create_dir_all(&root).unwrap();
            std::fs::write(root.join("flake.nix"), text).unwrap();
            roots.push(root);
        }
        let mut compared = 0;
        for root in &roots {
            let whole = eval_catalog(root);
            let at = root.file_name().unwrap_or_default().to_string_lossy();
            let error = |err: &rig_nix::Error| err.message.clone();
            let mut inputs: Vec<String> =
                ["a", "A", "b", "bad", "other", "dir", "x%y z", "%61", "nope"]
                    .map(str::to_string)
                    .into();
            if let Ok(catalog) = &whole {
                inputs.extend(catalog.agents.keys().cloned());
                // Where a kind is missing the listing takes the whole catalog.
                let agents = match eval_agent_summaries(root) {
                    Err(_) if catalog.agents.is_empty() => Default::default(),
                    agents => agents.unwrap(),
                };
                let layers = eval_layer_summaries(root).unwrap();
                assert!(agents.keys().eq(catalog.agents.keys()), "{at}");
                assert!(layers.keys().eq(catalog.layers.keys()), "{at}");
                for (key, agent) in &catalog.agents {
                    let quick = &agents[key];
                    assert_eq!(
                        (&quick.compose, quick.publish),
                        (&agent.compose, agent.publish),
                        "{at}"
                    );
                }
                for (key, layer) in &catalog.layers {
                    let quick = &layers[key];
                    assert_eq!(
                        (&quick.description, &quick.compose, quick.publish),
                        (&layer.description, &layer.compose, layer.publish),
                        "{at}"
                    );
                }
            }
            for input in &inputs {
                let itself = eval_one_agent(root, input).is_ok();
                let cli = resolve_session_agent(root, dir.path(), input)
                    .map(|found| found.agent)
                    .map_err(|err| err.message);
                let runtime = catalog_agent(
                    input,
                    |key| eval_one_agent(root, key),
                    || eval_agent_names(root),
                    || eval_catalog(root),
                )
                .map(|agent| (agent.name, agent.avatar))
                .map_err(|err| err.message);
                match &whole {
                    Ok(catalog) => {
                        let names: Vec<String> = catalog
                            .agents
                            .values()
                            .map(|agent| agent.name.clone())
                            .collect();
                        let old = resolve_agent_name(input, &names).map_err(|err| err.message);
                        assert_eq!(cli, old, "{at}: {input}");
                        let old = catalog
                            .agents
                            .get(input)
                            .or_else(|| {
                                let mut agents = catalog.agents.iter();
                                agents
                                    .find(|(key, _)| key.eq_ignore_ascii_case(input))
                                    .map(|(_, agent)| agent)
                            })
                            .map(|agent| (agent.name.clone(), agent.avatar.clone()))
                            .ok_or(format!("agent '{input}' is not in the workspace catalog"));
                        assert_eq!(runtime, old, "{at}: {input}");
                    }
                    // Another agent's fault: this one may answer, or be named
                    // as absent when every name could be read.
                    Err(_) if itself || input.eq_ignore_ascii_case("a") => {}
                    Err(err) => {
                        let absent = eval_agent_names(root).is_ok_and(|names| {
                            !names.keys().any(|key| key.eq_ignore_ascii_case(input))
                        });
                        if absent {
                            assert!(
                                cli.unwrap_err().starts_with("unknown agent"),
                                "{at}: {input}"
                            );
                            assert!(
                                runtime.unwrap_err().contains("is not in the workspace"),
                                "{at}"
                            );
                        } else {
                            assert_eq!(cli.unwrap_err(), error(err), "{at}: {input}");
                            assert_eq!(runtime.unwrap_err(), error(err), "{at}: {input}");
                        }
                    }
                }
                compared += 1;
            }
        }
        assert!(compared > 100, "{compared}");
    }

    #[test]
    fn a_client_workspace_must_be_an_absolute_flake_directory() {
        let dir = tempfile::tempdir().unwrap();
        assert!(workspace_dir("relative/dir").is_err());
        // A root runtime builds nothing from where sessions write, through a
        // link either.
        let data = tempfile::tempdir().unwrap();
        let tenant = data.path().join("workdirs/mine");
        std::fs::create_dir_all(&tenant).unwrap();
        let link = dir.path().join("looks-elsewhere");
        std::os::unix::fs::symlink(&tenant, &link).unwrap();
        assert!(refuse_catalog_under(&tenant, data.path(), true).is_err());
        assert!(refuse_catalog_under(&link, data.path(), true).is_err());
        assert!(refuse_catalog_under(dir.path(), data.path(), true).is_ok());
        assert!(refuse_catalog_under(&tenant, data.path(), false).is_ok());
        let err = workspace_dir(&dir.path().to_string_lossy()).unwrap_err();
        assert!(err.message.contains("no flake.nix"), "{}", err.message);
        std::fs::write(dir.path().join("flake.nix"), "{}").unwrap();
        assert_eq!(
            workspace_dir(&dir.path().to_string_lossy()).unwrap(),
            dir.path()
        );
    }

    #[test]
    fn resume_accepts_archived() {
        assert!(resume_accepts(SessionStatus::Archived));
        assert!(!resume_accepts(SessionStatus::Recycled));
    }

    #[test]
    fn resume_accepts_stopped() {
        assert!(resume_accepts(SessionStatus::Stopped));
    }

    #[tokio::test]
    async fn park_stops_without_marking_stopped() {
        let backend = NixBackend {
            workspace_root: PathBuf::from("/tmp"),
            data_dir: PathBuf::from("/tmp"),
        };
        let mut record = SessionRecord::new(
            "park-test".into(),
            None,
            "a".into(),
            "nix".into(),
            "t".into(),
        );
        record.status = SessionStatus::Idle;
        backend.park(&mut record).await.unwrap();
        assert_eq!(
            record.status,
            SessionStatus::Idle,
            "park leaves the status for the caller to set"
        );
    }

    /// One HTTP server answering every request with `body`, counting hits.
    fn stub_repo(body: String) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::AtomicUsize;
        use std::sync::Arc;
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub repo");
        let port = listener.local_addr().expect("stub address").port();
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut socket) = stream else { return };
                let mut request = [0u8; 4096];
                let _ = socket.read(&mut request);
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes());
                let _ = socket.flush();
            }
        });
        (format!("http://127.0.0.1:{port}"), hits)
    }

    /// The catalog-only agent's happy path, minus the pull mechanics: a
    /// repository serves a card whose store path is already realized in the dest
    /// store, so `copy_from_cache` skips `nix copy` and no nix binary is needed.
    /// Proves create resolves the image and records it in `images`, which is what
    /// makes the option appear from the local DB on the next page load.
    ///
    /// Plain `#[test]`, not `#[tokio::test]`: `resolve_image_outputs` drives its
    /// own `async_rt::block_on`, and calling that from inside a tokio worker
    /// panics with "Cannot start a runtime from within a runtime".
    #[test]
    fn a_catalog_ref_create_realizes_and_records_the_image() {
        use crate::test_support::{repo_config_lock, EnvVarGuard};
        use rig_core::registry::local_images::open_rig_db;
        use rig_nix::system::host_nix_system;
        let _lock = repo_config_lock();
        let dir = tempfile::tempdir().unwrap();
        let system = host_nix_system().expect("host system");
        let store_path = "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-operator";
        // Pull selects the host entry out of `systems`, so the card must carry
        // one; a bare top-level `storePath` is rejected as "no <host> closure".
        let (repo, hits) = stub_repo(format!(
            r#"{{"kind":"agent","name":"operator","tag":"latest","description":"d","storePath":"{store_path}","system":"{system}","systems":{{"{system}":{{"storePath":"{store_path}","sizeBytes":1}}}},"sizeBytes":1,"pulls":1,"versions":[],"publishedAt":"2026-01-01T00:00:00.000Z","pullCommand":"rig pull operator"}}"#
        ));
        let dest_store = dir.path().join("store");
        // Pre-realize the store path the card names, so `copy_from_cache` finds
        // it present and never shells out to nix.
        let realized = dest_store
            .join("nix")
            .join("store")
            .join("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-operator");
        std::fs::create_dir_all(&realized).unwrap();
        std::fs::write(realized.join("marker"), b"x").unwrap();

        let backend = NixBackend {
            workspace_root: dir.path().to_path_buf(),
            data_dir: dir.path().to_path_buf(),
        };
        let cfg = dir.path().join("config.toml");
        std::fs::write(&cfg, format!("repositories = [\"{repo}\"]\n")).unwrap();
        let _env = EnvVarGuard::set_config(&cfg);

        let reference = format!("{repo}/agents/operator/tags/latest");
        let never =
            backend.resolve_image_outputs(&reference, Some(PullPolicy::Never), Registries::Any);
        assert!(
            never.is_err_and(|e| e.message.contains("--pull never")),
            "never refuses an image that was never pulled"
        );
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
        let outputs = backend
            .resolve_image_outputs(&reference, None, Registries::Any)
            .expect("a reachable repo with a realized store path resolves");
        let fetched = hits.load(std::sync::atomic::Ordering::SeqCst);
        assert!(fetched > 0, "a moving tag asks the registry first");
        for policy in [PullPolicy::Missing, PullPolicy::Never] {
            let again = backend
                .resolve_image_outputs(&reference, Some(policy), Registries::Any)
                .expect("a pulled image resolves from the inventory");
            assert_eq!(again.root, outputs.root);
        }
        assert_eq!(
            hits.load(std::sync::atomic::Ordering::SeqCst),
            fetched,
            "missing and never resolve a pulled image offline"
        );
        backend
            .resolve_image_outputs(&reference, Some(PullPolicy::Always), Registries::Any)
            .expect("always pulls again");
        assert!(hits.load(std::sync::atomic::Ordering::SeqCst) > fetched);
        assert_eq!(
            outputs.root,
            realized.to_string_lossy(),
            "root points at the realized store path"
        );

        // The create recorded the image, which is what the picker reads back.
        let db = open_rig_db(dir.path()).unwrap();
        let count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM images WHERE name = 'operator' AND kind = 'agent'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1, "the pulled agent is recorded once");

        // A record in the old `<name>@<tag>` spelling, which an editor may still
        // send: it runs the current pull, not the old record's closure.
        let old = format!("{repo}/agents/operator@latest");
        db.execute(
            "INSERT INTO images (kind, name, tag, repo, image, card_json, pulled_at)
             VALUES ('agent', 'operator', 'latest', ?1, ?2, '{}', '2025-11-29T00:00:00Z')",
            [&repo, &old],
        )
        .unwrap();
        let before = hits.load(std::sync::atomic::Ordering::SeqCst);
        let current = backend
            .resolve_image_outputs(&old, None, Registries::Any)
            .expect("the old spelling resolves to the current pull");
        assert_eq!(current.root, outputs.root);
        assert!(
            hits.load(std::sync::atomic::Ordering::SeqCst) > before,
            "and refreshes it from the registry"
        );
    }
}
