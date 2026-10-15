//! Business-card construction, ported from `rig/src/lib/card-build.ts` and the
//! card-adjacent helpers in `card.ts` / `publish.ts` / `nix-system.ts`.
//!
//! A card is the JSON record the registry serves at `<prefix>/card.json`. It
//! carries the composed capabilities (skills, MCP, packages, sandbox, …) plus
//! the store paths and sizes pull needs. Nothing here reads Nix source: module
//! data comes from `nix::eval` types.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use regex::Regex;

use crate::core::card::{
    bytes_to_mib, fake_pulls, ArtifactCard, CardFlake, CardHook, CardLayerRef, CardMcp,
    CardModelProvider, CardModels, CardRunCommand, CardSandboxCounts, CardSandboxRules, CardSecret,
    CardSkill, CardVersion, RepoCatalog, RepoCatalogEntry,
};
use crate::core::image_ref::{format_image_ref, ImageKind, ImageRef};
use crate::core::nix_system::{merge_card_systems, parse_nix_system, seed_systems, NixSystem};
use crate::nix::eval::{
    AgentMeta, Catalog, LayerMeta, McpServer, Models, Sandbox, SandboxRule, Skill,
};
use crate::registry::s3::{public_object_url, split_s3_repo};

/// Spec `agent.avatar` wins when it is an absolute http(s) URL.
pub fn spec_avatar_url(avatar: Option<&str>) -> Option<String> {
    let value = avatar.unwrap_or("").trim();
    if re_http().is_match(value) {
        Some(value.to_string())
    } else {
        None
    }
}

/// Secrets declared by a layer, as cards list them.
pub fn layer_secrets(layer: &LayerMeta) -> Vec<CardSecret> {
    layer
        .secrets
        .iter()
        .map(|(name, secret)| CardSecret {
            name: name.clone(),
            required: secret.required,
            description: Some(secret.description.clone()),
            default: secret.default.clone(),
            secret: secret.secret,
        })
        .collect()
}

/// Last path segment of a Nix store path, without the hash prefix.
/// `…/hash-gh-2.67.0` → `gh-2.67.0`.
pub fn package_label(store_path: &str) -> String {
    let base = store_path
        .split('/')
        .rfind(|part| !part.is_empty())
        .unwrap_or(store_path);
    match re_store_hash().captures(base) {
        Some(caps) => caps[1].to_string(),
        None => base.to_string(),
    }
}

/// Browser URL for a pinned skill source, when one can be derived.
pub fn skill_source_url(repo: Option<&str>, rev: Option<&str>) -> Option<String> {
    let repo = repo?;
    if repo.is_empty() {
        return None;
    }
    let trimmed = repo.strip_suffix('/').unwrap_or(repo);
    let rev = rev.filter(|r| !r.is_empty());
    if re_http().is_match(trimmed) {
        return Some(match rev {
            Some(rev) => format!("{trimmed}/tree/{rev}"),
            None => trimmed.to_string(),
        });
    }
    if re_github_pair().is_match(trimmed) {
        let base = format!("https://github.com/{trimmed}");
        return Some(match rev {
            Some(rev) => format!("{base}/tree/{rev}"),
            None => base,
        });
    }
    None
}

/// Human label for one sandbox network allow rule.
pub fn sandbox_rule_label(rule: &SandboxRule) -> String {
    rule.domain
        .clone()
        .or_else(|| rule.ip.clone())
        .or_else(|| rule.cidr.clone())
        .unwrap_or_else(|| "allow".to_string())
}

fn card_skill(skill: &Skill) -> CardSkill {
    CardSkill {
        name: skill.name.clone(),
        repo: skill.repo.clone(),
        skill: skill.skill.clone(),
        rev: skill.rev.clone(),
        hash: skill.hash.clone(),
        url: skill_source_url(skill.repo.as_deref(), skill.rev.as_deref()),
    }
}

fn card_models(models: &Models) -> CardModels {
    CardModels {
        default: models.default.clone(),
        providers: models
            .providers
            .values()
            .map(|provider| CardModelProvider {
                name: provider.name.clone(),
                kind: provider.kind.clone(),
                models: provider.models.values().map(|m| m.name.clone()).collect(),
            })
            .collect(),
    }
}

fn card_mcp(mcp: &BTreeMap<String, McpServer>) -> Vec<CardMcp> {
    mcp.iter()
        .map(|(name, server)| {
            let mut parts = vec![server.command.clone()];
            parts.extend(server.args.iter().cloned());
            CardMcp {
                name: name.clone(),
                description: server.description.clone(),
                command: parts.join(" "),
            }
        })
        .collect()
}

fn sandbox_lists(sandbox: &Sandbox) -> CardSandboxRules {
    CardSandboxRules {
        network_allow: sandbox
            .network_allow
            .iter()
            .map(sandbox_rule_label)
            .collect(),
        write_allow: sandbox.fs_write_allow.clone(),
    }
}

/// Clone a layer reference and enrich it with the evaluated layer's detail.
pub fn detail_from_layer(
    _root: &Path,
    reference: CardLayerRef,
    layer: Option<&LayerMeta>,
) -> CardLayerRef {
    let Some(layer) = layer else {
        return reference;
    };
    CardLayerRef {
        description: Some(layer.description.clone()),
        depends: Some(layer.depends.clone()),
        packages: Some(layer.packages.iter().map(|p| package_label(p)).collect()),
        scripts: Some(layer.scripts.keys().cloned().collect()),
        skills: Some(layer.skills.iter().map(card_skill).collect()),
        models: Some(card_models(&layer.models)),
        mcp: Some(card_mcp(&layer.mcp)),
        secrets: Some(layer_secrets(layer)),
        hooks: Some(
            layer
                .hooks
                .iter()
                .map(|hook| CardHook {
                    id: hook.id.clone(),
                    command: hook.command.clone(),
                })
                .collect(),
        ),
        files: Some(layer.files.iter().map(|file| file.path.clone()).collect()),
        sandbox: Some(sandbox_lists(&layer.sandbox)),
        ..reference
    }
}

