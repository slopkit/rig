use std::path::PathBuf;

use clap::{ArgAction, Args, Parser, Subcommand, ValueEnum};

use crate::core::output::ColorChoice;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ColorWhen {
    Auto,
    Always,
    Never,
}

impl From<ColorWhen> for ColorChoice {
    fn from(value: ColorWhen) -> Self {
        match value {
            ColorWhen::Auto => ColorChoice::Auto,
            ColorWhen::Always => ColorChoice::Always,
            ColorWhen::Never => ColorChoice::Never,
        }
    }
}

#[derive(Debug, Args)]
pub struct GlobalArgs {
    /// Print machine-readable JSON instead of human text.
    #[arg(long, global = true)]
    pub json: bool,

    /// Colorize output.
    #[arg(long, global = true, value_enum, default_value = "auto")]
    pub color: ColorWhen,

    /// Increase log verbosity (repeatable).
    #[arg(short = 'v', long, global = true, action = ArgAction::Count)]
    pub verbose: u8,

    /// Suppress human output.
    #[arg(short = 'q', long, global = true)]
    pub quiet: bool,
}

#[derive(Debug, Parser)]
#[command(
    name = "rig",
    about = "SlopKit Rig CLI",
    disable_version_flag = true,
    disable_help_subcommand = true
)]
pub struct Cli {
    #[command(flatten)]
    pub global: GlobalArgs,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Print release version, build date, and commit.
    Version,
    /// Show help, optionally for one command.
    Help {
        #[arg(value_name = "COMMAND")]
        command: Option<String>,
    },
    /// Generate a shell completion script.
    Completion {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },

    /// Create and scaffold workspaces.
    Workspace {
        #[command(subcommand)]
        cmd: WorkspaceCmd,
    },
    /// Work with layers.
    Layer {
        #[command(subcommand)]
        cmd: LayerCmd,
    },
    /// Work with agents.
    Agent {
        #[command(subcommand)]
        cmd: AgentCmd,
    },
    /// Run and inspect sessions.
    Session {
        #[command(subcommand)]
        cmd: SessionCmd,
    },
    /// Manage the local runtime.
    Runtime {
        #[command(subcommand)]
        cmd: RuntimeCmd,
    },
    /// The runners this machine talks to: add, list, remove, pick the default.
    Runner {
        #[command(subcommand)]
        cmd: RunnerCmd,
    },
    /// Remove published artifacts or dead tags from a registry.
    Repo {
        #[command(subcommand)]
        cmd: RepoCmd,
    },
    /// Preview business cards locally.
    Card {
        #[command(subcommand)]
        cmd: CardCmd,
    },
    /// Diagnose secrets.
    Secrets {
        #[command(subcommand)]
        cmd: SecretsCmd,
    },
    /// Runtime tokens (JWT): mint, list, show, revoke, and their secret bags.
    Token {
        #[command(subcommand)]
        cmd: TokenCmd,
    },
    /// Show or change configuration.
    Config {
        #[command(subcommand)]
        cmd: ConfigCmd,
    },
    /// Make this Linux host a rig box: the runtime as a service, with add-ons.
    #[command(name = "box")]
    RigBox {
        #[command(subcommand)]
        cmd: BoxCmd,
    },

