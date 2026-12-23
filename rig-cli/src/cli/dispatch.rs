use clap::Parser;

use crate::cli::args::{
    AgentCmd, BoxCmd, CardCmd, Cli, Command, LayerCmd, RepoCmd, SecretsCmd, WorkspaceCmd,
};
use crate::cli::commands::catalog::{self, ArtifactKind};
use crate::cli::commands::inspect;
use crate::cli::commands::new;
use crate::cli::{completion, help};
use crate::core::output::Output;
use crate::core::root::{cwd, resolve_root, workspace_root};
use crate::core::version::{format_version, BUILD_INFO};

#[derive(serde::Serialize)]
struct VersionJson<'a> {
    version: &'a str,
    built: &'a str,
    commit: &'a str,
}

pub fn run() -> i32 {
    let argv: Vec<String> = std::env::args().collect();

    if matches!(
        argv.get(1).map(String::as_str),
        Some("--version") | Some("-V")
    ) {
        println!("{}", format_version(&BUILD_INFO));
        return 0;
    }

    let cli = match Cli::try_parse_from(&argv) {
        Ok(cli) => cli,
        Err(err) => {
            let _ = err.print();
            return err.exit_code();
        }
    };

    let out = Output::new(
        cli.global.json,
        cli.global.color.into(),
        cli.global.quiet,
        cli.global.verbose,
    );

    match cli.command {
        None => help::print_help(None),
        Some(Command::Version) => {
            if out.json {
                out.print_json(&VersionJson {
                    version: BUILD_INFO.version,
                    built: BUILD_INFO.date,
                    commit: BUILD_INFO.sha,
                });
            } else {
                println!("{}", format_version(&BUILD_INFO));
            }
            0
        }
        Some(Command::Help { command }) => help::print_help(command.as_deref()),
        Some(Command::Completion { shell }) => {
            completion::print_completion(shell);
            0
        }
        Some(Command::Workspace { cmd }) => match cmd {
            WorkspaceCmd::New { dir } => {
                let cwd = cwd();
                new::run_workspace(&cwd, dir.as_deref(), &out)
            }
            WorkspaceCmd::Update {
                input,
                reference,
                no_agents,
            } => {
                let cwd = cwd();
                crate::cli::commands::workspace::run(
                    &cwd,
                    &crate::cli::commands::workspace::UpdateOpts {
                        input: input.as_deref(),
                        reference: reference.as_deref(),
                        no_agents,
                    },
                    &out,
                )
            }
        },
        Some(Command::Config { cmd }) => crate::cli::commands::config::dispatch(&cmd, &out),
        Some(Command::RigBox { cmd }) => match cmd {
            BoxCmd::Setup {
                yes,
                agents,
                hostname,
                connect_for,
                t3_version,
            } => crate::cli::commands::rigbox::setup(
                &out,
                &crate::cli::commands::rigbox::SetupOpts {
                    yes,
                    agents: rig_core::acp_config::normalize_agents(&agents),
                    hostname,
                    connect_for,
                    t3_version,
                },
            ),
            BoxCmd::Status => crate::cli::commands::rigbox::status(&out),
            BoxCmd::Token {
                url,
                admin_token_file,
                token_file,
                label,
                wait,
            } => crate::cli::commands::rigbox::token(
                &out,
                &crate::cli::commands::rigbox::TokenOpts {
                    url,
                    admin_token_file,
                    token_file,
                    label,
                    wait_secs: wait,
                },
            ),
        },
        Some(Command::Secrets { cmd }) => match cmd {
            SecretsCmd::Check { agent } => {
                let root = workspace_root();
                crate::cli::commands::secrets::run(&root, &agent, &out)
            }
        },
        Some(Command::Runtime { cmd }) => crate::cli::commands::runtime::dispatch(&cmd, &out),
        Some(Command::Runner { cmd }) => crate::cli::commands::runner::dispatch(&cmd, &out),
        Some(Command::Token { cmd }) => crate::cli::commands::token::dispatch(&cmd, &out),
        Some(Command::Session { cmd }) => crate::cli::commands::session::dispatch(&cmd, &out),
        Some(Command::Acp {
            agent,
            session,
            workdir,
            clone_depth,
            runtime,
            ticket,
            editor,
            link,
        }) => {
            if let Some(link) = link.as_deref() {
                crate::cli::commands::acp::connect_link(
                    &out,
                    link,
                    editor.as_deref(),
                    agent.as_deref(),
                )
            } else if let Some(ticket) = ticket.as_deref() {
                crate::cli::commands::acp::connect(
                    &out,
                    ticket,
                    runtime.as_deref(),
                    agent.as_deref(),
                    editor.as_deref(),
                )
            } else {
                let workdir = match crate::cli::commands::acp::workdir_from_flag(
                    workdir.as_deref(),
                    clone_depth,
                ) {
                    Ok(workdir) => workdir,
                    Err(err) => {
                        out.error(&err);
                        return 1;
                    }
                };
                crate::cli::commands::acp::run(
                    &out,
                    agent.as_deref(),
                    session.as_deref(),
                    runtime.as_deref(),
                    workdir,
                )
            }
        }
        Some(Command::AcpRsh {
            session,
            runtime,
            argv,
        }) => crate::cli::commands::acp::rsh(&out, &session, runtime.as_deref(), &argv),
        Some(Command::Run {
            address,
            prompt,
            detach,
            new,
            name,
            workdir,
            clone_depth,
            pull,
            backend,
            runtime,
        }) => crate::cli::commands::run::run(
            &out,
            crate::cli::commands::run::RunArgs {
                address: &address,
                prompt: &prompt,
                detach,
                new,
                name: name.as_deref(),
                workdir: workdir.as_deref(),
                clone_depth,
                pull,
                backend: backend.as_deref(),
                runtime: runtime.as_deref(),
            },
        ),
        Some(Command::Logs {
            target,
            follow,
            process,
            runtime,
        }) => crate::cli::commands::run::logs(&out, &target, follow, process, runtime.as_deref()),
        Some(Command::Attach { target, runtime }) => {
            crate::cli::commands::attach::attach(&out, &target, runtime.as_deref())
        }
        Some(Command::Shell {
            target,
            script,
            raw_secrets,
            runtime,
        }) => crate::cli::commands::attach::shell(
            &out,
            &target,
            script.as_deref(),
            raw_secrets,
            runtime.as_deref(),
        ),
        Some(Command::Inspect { reference }) => {
            let cwd = cwd();
            let root = resolve_root(&cwd);
            inspect::run(&root, &reference, &cwd, &out)
        }
        Some(Command::Pull { reference }) => {
            let root = workspace_root();
            crate::cli::commands::pull::run(&root, &reference, &out)
        }
        Some(Command::Publish { args }) => {
            let cwd = cwd();
            let root = resolve_root(&cwd);
            crate::cli::commands::publish::run(&root, &cwd, &args, &out)
        }
        Some(Command::Repo { cmd }) => match cmd {
            RepoCmd::Remove {
                target,
                repo,
                dry_run,
            } => {
                let root = workspace_root();
                crate::cli::commands::repo::run(&root, &target, repo.as_deref(), dry_run, &out)
            }
            RepoCmd::Prune { repo, dry_run } => {
                let root = workspace_root();
                crate::cli::commands::repo::prune(&root, repo.as_deref(), dry_run, &out)
            }
        },
        Some(Command::Layer { cmd }) => match cmd {
            LayerCmd::New { name } => {
                let cwd = cwd();
                new::run_artifact(&cwd, new::ArtifactKind::Layer, &name, &out)
            }
            LayerCmd::List { catalog, pulled } => {
                catalog::dispatch(ArtifactKind::Layer, catalog, pulled, &out)
            }
            LayerCmd::Add { reference } => {
                let cwd = cwd();
                crate::cli::commands::add::run(&cwd, &reference, &out)
            }
            LayerCmd::Remove {
                reference,
                force,
                runtime,
            } => catalog::remove(
                ArtifactKind::Layer,
                &reference,
                force,
                runtime.as_deref(),
                &out,
            ),
        },
        Some(Command::Agent { cmd }) => match cmd {
            AgentCmd::New { name } => {
                let cwd = cwd();
                new::run_artifact(&cwd, new::ArtifactKind::Agent, &name, &out)
            }
            AgentCmd::List { catalog, pulled } => {
                catalog::dispatch(ArtifactKind::Agent, catalog, pulled, &out)
            }
            AgentCmd::Build {
                agent,
                harness,
                system,
            } => {
                let root = workspace_root();
                crate::cli::commands::build::run(
                    &root,
                    &agent,
                    harness.as_deref(),
                    system.as_deref(),
                    &out,
                )
            }
            AgentCmd::Export {
                reference,
                output,
                system,
                runnable,
            } => crate::cli::commands::image_file::export(
                &out,
                &reference,
                &output,
                system.as_deref(),
                runnable,
            ),
            AgentCmd::Import { file } => crate::cli::commands::image_file::import(&out, &file),
            AgentCmd::Push {
                reference,
                target,
                system,
                runnable,
            } => crate::cli::commands::image_file::push(
                &out,
                &reference,
                &target,
                system.as_deref(),
                runnable,
            ),
            AgentCmd::Remove {
                reference,
                force,
                runtime,
            } => catalog::remove(
                ArtifactKind::Agent,
                &reference,
                force,
                runtime.as_deref(),
                &out,
            ),
        },
        Some(Command::Nuke { confirm }) => crate::cli::commands::nuke::run(&out, confirm),
        Some(Command::Update) => match crate::cli::commands::update::run() {
            Ok(code) => code,
            Err(err) => {
                out.error(&err);
                1
            }
        },
        Some(Command::Card { cmd }) => match cmd {
            CardCmd::Serve { port } => {
                let root = workspace_root();
                crate::cli::commands::card::run(&root, port, &out)
            }
        },
    }
}