/// Commands the website shows for an artifact card.
pub fn run_commands_for(kind: ImageKind, name: &str, image: &str) -> Vec<CardRunCommand> {
    match kind {
        ImageKind::Layer => vec![
            CardRunCommand {
                label: "Pull".to_string(),
                command: format!("rig pull {image}"),
            },
            CardRunCommand {
                label: "Inspect".to_string(),
                command: format!("rig inspect {name}"),
            },
        ],
        ImageKind::Agent => vec![
            CardRunCommand {
                label: "Pull".to_string(),
                command: format!("rig pull {image}"),
            },
            CardRunCommand {
                label: "Create a session".to_string(),
                command: format!("rig session create --agent {name} --workdir-host \"$PWD\""),
            },
            CardRunCommand {
                label: "Open a shell".to_string(),
                command: format!("rig shell {name}"),
            },
        ],
    }
}

/// A registry layer reference for an agent card's composed layers.
pub fn layer_ref(
    repo: &str,
    name: &str,
    tag: &str,
    store_path: &str,
    size_bytes: Option<u64>,
) -> CardLayerRef {
    let reference = ImageRef {
        repo: repo.to_string(),
        kind: ImageKind::Layer,
        name: name.to_string(),
        tag: tag.to_string(),
    };
    CardLayerRef {
        name: name.to_string(),
        tag: tag.to_string(),
        image: format_image_ref(&reference),
        card_url: website_url(&reference),
        store_path: Some(store_path.to_string()),
        size_bytes,
        ..CardLayerRef::default()
    }
}

fn uniq_by_name<T: Clone>(items: &[T], name: impl Fn(&T) -> &str) -> Vec<T> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        if seen.insert(name(item).to_string()) {
            out.push(item.clone());
        }
    }
    out
}

fn uniq(items: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        if seen.insert(item.clone()) {
            out.push(item.clone());
        }
    }
    out
}

/// The S3 object prefix for an artifact (`bucketPrefix/agents|layers/name@tag`).
pub fn object_prefix(image_ref: &ImageRef) -> String {
    let split = split_s3_repo(&image_ref.repo);
    let kind_dir = match image_ref.kind {
        ImageKind::Agent => "agents",
        ImageKind::Layer => "layers",
    };
    let base = if split.bucket_prefix.is_empty() {
        String::new()
    } else {
        format!("{}/", split.bucket_prefix)
    };
    format!("{base}{kind_dir}/{}@{}", image_ref.name, image_ref.tag)
}

/// Browser URL for the card (`formatImageRef` for https repos).
pub fn website_url(image_ref: &ImageRef) -> String {
    public_object_url(&image_ref.repo, &object_prefix(image_ref))
}

fn avatar_file(root: &Path, name: &str) -> String {
    let png = root
        .join("assets")
        .join("avatars")
        .join(format!("avatar-{name}.png"));
    if png.exists() {
        "avatar.png".to_string()
    } else {
        "avatar.svg".to_string()
    }
}

fn is_repo_hosted_avatar(avatar_url: &str, repo: &str) -> bool {
    let repo_url = if repo.starts_with("http") {
        repo.to_string()
    } else {
        format!("https://{repo}")
    };
    match (url::Url::parse(avatar_url), url::Url::parse(&repo_url)) {
        (Ok(avatar), Ok(repo)) => avatar.host_str() == repo.host_str(),
        _ => false,
    }
}

/// Copy a card onto another tag without leaving the source tag in `@latest` JSON.
pub fn retarget_card(card: &ArtifactCard, tag: &str) -> ArtifactCard {
    let reference = ImageRef {
        repo: card.repo.clone(),
        kind: card.kind,
        name: card.name.clone(),
        tag: tag.to_string(),
    };
    let image = format_image_ref(&reference);
    let avatar_name = card
        .avatar_url
        .rsplit('/')
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or("avatar.svg");
    let avatar_url = if is_repo_hosted_avatar(&card.avatar_url, &card.repo) {
        public_object_url(
            &card.repo,
            &format!("{}/{}", object_prefix(&reference), avatar_name),
        )
    } else {
        card.avatar_url.clone()
    };

    let mut next = card.clone();
    next.tag = tag.to_string();
    next.image = image.clone();
    next.avatar_url = avatar_url;
    next.pull_command = format!("rig pull {image}");

    if let Some(flake) = &card.flake {
        let file = flake
            .url
            .rsplit('/')
            .next()
            .filter(|part| !part.is_empty())
            .unwrap_or("");
        next.flake = Some(CardFlake {
            url: public_object_url(
                &card.repo,
                &format!("{}/{}", object_prefix(&reference), file),
            ),
            nar_hash: flake.nar_hash.clone(),
        });
    }

    next.run_commands = card.run_commands.as_ref().map(|commands| {
        commands
            .iter()
            .map(|command| {
                if command.label == "Pull" {
                    CardRunCommand {
                        label: command.label.clone(),
                        command: format!("rig pull {image}"),
                    }
                } else {
                    command.clone()
                }
            })
            .collect()
    });

    next
}

/// Options for [`build_layer_card`].
pub struct LayerCardOptions<'a> {
    pub root: &'a Path,
    pub repo: &'a str,
    pub layer: &'a LayerMeta,
    pub tag: &'a str,
    pub nar_hash: Option<&'a str>,
    pub store_path: Option<&'a str>,
    pub cache_url: &'a str,
    pub size_bytes: u64,
    pub versions: Vec<CardVersion>,
    pub flake: Option<CardFlake>,
}