    /// Show metadata for a layer or agent ref/path.
    Inspect {
        #[arg(value_name = "REF")]
        reference: String,
    },
    /// Download an agent or layer into the local store.
    Pull {
        #[arg(value_name = "REF")]
        reference: String,
    },
    /// Build NARs and publish an artifact, or bulk-publish a catalog.
    Publish {
        #[command(flatten)]
        args: PublishArgs,
    },
    /// Serve an ACP agent over stdio for an editor (T3 Code, Zed, ...).
    Acp {
        /// Agent image every session runs. Without it, the editor's model
        /// picker offers the runner's agents (`[acp] agents` in the runner's
        /// config, else every agent built or pulled there).
        #[arg(long)]
        agent: Option<String>,
        /// Serve one existing session instead of creating them.
        #[arg(long, value_name = "SESSION")]
        session: Option<String>,
        /// Work in a runtime-side directory instead of binding the editor's
        /// path: persistent:NAME or clone:URL[#REF].
        #[arg(long, value_name = "KIND:ARG")]
        workdir: Option<String>,
        /// Clone depth for `--workdir clone:…`; 0 fetches the full history.
        #[arg(long = "clone-depth", value_name = "N")]
        clone_depth: Option<u32>,
        /// Runtime URL, or a name saved by `rig runtime login`.
        #[arg(long)]
        runtime: Option<String>,
        /// Redeem a connect ticket from the runtime page, save the runtime, print
        /// the editor entry, and exit.
        #[arg(long, value_name = "TICKET")]
        ticket: Option<String>,
        /// Editor to configure with `--ticket`: zed, t3, or none.
        #[arg(long, value_name = "EDITOR")]
        editor: Option<String>,
        /// The `rig://` link the runtime page hands out. Implies `--ticket`.
        #[arg(long, value_name = "URI")]
        link: Option<String>,
    },
    /// Transport shim for `autobahn`: speaks the little of `ssh` it uses.
    ///
    /// Hidden because nobody types it. `rig acp` writes a script that points
    /// `AUTOBAHN_SSH` here.
    #[command(hide = true)]
    AcpRsh {
        #[arg(long, value_name = "SESSION")]
        session: String,
        /// Runtime URL, or a name saved by `rig runtime login`.
        #[arg(long)]
        runtime: Option<String>,
        /// The `ssh` argv Autobahn would have passed.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        argv: Vec<String>,
    },
    /// Run an agent: reuse, resume, or create its session, then chat or stream a turn.
    ///
    /// With a prompt (or piped stdin) it runs one headless turn: the reply on
    /// stdout, tool calls and progress on stderr. In a terminal without a
    /// prompt it opens a chat. Exit codes: 0 done, 1 failed, 2 usage, 130
    /// cancelled.
    Run {
        /// `agent[:tag][@runner][/session]`, a registry ref, or a session name.
        #[arg(value_name = "ADDRESS")]
        address: String,
        /// The turn to run. Without one, piped stdin is the prompt. Put text
        /// that starts with `-` after `--`.
        #[arg(value_name = "PROMPT")]
        prompt: Vec<String>,
        /// Create or resume the session and print its address, without a turn.
        #[arg(short = 'd', long)]
        detach: bool,
        /// Start a new session even when one with the agent's name exists.
        #[arg(long)]
        new: bool,
        /// Session name; an existing session with it is reused.
        #[arg(long)]
        name: Option<String>,
        /// Workdir for a new session: host:PATH, clone:URL[#REF], persistent:NAME.
        /// Default: cwd at the same path on a local runtime, a per-project
        /// directory on a remote one.
        #[arg(long, value_name = "KIND:ARG")]
        workdir: Option<String>,
        /// Clone depth for `--workdir clone:…`; 0 fetches the full history.
        #[arg(long = "clone-depth", value_name = "N")]
        clone_depth: Option<u32>,
        /// Image fetch: missing (inventory first), always (registry), never
        /// (offline). Default: missing for a digest pin, registry first with
        /// an offline fallback for a tag.
        #[arg(long, value_name = "POLICY", value_parser = crate::cli::commands::run::parse_pull)]
        pull: Option<rig_core::registry::pull::PullPolicy>,
        #[arg(long)]
        backend: Option<String>,
        /// Runtime URL, or a name saved by `rig runtime login` (or use @runner).
        #[arg(long)]
        runtime: Option<String>,
    },
    /// Print a session's transcript; `-f` follows it.
    Logs {
        #[arg(value_name = "SESSION")]
        target: String,
        #[arg(short = 'f', long)]
        follow: bool,
        /// Show the Process stream (stdout/stderr) instead of the transcript.
        #[arg(long)]
        process: bool,
        #[arg(long)]
        runtime: Option<String>,
    },
    /// Attach stdin/stdout to a session's agent process.
    Attach {
        #[arg(value_name = "SESSION")]
        target: String,
        #[arg(long)]
        runtime: Option<String>,
    },
    /// Attach to a session shell. `.` or a path (`/…`, `./…`, `../…`) opens
    /// the session working in that directory, resuming it when needed.
    Shell {
        #[arg(value_name = "SESSION|PATH")]
        target: String,
        #[arg(long)]
        script: Option<String>,
        #[arg(long)]
        runtime: Option<String>,
        #[arg(long = "raw-secrets")]
        raw_secrets: bool,
    },
    /// Delete local rig state.
    Nuke {
        #[arg(long)]
        confirm: bool,
    },
    /// Download and run the latest installer.
    Update,
}

#[derive(Debug, Subcommand)]
pub enum WorkspaceCmd {
    /// Create an empty rig workspace.
    New {
        #[arg(value_name = "DIR")]
        dir: Option<String>,
    },
    /// Update the workspace and every `agents/*` flake input.
    Update {
        /// Input to update; all inputs when omitted.
        #[arg(long)]
        input: Option<String>,
        /// Pin `--input` to this flake ref.
        #[arg(long = "ref")]
        reference: Option<String>,
        /// Only update the workspace root flake, not `agents/*`.
        #[arg(long)]
        no_agents: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum LayerCmd {
    /// Scaffold a new layer.
    New { name: String },
    /// List catalog and/or pulled layers.
    List {
        #[arg(long, conflicts_with = "pulled")]
        catalog: bool,
        #[arg(long, conflicts_with = "catalog")]
        pulled: bool,
    },
    /// Pull a published layer and add it to the workspace.
    Add {
        #[arg(value_name = "REF")]
        reference: String,
    },
    /// Delete a pulled layer.
    Remove {
        #[arg(value_name = "REF")]
        reference: String,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        runtime: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum AgentCmd {
    /// Scaffold a new agent.
    New { name: String },
    /// List catalog and/or pulled agents.
    List {
        #[arg(long, conflicts_with = "pulled")]
        catalog: bool,
        #[arg(long, conflicts_with = "catalog")]
        pulled: bool,
    },
    /// Build an agent with Nix.
    Build {
        #[arg(value_name = "AGENT")]
        agent: String,
        #[arg(long)]
        harness: Option<String>,
        #[arg(long)]
        system: Option<String>,
    },
    /// Write an agent image to one file (an OCI image-layout tar).
    ///
    /// The file carries the image's whole closure and its card; `rig agent
    /// import` or `rig run ./file.rig` on another machine runs it offline.
    Export {
        /// A pulled image (`deepwriter:v2`, `name#sha256:…`) or a workspace agent.
        #[arg(value_name = "REF")]
        reference: String,
        /// The file to write.
        #[arg(short = 'o', long = "output", value_name = "FILE")]
        output: PathBuf,
        /// Comma-separated systems to include (default: this host's).
        #[arg(long, value_name = "SYSTEMS")]
        system: Option<String>,
        /// Also include an image `docker load` / `podman load` can run: the
        /// closure grouped under Docker's layer cap, a root filesystem, and
        /// the agent's work service as entrypoint. It runs without the rig
        /// runtime's sandbox, secrets, sessions or triggers.
        #[arg(long)]
        runnable: bool,
    },
    /// Push an agent image to an OCI registry (`oci://host/repo:tag`).
    ///
    /// Blobs the registry already has are not sent, so two agents that share
    /// glibc share its layer. Credentials come from `RIG_REGISTRY_USERNAME` /
    /// `RIG_REGISTRY_PASSWORD`, else `docker login` / `podman login`.
    Push {
        /// A pulled image or a workspace agent.
        #[arg(value_name = "REF")]
        reference: String,
        /// The registry ref to write, `oci://ghcr.io/acme/deepwriter:v2`.
        #[arg(value_name = "OCI_REF")]
        target: String,
        /// Comma-separated systems to include (default: this host's).
        #[arg(long, value_name = "SYSTEMS")]
        system: Option<String>,
        /// Also push a container image under the same tag, for `docker run`.
        #[arg(long)]
        runnable: bool,
    },
    /// Add an image file to the local store and inventory.
    Import {
        #[arg(value_name = "FILE")]
        file: PathBuf,
    },
    /// Delete a pulled agent.
    Remove {
        #[arg(value_name = "REF")]
        reference: String,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        runtime: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum SessionCmd {
    /// Create a session.
    Create {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        backend: Option<String>,
        #[arg(long)]
        prompt: Option<String>,
        /// Workdir: host:PATH, clone:URL[#REF], or persistent:NAME.
        #[arg(long, value_name = "KIND:ARG")]
        workdir: Option<String>,
        /// Clone depth for `--workdir clone:…`; 0 fetches the full history.
        #[arg(long = "clone-depth", value_name = "N")]
        clone_depth: Option<u32>,
        /// Image fetch: missing (inventory first), always (registry), never
        /// (offline). Default: missing for a digest pin, registry first with
        /// an offline fallback for a tag.
        #[arg(long, value_name = "POLICY", value_parser = crate::cli::commands::run::parse_pull)]
        pull: Option<rig_core::registry::pull::PullPolicy>,
        #[arg(long)]
        runtime: Option<String>,
    },
    /// Run one turn in an existing session and stream it.
    Prompt {
        target: String,
        /// The turn's text. Without it, piped stdin is the prompt.
        #[arg(value_name = "TEXT")]
        text: Vec<String>,
        #[arg(long)]
        runtime: Option<String>,
    },
    /// List sessions.
    List {
        #[arg(long)]
        archived: bool,
        #[arg(long)]
        all: bool,
        #[arg(long)]
        runtime: Option<String>,
    },
    /// Show one session.
    Get {
        target: String,
        #[arg(long)]
        runtime: Option<String>,
    },
    /// Suspend a session.
    Suspend {
        target: String,
        #[arg(long)]
        runtime: Option<String>,
    },
    /// Resume a session.
    Resume {
        target: String,
        #[arg(long)]
        runtime: Option<String>,
    },
    /// Write a session to an encrypted overlay file: its conversation, home,
    /// workdir, transcript, secrets and added store paths, on top of its base
    /// image, which the file names by digest but does not contain.
    ///
    /// Waits for the running turn to finish. `rig run <file>` continues it.
    Export {
        target: String,
        /// The file to write.
        #[arg(short = 'o', long = "output", value_name = "FILE")]
        output: std::path::PathBuf,
        /// Also encrypt to: `ssh-ed25519 …`, `ssh-rsa …`, `age1…`,
        /// `github:<user>`, `gitlab:<user>`. Your own `~/.ssh/*.pub` keys are
        /// always included.
        #[arg(long = "to", value_name = "RECIPIENT")]
        to: Vec<String>,
        /// Snapshot now instead of waiting for the running turn; the
        /// interrupted turn travels as a pending turn.
        #[arg(long)]
        now: bool,
        #[arg(long)]
        runtime: Option<String>,
    },
    /// Export a session and push the encrypted overlay to an OCI registry
    /// (`oci://ghcr.io/me/review-42:snap1`).
    Push {
        target: String,
        #[arg(value_name = "OCI_REF")]
        destination: String,
        /// Also encrypt to these recipients (see `rig session export`).
        #[arg(long = "to", value_name = "RECIPIENT")]
        to: Vec<String>,
        #[arg(long)]
        now: bool,
        #[arg(long)]
        runtime: Option<String>,
    },
    /// Move a session to another runner: export it, continue it there, and
    /// stop it here once the copy is up.
    ///
    /// The overlay travels encrypted to your own keys and is decrypted on
    /// this machine; the target pulls the base image by digest.
    Move {
        target: String,
        /// Where to: `@name` (saved with `rig runtime login`), `@local`, or
        /// `@[https://…]`.
        #[arg(value_name = "@RUNNER")]
        runner: String,
        /// Snapshot now instead of waiting for the running turn.
        #[arg(long)]
        now: bool,
        /// Leave the source session running.
        #[arg(long)]
        keep: bool,
        /// The runtime the session is on now.
        #[arg(long)]
        runtime: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum RunnerCmd {
    /// Add a runner: pin its identity and log in through its web UI.
    ///
    /// `rig runner add prod rig.acme.dev` prints a code and opens the
    /// runner's approval page; once an operator approves it, rig saves a
    /// token. `--token` skips the login (CI, or a runner without one).
    Add {
        name: String,
        /// `https://…`, or a bare host.
        url: String,
        #[arg(long)]
        token: Option<String>,
        /// Make it the default runner.
        #[arg(long)]
        default: bool,
    },
    /// List saved runners; `*` marks the default.
    #[command(alias = "list")]
    Ls,
    /// Forget a runner and revoke its token there.
    Rm {
        name: String,
        /// Leave the token valid on the runner.
        #[arg(long)]
        keep_token: bool,
    },
    /// Make a saved runner the default.
    Default { name: String },
    /// Check a runner: its identity against the pinned one, version, sessions.
    Show { name: String },
    /// Bridge stdio to this host's runtime socket. `ssh host rig runner
    /// dial-stdio` is how an SSH runner is reached through the host's sshd.
    #[command(hide = true)]
    DialStdio,
}

#[derive(Debug, Subcommand)]
pub enum RuntimeCmd {
    /// Start the local runtime.
    Start {
        #[arg(long)]
        port: Option<u16>,
        #[arg(long, short = 'f')]
        foreground: bool,
    },
    /// Restart the background runtime.
    Restart,
    /// Stop the background runtime.
    Stop,
    /// Show whether the runtime is up.
    Status,
    /// Run garbage collection now.
    Gc,
}

#[derive(Debug, Subcommand)]
pub enum BoxCmd {
    /// Set up this host (not NixOS: use `services.rig-box` there). Each step
    /// is checked first, skipped when done, and asked for before it changes
    /// anything.
    Setup {
        /// Answer yes to every question (scripts, CI). Root-only steps are
        /// still printed, never run.
        #[arg(long, short = 'y')]
        yes: bool,
        /// Agents editors are offered, written to `[acp] agents` in the rig
        /// config. Comma-separated or repeated.
        #[arg(long, value_name = "AGENT,...")]
        agents: Vec<String>,
        /// Also set up an add-on beside the runtime: `t3-env` (T3 Code, with
        /// a "Rig" provider). One set up here before is included anyway.
        #[arg(long, value_name = "ADD-ON", value_delimiter = ',')]
        with: Vec<String>,
        /// A setting of an add-on. `t3-env`: `hostname`, `connect-for`,
        /// `version`.
        #[arg(long, value_name = "KEY=VALUE")]
        set: Vec<String>,
    },
    /// Show each setup step's state.
    Status {
        /// Also show an add-on that is not set up here.
        #[arg(long, value_name = "ADD-ON", value_delimiter = ',')]
        with: Vec<String>,
    },
    /// Make sure an add-on's runtime token (`~/.config/rig/box-runtime-token`)
    /// is a scoped JWT the runtime accepts; mint one with the administrative
    /// token when it is not. The new token takes over the old one's sessions.
    Token {
        /// The box runtime (default `http://127.0.0.1:$RIG_RUNTIME_PORT`, 7443).
        #[arg(long, value_name = "URL")]
        url: Option<String>,
        /// The administrative token's file (default `~/.config/rig/box-admin-token`).
        #[arg(long = "admin-token-file", value_name = "PATH")]
        admin_token_file: Option<std::path::PathBuf>,
        /// The add-on's token file (default `~/.config/rig/box-runtime-token`).
        #[arg(long = "token-file", value_name = "PATH")]
        token_file: Option<std::path::PathBuf>,
        /// The token's label (default `box on <hostname>`).
        #[arg(long, value_name = "TEXT")]
        label: Option<String>,
        /// Seconds to wait for the runtime to answer.
        #[arg(long, value_name = "SECS", default_value_t = 60)]
        wait: u64,
    },
}

#[derive(Debug, Subcommand)]
pub enum RepoCmd {
    /// Delete a published artifact from a registry.
    Remove {
        target: String,
        #[arg(long)]
        repo: Option<String>,
        #[arg(long = "dry-run")]
        dry_run: bool,
    },
    /// Drop catalog tags whose card is missing from the repo home and cards.
    Prune {
        #[arg(long)]
        repo: Option<String>,
        #[arg(long = "dry-run")]
        dry_run: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum CardCmd {
    /// Serve business cards locally.
    Serve {
        #[arg(long)]
        port: Option<u16>,
    },
}

#[derive(Debug, Subcommand)]
pub enum SecretsCmd {
    /// Run the secretspec check for an agent.
    Check { agent: String },
}

#[derive(Debug, Subcommand)]
pub enum TokenCmd {
    /// Mint a token. With the runner's administrative token it is a root;
    /// with a token holding tokens:mint it is a child no wider than that one,
    /// starting with a copy of its secret bag.
    Mint {
        /// Who or what holds it (`agency acme reviewer`).
        #[arg(long)]
        label: Option<String>,
        /// A scope to grant (repeat). Default: the minter's, less
        /// tokens:mint and secrets:write.
        #[arg(long = "scope", value_name = "SCOPE")]
        scopes: Vec<String>,
        /// An agent the token may create sessions of (repeat). Default: the
        /// minter's list, or every agent.
        #[arg(long = "agent", value_name = "AGENT")]
        agents: Vec<String>,
        /// Lifetime: `90s`, `15m`, `12h`, `30d`. Default: the minter's expiry,
        /// or none.
        #[arg(long, value_name = "DURATION", value_parser = parse_ttl)]
        ttl: Option<i64>,
        /// Bind the token to one session.
        #[arg(long, value_name = "ID")]
        session: Option<String>,
        /// Start with an empty bag instead of a copy of the minter's.
        #[arg(long)]
        empty_bag: bool,
        #[arg(long)]
        runtime: Option<String>,
    },
    /// List the tokens you can see, with secret names (never values).
    List {
        #[arg(long)]
        runtime: Option<String>,
    },
    /// Show one token: scopes, agents, expiry, parent, secret names.
    Show {
        id: String,
        #[arg(long)]
        runtime: Option<String>,
    },
    /// Revoke a token and every token it minted. The sessions they created
    /// are stopped and archived.
    Revoke {
        id: String,
        #[arg(long)]
        runtime: Option<String>,
    },
    /// Write or remove values in a token's secret bag.
    Secrets {
        #[command(subcommand)]
        cmd: TokenSecretsCmd,
    },
}

#[derive(Debug, Subcommand)]
pub enum TokenSecretsCmd {
    /// Set NAME in token ID's bag. The value comes from stdin, or from
    /// --from-file, never from the command line.
    Set {
        id: String,
        name: String,
        /// Read the value from this file (a Codex auth.json, say).
        #[arg(long, value_name = "PATH")]
        from_file: Option<PathBuf>,
        #[arg(long)]
        runtime: Option<String>,
    },
    /// Remove NAME from token ID's bag.
    Unset {
        id: String,
        name: String,
        #[arg(long)]
        runtime: Option<String>,
    },
}

/// `90s`, `15m`, `12h`, `30d` (or bare seconds) in milliseconds.
pub fn parse_ttl(text: &str) -> Result<i64, String> {
    let text = text.trim();
    let (number, unit) = match text.char_indices().find(|(_, c)| !c.is_ascii_digit()) {
        Some((at, _)) => text.split_at(at),
        None => (text, "s"),
    };
    let number: i64 = number
        .parse()
        .map_err(|_| format!("{text:?} is not a duration like 30d, 12h, 15m or 90s"))?;
    let unit_ms = match unit {
        "s" => 1_000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => return Err(format!("{text:?}: the unit is one of s, m, h, d")),
    };
    match number.checked_mul(unit_ms) {
        Some(ms) if ms > 0 => Ok(ms),
        _ => Err(format!("{text:?} is not a positive duration")),
    }
}

#[derive(Debug, Subcommand)]
pub enum ConfigCmd {
    /// Show or change anonymous telemetry.
    Analytics { action: Option<String> },
}

#[derive(Debug, Args)]
pub struct PublishArgs {
    /// Images to publish. Several share one evaluation and one set of tags.
    #[arg(value_name = "REF")]
    pub references: Vec<String>,
    /// Source directory of a single image that is not in this workspace.
    #[arg(long, value_name = "DIR", conflicts_with = "all")]
    pub path: Option<String>,
    /// Publish every catalog layer then agent. `REF` is the repository.
    #[arg(long)]
    pub all: bool,
    /// Tag to write; a tag never implies `:latest`. Repeat to write several.
    /// Default: the tag in `REF`, or `latest`.
    #[arg(long = "tag", value_name = "TAG")]
    pub tags: Vec<String>,
    #[arg(long)]
    pub system: Option<String>,
}