/// Build the business card for a published layer.
pub fn build_layer_card(opts: LayerCardOptions<'_>) -> ArtifactCard {
    let reference = ImageRef {
        repo: opts.repo.to_string(),
        kind: ImageKind::Layer,
        name: opts.layer.name.clone(),
        tag: opts.tag.to_string(),
    };
    let image = format_image_ref(&reference);
    let prefix = object_prefix(&reference);
    let avatar = avatar_file(opts.root, &opts.layer.name);
    let secrets = layer_secrets(opts.layer);
    let skills: Vec<CardSkill> = opts.layer.skills.iter().map(card_skill).collect();
    let mcp = card_mcp(&opts.layer.mcp);
    let hooks: Vec<CardHook> = opts
        .layer
        .hooks
        .iter()
        .map(|hook| CardHook {
            id: hook.id.clone(),
            command: hook.command.clone(),
        })
        .collect();
    let packages: Vec<String> = opts
        .layer
        .packages
        .iter()
        .map(|package| package_label(package))
        .collect();
    let sandbox = sandbox_lists(&opts.layer.sandbox);

    ArtifactCard {
        kind: ImageKind::Layer,
        name: opts.layer.name.clone(),
        tag: opts.tag.to_string(),
        description: opts.layer.description.clone(),
        repo: opts.repo.to_string(),
        image: image.clone(),
        avatar_url: public_object_url(opts.repo, &format!("{prefix}/{avatar}")),
        compose: Vec::new(),
        depends: opts.layer.depends.clone(),
        layers: opts
            .layer
            .depends
            .iter()
            .map(|name| layer_ref(opts.repo, name, opts.tag, "", None))
            .collect(),
        secrets,
        skills: skills.iter().map(|skill| skill.name.clone()).collect(),
        mcp: mcp.iter().map(|server| server.name.clone()).collect(),
        sandbox: CardSandboxCounts {
            network_allow: sandbox.network_allow.len() as i64,
            write_allow: sandbox.write_allow.len() as i64,
        },
        packages: Some(packages),
        hooks: Some(hooks),
        scripts: Some(opts.layer.scripts.keys().cloned().collect()),
        files: Some(
            opts.layer
                .files
                .iter()
                .map(|file| file.path.clone())
                .collect(),
        ),
        skill_details: Some(skills),
        mcp_servers: Some(mcp),
        models_info: Some(card_models(&opts.layer.models)),
        sandbox_rules: Some(sandbox),
        harnesses: Some(Vec::new()),
        default_model: opts.layer.models.default.clone(),
        run_commands: Some(run_commands_for(ImageKind::Layer, &opts.layer.name, &image)),
        store_path: opts.store_path.map(str::to_string),
        materialize_store_path: None,
        home_size_bytes: None,
        system: None,
        systems: None,
        cache_url: Some(opts.cache_url.to_string()),
        nar_hash: opts.nar_hash.map(str::to_string),
        materialize_nar_hash: None,
        size_bytes: opts.size_bytes,
        size_mib: bytes_to_mib(opts.size_bytes),
        pulls: fake_pulls(&opts.layer.name, opts.tag),
        versions: opts.versions,
        published_at: now_iso8601(),
        pull_command: format!("rig pull {image}"),
        flake: opts.flake,
    }
}

/// Options for [`build_agent_card`].
pub struct AgentCardOptions<'a> {
    pub root: &'a Path,
    pub repo: &'a str,
    pub agent: &'a AgentMeta,
    pub catalog: &'a Catalog,
    pub tag: &'a str,
    pub nar_hash: Option<&'a str>,
    pub store_path: &'a str,
    pub materialize_store_path: Option<&'a str>,
    pub cache_url: &'a str,
    pub size_bytes: u64,
    pub home_size_bytes: Option<u64>,
    pub layer_refs: Vec<CardLayerRef>,
    pub versions: Vec<CardVersion>,
}

/// Build the business card for a published agent, rolling up its layers.
pub fn build_agent_card(opts: AgentCardOptions<'_>) -> ArtifactCard {
    let reference = ImageRef {
        repo: opts.repo.to_string(),
        kind: ImageKind::Agent,
        name: opts.agent.name.clone(),
        tag: opts.tag.to_string(),
    };
    let image = format_image_ref(&reference);
    let prefix = object_prefix(&reference);
    let spec_avatar = spec_avatar_url(opts.agent.avatar.as_deref());
    let avatar = if spec_avatar.is_some() {
        "avatar.png".to_string()
    } else {
        avatar_file(opts.root, &opts.agent.name)
    };

    let layers: Vec<CardLayerRef> = opts
        .layer_refs
        .iter()
        .map(|layer_ref_card| {
            let layer = opts
                .agent
                .layers
                .get(&layer_ref_card.name)
                .or_else(|| opts.catalog.layers.get(&layer_ref_card.name));
            detail_from_layer(opts.root, layer_ref_card.clone(), layer)
        })
        .collect();

    let all_secrets: Vec<CardSecret> = layers
        .iter()
        .flat_map(|layer| layer.secrets.clone().unwrap_or_default())
        .collect();
    let secrets = uniq_by_name(&all_secrets, |secret| secret.name.as_str());

    let skills: Vec<String> = layers
        .iter()
        .flat_map(|layer| layer.skills.clone().unwrap_or_default())
        .map(|skill| skill.name)
        .collect();
    let mcp: Vec<String> = layers
        .iter()
        .flat_map(|layer| layer.mcp.clone().unwrap_or_default())
        .map(|server| server.name)
        .collect();
    let packages = uniq(
        &layers
            .iter()
            .flat_map(|layer| layer.packages.clone().unwrap_or_default())
            .collect::<Vec<_>>(),
    );
    let hooks: Vec<CardHook> = layers
        .iter()
        .flat_map(|layer| layer.hooks.clone().unwrap_or_default())
        .collect();
    let scripts = uniq(
        &layers
            .iter()
            .flat_map(|layer| layer.scripts.clone().unwrap_or_default())
            .collect::<Vec<_>>(),
    );
    let files = uniq(
        &layers
            .iter()
            .flat_map(|layer| layer.files.clone().unwrap_or_default())
            .collect::<Vec<_>>(),
    );
    let skill_details = uniq_by_name(
        &layers
            .iter()
            .flat_map(|layer| layer.skills.clone().unwrap_or_default())
            .collect::<Vec<_>>(),
        |skill| skill.name.as_str(),
    );
    let mcp_servers = uniq_by_name(
        &layers
            .iter()
            .flat_map(|layer| layer.mcp.clone().unwrap_or_default())
            .collect::<Vec<_>>(),
        |server| server.name.as_str(),
    );

    let default_model = layers
        .iter()
        .filter_map(|layer| {
            layer
                .models
                .as_ref()
                .and_then(|models| models.default.clone())
        })
        .find(|id| !id.is_empty());
    let network_allow: i64 = layers
        .iter()
        .map(|layer| {
            layer
                .sandbox
                .as_ref()
                .map(|sandbox| sandbox.network_allow.len())
                .unwrap_or(0) as i64
        })
        .sum();
    let write_allow: i64 = layers
        .iter()
        .map(|layer| {
            layer
                .sandbox
                .as_ref()
                .map(|sandbox| sandbox.write_allow.len())
                .unwrap_or(0) as i64
        })
        .sum();

    let models_info = default_model.as_ref().map(|default| CardModels {
        default: Some(default.clone()),
        providers: layers
            .iter()
            .flat_map(|layer| {
                layer
                    .models
                    .as_ref()
                    .map(|models| models.providers.clone())
                    .unwrap_or_default()
            })
            .collect(),
    });

    let sandbox_rules = CardSandboxRules {
        network_allow: uniq(
            &layers
                .iter()
                .flat_map(|layer| {
                    layer
                        .sandbox
                        .as_ref()
                        .map(|sandbox| sandbox.network_allow.clone())
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>(),
        ),
        write_allow: uniq(
            &layers
                .iter()
                .flat_map(|layer| {
                    layer
                        .sandbox
                        .as_ref()
                        .map(|sandbox| sandbox.write_allow.clone())
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>(),
        ),
    };

    let avatar_url = spec_avatar
        .clone()
        .unwrap_or_else(|| public_object_url(opts.repo, &format!("{prefix}/{avatar}")));

    ArtifactCard {
        kind: ImageKind::Agent,
        name: opts.agent.name.clone(),
        tag: opts.tag.to_string(),
        description: opts.agent.description.clone(),
        repo: opts.repo.to_string(),
        image: image.clone(),
        avatar_url,
        compose: opts.agent.compose.clone(),
        depends: Vec::new(),
        layers,
        secrets,
        skills,
        mcp,
        sandbox: CardSandboxCounts {
            network_allow,
            write_allow,
        },
        packages: Some(packages),
        hooks: Some(hooks),
        scripts: Some(scripts),
        files: Some(files),
        skill_details: Some(skill_details),
        mcp_servers: Some(mcp_servers),
        models_info,
        sandbox_rules: Some(sandbox_rules),
        harnesses: Some(opts.agent.harnesses.clone()),
        default_model,
        run_commands: Some(run_commands_for(ImageKind::Agent, &opts.agent.name, &image)),
        store_path: Some(opts.store_path.to_string()),
        materialize_store_path: opts.materialize_store_path.map(str::to_string),
        home_size_bytes: opts.home_size_bytes,
        system: None,
        systems: None,
        cache_url: Some(opts.cache_url.to_string()),
        nar_hash: opts.nar_hash.map(str::to_string),
        materialize_nar_hash: None,
        size_bytes: opts.size_bytes,
        size_mib: bytes_to_mib(opts.size_bytes),
        pulls: fake_pulls(&opts.agent.name, opts.tag),
        versions: opts.versions,
        published_at: now_iso8601(),
        pull_command: format!("rig pull {image}"),
        flake: None,
    }
}

/// Write `systems[system]` onto the card, keeping the previous top-level closure
/// when publishing a different architecture so the other arch's pullers still
/// see their paths. Port of `stampPublishedCard` in `nix-system.ts`.
pub fn stamp_published_card(
    mut card: ArtifactCard,
    system: NixSystem,
    closure: crate::core::card::CardSystemClosure,
    previous: Option<&ArtifactCard>,
) -> ArtifactCard {
    let systems = merge_card_systems(seed_systems(previous).as_ref(), system, closure);
    let previous_system = previous
        .and_then(|card| card.system.as_deref())
        .and_then(|raw| parse_nix_system(raw).ok());
    let keep_top = previous_system.is_some()
        && previous_system != Some(system)
        && previous.and_then(|card| card.store_path.as_ref()).is_some();

    if keep_top {
        let prev = previous.expect("keep_top implies a previous card");
        card.system = previous_system.map(|system| system.as_str().to_string());
        card.store_path = prev.store_path.clone();
        card.materialize_store_path = prev.materialize_store_path.clone();
        card.size_bytes = prev.size_bytes;
        card.size_mib = prev.size_mib;
        card.home_size_bytes = prev.home_size_bytes.or(card.home_size_bytes);
        card.layers = prev.layers.clone();
        card.systems = Some(systems);
        return card;
    }

    card.system = Some(system.as_str().to_string());
    card.systems = Some(systems);
    card
}

/// Insert or replace a catalog entry by name, then sort and restamp.
pub fn upsert_catalog_entry(catalog: &mut RepoCatalog, entry: RepoCatalogEntry) {
    let list = match entry.kind {
        ImageKind::Agent => &mut catalog.agents,
        ImageKind::Layer => &mut catalog.layers,
    };
    match list.iter().position(|existing| existing.name == entry.name) {
        Some(index) => list[index] = entry,
        None => list.push(entry),
    }
    list.sort_by(|a, b| a.name.cmp(&b.name));
    catalog.updated_at = now_iso8601();
}

/// A fresh catalog for a repository. `rig-core` owns the shape, so the runtime's
/// anonymous reader and `rig publish` build the same empty catalog.
pub fn empty_catalog(repo: &str) -> RepoCatalog {
    let mut catalog = rig_core::registry::catalog::empty_catalog(repo);
    catalog.updated_at = now_iso8601();
    catalog
}

/// Project a card down to the smaller catalog entry.
pub fn catalog_entry_from_card(card: &ArtifactCard) -> RepoCatalogEntry {
    RepoCatalogEntry {
        kind: card.kind,
        name: card.name.clone(),
        latest: card.tag.clone(),
        description: card.description.clone(),
        image: card.image.clone(),
        avatar_url: card.avatar_url.clone(),
        size_bytes: card.size_bytes,
        pulls: card.pulls,
        versions: card.versions.clone(),
        compose: Some(card.compose.clone()),
        depends: Some(card.depends.clone()),
        skills: Some(card.skills.clone()),
        packages: card.packages.clone(),
        mcp: Some(card.mcp.clone()),
    }
}

/// UTC now as `Date.prototype.toISOString()` (`YYYY-MM-DDTHH:MM:SS.mmmZ`).
pub fn now_iso8601() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    iso8601_from_millis(millis)
}

fn iso8601_from_millis(millis: u128) -> String {
    let secs = (millis / 1000) as i64;
    let millis = (millis % 1000) as u32;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn re_http() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)^https?://").unwrap())
}

fn re_github_pair() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^[^/]+/[^/]+$").unwrap())
}

fn re_store_hash() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^[0-9a-z]{32}-(.+)$").unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::card::{CardSystemLayer, CardSystems};
    use crate::core::nix_system::NixSystem;
    use crate::nix::eval::{FileSpec, Hook, ModelName, ModelProvider, Models, Script, Secret};

    fn layer(name: &str) -> LayerMeta {
        LayerMeta {
            name: name.to_string(),
            dir: format!("/workspace/layers/{name}"),
            ..LayerMeta::default()
        }
    }

    fn agent(name: &str, compose: Vec<&str>, layers: Vec<LayerMeta>) -> AgentMeta {
        AgentMeta {
            name: name.to_string(),
            description: String::new(),
            compose_declared: compose.iter().map(|s| s.to_string()).collect(),
            compose: compose.iter().map(|s| s.to_string()).collect(),
            layers: layers
                .into_iter()
                .map(|layer| (layer.name.clone(), layer))
                .collect(),
            ..AgentMeta::default()
        }
    }

    fn catalog(layers: Vec<LayerMeta>) -> Catalog {
        Catalog {
            layers: layers
                .into_iter()
                .map(|layer| (layer.name.clone(), layer))
                .collect(),
            ..Catalog::default()
        }
    }

    fn skill(name: &str, repo: Option<&str>, rev: Option<&str>) -> Skill {
        Skill {
            name: name.to_string(),
            repo: repo.map(str::to_string),
            rev: rev.map(str::to_string),
            skill: repo.map(|_| name.to_string()),
            ..Skill::default()
        }
    }

    #[test]
    fn package_label_strips_store_hash() {
        assert_eq!(
            package_label("/nix/store/abcdefghijklmnopqrstuvwxyz012345-gh-2.67.0"),
            "gh-2.67.0"
        );
        assert_eq!(package_label("opencode-0.4.1"), "opencode-0.4.1");
    }

    #[test]
    fn skill_source_url_links_github_pins() {
        assert_eq!(
            skill_source_url(Some("backnotprop/pstack"), Some("18e0e908")),
            Some("https://github.com/backnotprop/pstack/tree/18e0e908".to_string())
        );
        assert_eq!(skill_source_url(None, Some("x")), None);
    }

    #[test]
    fn layer_secrets_map_to_cards() {
        let mut source = layer("deepseek");
        source.secrets.insert(
            "DEEPSEEK_API_KEY".to_string(),
            Secret {
                description: "DeepSeek API token".to_string(),
                required: true,
                default: None,
                secret: true,
            },
        );
        source.secrets.insert(
            "GITLAB_HOST".to_string(),
            Secret {
                description: "GitLab host".to_string(),
                required: false,
                default: Some("gitlab.techtailors.net".to_string()),
                secret: false,
            },
        );
        assert_eq!(
            layer_secrets(&source),
            vec![
                CardSecret {
                    name: "DEEPSEEK_API_KEY".to_string(),
                    required: true,
                    description: Some("DeepSeek API token".to_string()),
                    default: None,
                    secret: true,
                },
                CardSecret {
                    name: "GITLAB_HOST".to_string(),
                    required: false,
                    description: Some("GitLab host".to_string()),
                    default: Some("gitlab.techtailors.net".to_string()),
                    secret: false,
                },
            ]
        );
    }

    #[test]
    fn iso8601_matches_to_iso_string_shape() {
        assert_eq!(iso8601_from_millis(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            iso8601_from_millis(1_786_060_800_123),
            "2026-08-07T00:00:00.123Z"
        );
    }

    #[test]
    fn fake_pulls_is_deterministic_and_in_range() {
        assert_eq!(fake_pulls("a", "b"), 7770);
        assert_eq!(fake_pulls("a", "b"), fake_pulls("a", "b"));
        assert!((120..9920).contains(&fake_pulls("devops", "latest")));
    }

    #[test]
    fn layer_card_omits_absent_optionals() {
        let source = layer("unslop");
        let card = build_layer_card(LayerCardOptions {
            root: Path::new("/tmp"),
            repo: "https://repo.slopkit.dev",
            layer: &source,
            tag: "latest",
            nar_hash: None,
            store_path: None,
            cache_url: "https://repo.slopkit.dev/cache",
            size_bytes: 0,
            versions: Vec::new(),
            flake: None,
        });
        assert!(card.store_path.is_none());
        assert_eq!(card.image, "https://repo.slopkit.dev/layers/unslop@latest");
        assert_eq!(card.pulls, fake_pulls("unslop", "latest"));

        // Serialized card.json must omit absent optionals (not emit null).
        let value = serde_json::to_value(&card).unwrap();
        let obj = value.as_object().unwrap();
        for key in [
            "storePath",
            "materializeStorePath",
            "homeSizeBytes",
            "system",
            "systems",
            "narHash",
            "materializeNarHash",
            "flake",
        ] {
            assert!(!obj.contains_key(key), "expected {key} to be omitted");
        }
        // TS always emits `defaultModel` (null) and the empty collections.
        assert_eq!(obj.get("defaultModel"), Some(&serde_json::Value::Null));
        assert_eq!(obj["packages"], serde_json::json!([]));
        assert_eq!(obj["hooks"], serde_json::json!([]));
        assert_eq!(obj["files"], serde_json::json!([]));
        assert_eq!(obj["skillDetails"], serde_json::json!([]));
        assert_eq!(obj["mcpServers"], serde_json::json!([]));
        assert_eq!(
            obj["modelsInfo"],
            serde_json::json!({ "default": null, "providers": [] })
        );
        assert_eq!(
            obj["sandboxRules"],
            serde_json::json!({ "networkAllow": [], "writeAllow": [] })
        );

        let with_root = build_layer_card(LayerCardOptions {
            root: Path::new("/tmp"),
            repo: "https://repo.slopkit.dev",
            layer: &source,
            tag: "latest",
            nar_hash: Some("sha256-x"),
            store_path: Some("/nix/store/aaa-unslop-root"),
            cache_url: "https://repo.slopkit.dev/cache",
            size_bytes: 0,
            versions: Vec::new(),
            flake: Some(CardFlake {
                url: "https://repo.slopkit.dev/layers/unslop@latest/flake.tar.gz".to_string(),
                nar_hash: "sha256-y".to_string(),
            }),
        });
        assert_eq!(
            with_root.store_path.as_deref(),
            Some("/nix/store/aaa-unslop-root")
        );
        let value = serde_json::to_value(&with_root).unwrap();
        let obj = value.as_object().unwrap();
        assert!(obj.contains_key("storePath"));
        assert!(obj.contains_key("narHash"));
        assert!(obj.contains_key("flake"));
    }

    #[test]
    fn agent_card_omits_models_info_without_default_model() {
        let gitlab = layer("gitlab");
        let no_model = agent("devops", vec!["gitlab"], vec![gitlab.clone()]);
        let card = build_agent_card(AgentCardOptions {
            root: Path::new("/tmp"),
            repo: "https://repo.slopkit.dev",
            agent: &no_model,
            catalog: &catalog(vec![gitlab.clone()]),
            tag: "latest",
            nar_hash: None,
            store_path: "/nix/store/aaa-root",
            materialize_store_path: None,
            cache_url: "https://repo.slopkit.dev/cache",
            size_bytes: 1,
            home_size_bytes: None,
            layer_refs: vec![layer_ref(
                "https://repo.slopkit.dev",
                "gitlab",
                "latest",
                "",
                None,
            )],
            versions: Vec::new(),
        });
        let value = serde_json::to_value(&card).unwrap();
        let obj = value.as_object().unwrap();
        // No default model: TS omits `modelsInfo` but keeps `"defaultModel": null`.
        assert!(!obj.contains_key("modelsInfo"));
        assert_eq!(obj.get("defaultModel"), Some(&serde_json::Value::Null));
        assert!(!obj.contains_key("materializeStorePath"));
        assert!(!obj.contains_key("homeSizeBytes"));
        assert!(!obj.contains_key("narHash"));
        assert!(!obj.contains_key("flake"));
        assert!(!obj.contains_key("system"));
        assert!(!obj.contains_key("systems"));
        // Agent cards always have a session-root store path.
        assert!(obj.contains_key("storePath"));

        let mut with_model = gitlab.clone();
        with_model.models = Models {
            default: Some("deepseek/deepseek-chat".to_string()),
            ..Models::default()
        };
        let agent_with_model = agent("devops", vec!["gitlab"], vec![with_model.clone()]);
        let card = build_agent_card(AgentCardOptions {
            root: Path::new("/tmp"),
            repo: "https://repo.slopkit.dev",
            agent: &agent_with_model,
            catalog: &catalog(vec![with_model]),
            tag: "latest",
            nar_hash: None,
            store_path: "/nix/store/aaa-root",
            materialize_store_path: None,
            cache_url: "https://repo.slopkit.dev/cache",
            size_bytes: 1,
            home_size_bytes: None,
            layer_refs: vec![layer_ref(
                "https://repo.slopkit.dev",
                "gitlab",
                "latest",
                "",
                None,
            )],
            versions: Vec::new(),
        });
        let value = serde_json::to_value(&card).unwrap();
        assert_eq!(value["defaultModel"], "deepseek/deepseek-chat");
        assert!(value.as_object().unwrap().contains_key("modelsInfo"));
    }

    #[test]
    fn minimal_agent_card_has_expected_fields() {
        let mut gitlab = layer("gitlab");
        gitlab.description = "GitLab forge".to_string();
        gitlab.packages =
            vec!["/nix/store/abcdefghijklmnopqrstuvwxyz012345-glab-1.53.0".to_string()];
        gitlab.skills = vec![skill(
            "gitlab",
            Some("backnotprop/pstack"),
            Some("18e0e908"),
        )];
        gitlab.hooks = vec![Hook {
            id: "tool.before".to_string(),
            command: "echo kit-hook:gitlab-tool-before".to_string(),
        }];
        gitlab.mcp.insert(
            "gitlab".to_string(),
            McpServer {
                command: "npx".to_string(),
                args: vec![
                    "-y".to_string(),
                    "@modelcontextprotocol/server-gitlab".to_string(),
                ],
                description: "GitLab MCP".to_string(),
                ..McpServer::default()
            },
        );

        let mut devops = agent("devops", vec!["gitlab"], vec![gitlab.clone()]);
        devops.description = "Cross-forge devops agent.".to_string();
        devops.avatar = Some("https://agency.slopkit.dev/avatars/richard.png".to_string());
        devops.harnesses = vec!["opencode".to_string(), "claude".to_string()];

        let card = build_agent_card(AgentCardOptions {
            root: Path::new("/tmp"),
            repo: "https://repo.slopkit.dev",
            agent: &devops,
            catalog: &catalog(vec![gitlab]),
            tag: "1.2.0",
            nar_hash: None,
            store_path: "/nix/store/aaa-kit-agent-devops-root",
            materialize_store_path: Some("/nix/store/bbb-kit-agent-devops"),
            cache_url: "https://repo.slopkit.dev/cache",
            size_bytes: 8 * 1024 * 1024,
            home_size_bytes: Some(25),
            layer_refs: vec![layer_ref(
                "https://repo.slopkit.dev",
                "gitlab",
                "1.2.0",
                "/nix/store/git-root",
                Some(500),
            )],
            versions: Vec::new(),
        });

        assert_eq!(card.kind, ImageKind::Agent);
        assert_eq!(card.description, "Cross-forge devops agent.");
        assert_eq!(
            card.avatar_url,
            "https://agency.slopkit.dev/avatars/richard.png"
        );
        assert_eq!(card.image, "https://repo.slopkit.dev/agents/devops@1.2.0");
        assert_eq!(card.compose, vec!["gitlab".to_string()]);
        assert_eq!(card.mcp, vec!["gitlab".to_string()]);
        assert_eq!(
            card.harnesses,
            Some(vec!["opencode".to_string(), "claude".to_string()])
        );
        assert_eq!(card.packages, Some(vec!["glab-1.53.0".to_string()]));
        assert_eq!(card.size_mib, 8.0);
        assert_eq!(card.home_size_bytes, Some(25));
        assert_eq!(
            card.materialize_store_path.as_deref(),
            Some("/nix/store/bbb-kit-agent-devops")
        );
        assert_eq!(
            card.pull_command,
            "rig pull https://repo.slopkit.dev/agents/devops@1.2.0"
        );
        assert_eq!(
            card.run_commands
                .as_ref()
                .unwrap()
                .iter()
                .map(|command| command.command.clone())
                .collect::<Vec<_>>(),
            run_commands_for(ImageKind::Agent, "devops", &card.image)
                .iter()
                .map(|command| command.command.clone())
                .collect::<Vec<_>>()
        );
        let detail = &card.layers[0];
        assert_eq!(detail.packages, Some(vec!["glab-1.53.0".to_string()]));
        assert_eq!(
            detail.hooks.as_ref().unwrap()[0].id,
            "tool.before".to_string()
        );
        assert!(detail.skills.as_ref().unwrap()[0]
            .url
            .as_deref()
            .unwrap()
            .contains("github.com/backnotprop/pstack"));
    }

    #[test]
    fn layer_card_golden_json() {
        let mut source = layer("base");
        source.description = "Base layer".to_string();
        source.scripts.insert(
            "hello".to_string(),
            Script {
                exec: "echo hi".to_string(),
            },
        );
        source.files = vec![FileSpec {
            path: "AGENTS.md".to_string(),
            source: "/nix/store/x".to_string(),
            mergeable: true,
        }];
        source.models = Models {
            default: Some("deepseek/deepseek-chat".to_string()),
            providers: [(
                "deepseek".to_string(),
                ModelProvider {
                    name: "DeepSeek".to_string(),
                    kind: "openai-compatible".to_string(),
                    base_url: Some("https://api.deepseek.com/v1".to_string()),
                    api_key_env: Some("DEEPSEEK_API_KEY".to_string()),
                    models: [(
                        "deepseek-chat".to_string(),
                        ModelName {
                            name: "DeepSeek Chat".to_string(),
                        },
                    )]
                    .into_iter()
                    .collect(),
                },
            )]
            .into_iter()
            .collect(),
        };

        let mut card = build_layer_card(LayerCardOptions {
            root: Path::new("/tmp"),
            repo: "https://repo.slopkit.dev",
            layer: &source,
            tag: "latest",
            nar_hash: None,
            store_path: Some("/nix/store/aaa-base-root"),
            cache_url: "https://repo.slopkit.dev/cache",
            size_bytes: 256 * 1024,
            versions: Vec::new(),
            flake: None,
        });
        card.published_at = "2026-10-02T00:00:00.000Z".to_string();

        let expected = serde_json::json!({
            "kind": "layer",
            "name": "base",
            "tag": "latest",
            "description": "Base layer",
            "repo": "https://repo.slopkit.dev",
            "image": "https://repo.slopkit.dev/layers/base@latest",
            "avatarUrl": "https://repo.slopkit.dev/layers/base@latest/avatar.svg",
            "compose": [],
            "depends": [],
            "layers": [],
            "secrets": [],
            "skills": [],
            "mcp": [],
            "sandbox": { "networkAllow": 0, "writeAllow": 0 },
            "packages": [],
            "hooks": [],
            "scripts": ["hello"],
            "files": ["AGENTS.md"],
            "skillDetails": [],
            "mcpServers": [],
            "modelsInfo": {
                "default": "deepseek/deepseek-chat",
                "providers": [{ "name": "DeepSeek", "kind": "openai-compatible", "models": ["DeepSeek Chat"] }]
            },
            "sandboxRules": { "networkAllow": [], "writeAllow": [] },
            "harnesses": [],
            "defaultModel": "deepseek/deepseek-chat",
            "runCommands": [
                { "label": "Pull", "command": "rig pull https://repo.slopkit.dev/layers/base@latest" },
                { "label": "Inspect", "command": "rig inspect base" }
            ],
            "storePath": "/nix/store/aaa-base-root",
            "cacheUrl": "https://repo.slopkit.dev/cache",
            "sizeBytes": 262144,
            "sizeMiB": 0.3,
            "pulls": 8611,
            "versions": [],
            "publishedAt": "2026-10-02T00:00:00.000Z",
            "pullCommand": "rig pull https://repo.slopkit.dev/layers/base@latest"
        });

        assert_eq!(serde_json::to_value(&card).unwrap(), expected);
    }

    #[test]
    fn retarget_card_rewrites_latest_fields() {
        let card = ArtifactCard {
            kind: ImageKind::Agent,
            name: "devops".to_string(),
            tag: "1.2.0".to_string(),
            repo: "https://repo.slopkit.dev".to_string(),
            image: "https://repo.slopkit.dev/agents/devops@1.2.0".to_string(),
            avatar_url: "https://repo.slopkit.dev/agents/devops@1.2.0/avatar.svg".to_string(),
            pull_command: "rig pull https://repo.slopkit.dev/agents/devops@1.2.0".to_string(),
            run_commands: Some(run_commands_for(
                ImageKind::Agent,
                "devops",
                "https://repo.slopkit.dev/agents/devops@1.2.0",
            )),
            flake: Some(CardFlake {
                url: "https://repo.slopkit.dev/agents/devops@1.2.0/flake.tar.gz".to_string(),
                nar_hash: "sha256-x".to_string(),
            }),
            ..ArtifactCard::default()
        };

        let latest = retarget_card(&card, "latest");
        assert_eq!(latest.tag, "latest");
        assert_eq!(
            latest.image,
            "https://repo.slopkit.dev/agents/devops@latest"
        );
        assert_eq!(
            latest.avatar_url,
            "https://repo.slopkit.dev/agents/devops@latest/avatar.svg"
        );
        assert_eq!(
            latest.pull_command,
            "rig pull https://repo.slopkit.dev/agents/devops@latest"
        );
        assert_eq!(
            latest.flake.as_ref().unwrap().url,
            "https://repo.slopkit.dev/agents/devops@latest/flake.tar.gz"
        );
        assert_eq!(latest.flake.as_ref().unwrap().nar_hash, "sha256-x");
        assert!(latest
            .run_commands
            .as_ref()
            .unwrap()
            .iter()
            .all(|command| command.label != "Pull"
                || command.command == "rig pull https://repo.slopkit.dev/agents/devops@latest"));
        // The source tag is left untouched.
        assert_eq!(card.tag, "1.2.0");
    }

    #[test]
    fn stamp_published_card_merges_systems_and_keeps_other_arch_top_level() {
        let previous = ArtifactCard {
            kind: ImageKind::Layer,
            name: "base".to_string(),
            tag: "latest".to_string(),
            system: Some("x86_64-linux".to_string()),
            store_path: Some("/nix/store/x86-root".to_string()),
            size_bytes: 100,
            size_mib: 0.0,
            layers: vec![CardLayerRef {
                name: "base".to_string(),
                store_path: Some("/nix/store/x86-base".to_string()),
                size_bytes: Some(50),
                ..CardLayerRef::default()
            }],
            ..ArtifactCard::default()
        };
        let fresh = ArtifactCard {
            kind: ImageKind::Layer,
            name: "base".to_string(),
            tag: "latest".to_string(),
            store_path: Some("/nix/store/arm-root".to_string()),
            size_bytes: 200,
            ..ArtifactCard::default()
        };
        let mut layers = BTreeMap::new();
        layers.insert(
            "base".to_string(),
            CardSystemLayer {
                store_path: Some("/nix/store/arm-base".to_string()),
                size_bytes: Some(90),
            },
        );
        let closure = crate::core::card::CardSystemClosure {
            store_path: Some("/nix/store/arm-root".to_string()),
            size_bytes: Some(200),
            layers: Some(layers),
            ..crate::core::card::CardSystemClosure::default()
        };

        let stamped =
            stamp_published_card(fresh, NixSystem::Aarch64Linux, closure, Some(&previous));

        assert_eq!(stamped.system.as_deref(), Some("x86_64-linux"));
        assert_eq!(stamped.store_path.as_deref(), Some("/nix/store/x86-root"));
        assert_eq!(stamped.size_bytes, 100);
        assert_eq!(
            stamped.layers[0].store_path.as_deref(),
            Some("/nix/store/x86-base")
        );
        let systems = stamped.systems.as_ref().unwrap();
        assert_eq!(
            systems["x86_64-linux"].store_path.as_deref(),
            Some("/nix/store/x86-root")
        );
        assert_eq!(
            systems["aarch64-linux"].store_path.as_deref(),
            Some("/nix/store/arm-root")
        );
    }

    #[test]
    fn stamp_published_card_same_arch_replaces_top_level() {
        let previous = ArtifactCard {
            kind: ImageKind::Layer,
            name: "base".to_string(),
            tag: "latest".to_string(),
            system: Some("x86_64-linux".to_string()),
            store_path: Some("/nix/store/old-x86-root".to_string()),
            size_bytes: 100,
            ..ArtifactCard::default()
        };
        let fresh = ArtifactCard {
            kind: ImageKind::Layer,
            name: "base".to_string(),
            tag: "latest".to_string(),
            store_path: Some("/nix/store/new-x86-root".to_string()),
            size_bytes: 150,
            ..ArtifactCard::default()
        };
        let closure = crate::core::card::CardSystemClosure {
            store_path: Some("/nix/store/new-x86-root".to_string()),
            size_bytes: Some(150),
            ..crate::core::card::CardSystemClosure::default()
        };

        let stamped = stamp_published_card(fresh, NixSystem::X86_64Linux, closure, Some(&previous));
        assert_eq!(stamped.system.as_deref(), Some("x86_64-linux"));
        assert_eq!(
            stamped.store_path.as_deref(),
            Some("/nix/store/new-x86-root")
        );
        let systems: &CardSystems = stamped.systems.as_ref().unwrap();
        assert_eq!(
            systems["x86_64-linux"].store_path.as_deref(),
            Some("/nix/store/new-x86-root")
        );
    }

    #[test]
    fn catalog_upsert_sorts_and_replaces() {
        let mut repo = empty_catalog("https://repo.slopkit.dev");
        let mut beta = ArtifactCard {
            kind: ImageKind::Layer,
            name: "beta".to_string(),
            tag: "latest".to_string(),
            ..ArtifactCard::default()
        };
        beta.size_bytes = 1;
        upsert_catalog_entry(&mut repo, catalog_entry_from_card(&beta));
        let mut alpha = ArtifactCard {
            kind: ImageKind::Layer,
            name: "alpha".to_string(),
            tag: "latest".to_string(),
            ..ArtifactCard::default()
        };
        alpha.size_bytes = 2;
        upsert_catalog_entry(&mut repo, catalog_entry_from_card(&alpha));
        assert_eq!(
            repo.layers
                .iter()
                .map(|entry| entry.name.clone())
                .collect::<Vec<_>>(),
            vec!["alpha".to_string(), "beta".to_string()]
        );

        beta.size_bytes = 9;
        upsert_catalog_entry(&mut repo, catalog_entry_from_card(&beta));
        assert_eq!(repo.layers.len(), 2);
        assert_eq!(repo.layers[1].size_bytes, 9);
    }

    #[test]
    fn object_prefix_includes_s3_bucket_prefix() {
        let reference = ImageRef {
            repo: "s3://bucket/prefix".to_string(),
            kind: ImageKind::Layer,
            name: "base".to_string(),
            tag: "latest".to_string(),
        };
        assert_eq!(object_prefix(&reference), "prefix/layers/base@latest");
        assert_eq!(
            website_url(&reference),
            "https://bucket.s3.amazonaws.com/prefix/layers/base@latest"
        );
    }

    #[test]
    fn detail_from_layer_returns_input_when_missing() {
        let reference = layer_ref(
            "https://repo.slopkit.dev",
            "ghost",
            "latest",
            "/nix/store/ghost",
            Some(5),
        );
        assert_eq!(
            detail_from_layer(Path::new("/tmp"), reference.clone(), None),
            reference
        );
    }

    #[test]
    fn avatar_file_prefers_generated_png() {
        let dir = std::env::temp_dir().join(format!("rig-card-avatar-{}", std::process::id()));
        let avatars = dir.join("assets").join("avatars");
        std::fs::create_dir_all(&avatars).unwrap();
        std::fs::write(avatars.join("avatar-png.png"), b"x").unwrap();
        assert_eq!(avatar_file(&dir, "png"), "avatar.png");
        assert_eq!(avatar_file(&dir, "missing"), "avatar.svg");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn repo_hosted_avatar_detects_host() {
        assert!(is_repo_hosted_avatar(
            "https://repo.slopkit.dev/agents/x@latest/avatar.svg",
            "https://repo.slopkit.dev"
        ));
        assert!(!is_repo_hosted_avatar(
            "https://agency.slopkit.dev/avatars/x.png",
            "https://repo.slopkit.dev"
        ));
        assert!(!is_repo_hosted_avatar(
            "https://repo.slopkit.dev/x",
            "s3://bucket"
        ));
    }

    #[test]
    fn sandbox_rule_label_prefers_domain_then_ip_then_cidr() {
        assert_eq!(
            sandbox_rule_label(&SandboxRule {
                domain: Some("a.com".to_string()),
                ip: Some("1.2.3.4".to_string()),
                cidr: Some("10.0.0.0/8".to_string()),
            }),
            "a.com"
        );
        assert_eq!(
            sandbox_rule_label(&SandboxRule {
                domain: None,
                ip: Some("1.2.3.4".to_string()),
                cidr: None,
            }),
            "1.2.3.4"
        );
        assert_eq!(sandbox_rule_label(&SandboxRule::default()), "allow");
    }
}
