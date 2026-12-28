//! Parse the installed terminal entry point and run API commands on an injected SDK client.
mod artifacts;
mod automation;
mod model;
mod plugin;
mod swarm;
mod types;

use clap::{CommandFactory, Parser};
use std::io::Write;
use talos_sdk::{
    AgentRef, AgentSendRequest, GatewayClient, SessionConf, SessionGetRequest, SessionPatchRequest,
};
use types::{AgentCommands, AgentsCmd, Cli, Commands, ModelsCmd, SessionCommands};

pub use model::{model_key, selection_for_key};
pub use types::ExecCmd;

pub enum Mode {
    Tui,
    Exec(ExecCmd),
    Gateway(ApiCommand),
}

pub struct ApiCommand {
    pub gateway: Option<String>,
    command: Commands,
}

impl ApiCommand {
    pub fn local_worktree(self) -> Option<talos_sdk::GitWorktreeRequest> {
        match self.command {
            Commands::Worktree(command) if self.gateway.is_none() => Some(command.into()),
            _ => None,
        }
    }
}

pub fn parse(
    args: impl IntoIterator<Item = impl Into<std::ffi::OsString> + Clone>,
) -> Result<Mode, clap::Error> {
    let cli = Cli::try_parse_from(args)?;
    select_mode(cli, std::env::var_os("TALOS_SYSTEM_TOKEN").is_some())
}

fn select_mode(cli: Cli, has_system_token: bool) -> Result<Mode, clap::Error> {
    if has_system_token && matches!(cli.command, Some(Commands::Swarm(_))) {
        return Err(Cli::command().error(
            clap::error::ErrorKind::ArgumentConflict,
            "Swarm cannot use system credentials.",
        ));
    }
    if let Some(url) = &cli.gateway {
        talos_sdk::GatewayClientConfig::parse_origin(url).map_err(|_| {
            Cli::command().error(
                clap::error::ErrorKind::InvalidValue,
                "Expected a Gateway HTTPS origin or loopback HTTP origin",
            )
        })?;
    }
    match cli.command {
        None | Some(Commands::Tui | Commands::Exec(_)) if cli.gateway.is_some() => {
            Err(Cli::command().error(
                clap::error::ErrorKind::ArgumentConflict,
                "Gateway options require an API command",
            ))
        }
        None | Some(Commands::Tui) => Ok(Mode::Tui),
        Some(Commands::Exec(cmd)) => Ok(Mode::Exec(cmd)),
        Some(command) => {
            if let Commands::Artifacts(cmd) = &command {
                artifacts::validate_artifacts_command(cmd).map_err(|message| {
                    Cli::command().error(clap::error::ErrorKind::InvalidValue, message)
                })?;
            }
            if let Commands::Files(cmd) = &command {
                artifacts::validate_files_command(cmd).map_err(|message| {
                    Cli::command().error(clap::error::ErrorKind::InvalidValue, message)
                })?;
            }
            Ok(Mode::Gateway(ApiCommand {
                gateway: cli.gateway,
                command,
            }))
        }
    }
}

pub async fn run_api(
    api: ApiCommand,
    client: &mut impl GatewayClient,
    out: &mut impl Write,
) -> Result<(), Box<dyn std::error::Error>> {
    let result = match api.command {
        Commands::Worktree(command) => {
            serde_json::to_value(client.manage_git_worktree(command.into()).await?)?
        }
        Commands::Swarm(command) => return swarm::execute(client, command, out).await,
        Commands::Plugin(command) => plugin::execute(client, command).await?,
        Commands::Models(cmd) => return execute_models_command(client, out, cmd).await,
        Commands::Session(cmd) => return execute_session_command(client, out, cmd).await,
        Commands::Agents(cmd) => execute_agents_command(client, cmd).await?,
        Commands::Status => return execute_status_command(client, out).await,
        Commands::Goal(cmd) => {
            let output = automation::goal(client, cmd).await?;
            return print_and_observe(client, out, output).await;
        }
        Commands::Loop(cmd) => {
            let output = automation::loop_task(client, cmd).await?;
            return print_and_observe(client, out, output).await;
        }
        Commands::Automation(cmd) => automation::management(client, cmd).await?,
        Commands::Artifacts(cmd) => return artifacts::execute_artifacts(client, out, cmd).await,
        Commands::Files(cmd) => return artifacts::execute_files(client, out, cmd).await,
        Commands::Exec(_) | Commands::Tui => unreachable!("host command"),
    };
    writeln!(out, "{}", serde_json::to_string_pretty(&result)?)?;
    Ok(())
}

async fn print_and_observe(
    client: &mut impl GatewayClient,
    out: &mut impl Write,
    output: automation::CommandOutput,
) -> Result<(), Box<dyn std::error::Error>> {
    writeln!(out, "{}", serde_json::to_string_pretty(&output.value)?)?;
    out.flush()?;
    if let Some((session, object)) = output.foreground {
        automation::observe(client, session, object).await?;
    }
    Ok(())
}

async fn execute_agents_command(
    client: &mut impl GatewayClient,
    cmd: AgentsCmd,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let node_id = cmd
        .node
        .unwrap_or_else(|| talos_types::LOCAL_COMPUTER_ID.to_string());
    match cmd.command {
        AgentCommands::Send {
            agent_id,
            text,
            request_id,
        } => {
            let client_request_id = request_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let response = client
                .send_agent_message(AgentSendRequest {
                    agent_ref: AgentRef { node_id, agent_id },
                    client_request_id,
                    text,
                })
                .await?;
            Ok(serde_json::to_value(response)?)
        }
    }
}

async fn execute_models_command(
    client: &mut impl GatewayClient,
    out: &mut impl Write,
    cmd: ModelsCmd,
) -> Result<(), Box<dyn std::error::Error>> {
    let models = client.list_models(Default::default()).await?.models;
    if cmd.format == "json" {
        writeln!(out, "{}", serde_json::to_string_pretty(&models)?)?;
    } else {
        writeln!(out, "Available models:")?;
        for (i, model) in models.iter().enumerate() {
            writeln!(out, "{}. {} ({})", i, model.model.id, model.provider)?;
        }
    }
    Ok(())
}

async fn execute_session_command(
    client: &mut impl GatewayClient,
    out: &mut impl Write,
    cmd: SessionCommands,
) -> Result<(), Box<dyn std::error::Error>> {
    match cmd {
        SessionCommands::List { limit } => {
            let sessions = client.list_sessions(Default::default()).await?.sessions;
            writeln!(out, "Active Sessions:")?;
            for (i, entry) in sessions.iter().take(limit).enumerate() {
                let session = &entry.session;
                writeln!(
                    out,
                    "{}. ID: {} | Model: {}:{} | Messages: {}",
                    i,
                    session.id,
                    session.model_selection.model_ref.provider,
                    session.model_selection.model_ref.id,
                    session.message_count
                )?;
            }
        }
        SessionCommands::Info { session_id } => {
            let session = client
                .get_session(SessionGetRequest {
                    session_id,
                    passive: false,
                })
                .await?
                .session;
            writeln!(out, "Session Info:")?;
            writeln!(out, "  ID: {}", session.id)?;
            writeln!(
                out,
                "  Model: {}:{}",
                session.model_selection.model_ref.provider, session.model_selection.model_ref.id
            )?;
            writeln!(out, "  Messages: {}", session.message_count)?;
        }
        SessionCommands::SetModel { session_id, model } => {
            let model_selection = selection_for_key(
                &client.list_models(Default::default()).await?.models,
                &model,
                None,
            )
            .ok_or_else(|| {
                format!("model '{model}' is not available in the current model catalog")
            })?;
            let session = client
                .patch_session(SessionPatchRequest {
                    session_id,
                    conf: Some(SessionConf {
                        model_selection: Some(model_selection),
                        ..Default::default()
                    }),
                    ..Default::default()
                })
                .await?
                .session;
            writeln!(out, "Session model updated:")?;
            writeln!(out, "  ID: {}", session.id)?;
            writeln!(
                out,
                "  Model: {}:{}",
                session.model_selection.model_ref.provider, session.model_selection.model_ref.id
            )?;
        }
    }
    Ok(())
}

async fn execute_status_command(
    client: &mut impl GatewayClient,
    out: &mut impl Write,
) -> Result<(), Box<dyn std::error::Error>> {
    // Status only needs the primary Session count, even when Server owns the execution runtime.
    let session_count = client.count_sessions(Default::default()).await?.count;
    let models = client.list_models(Default::default()).await?.models;
    writeln!(out, "Status: Talos runtime accessible")?;
    writeln!(out, "Active sessions: {session_count}")?;
    writeln!(out, "Available models: {}", models.len())?;
    Ok(())
}

#[cfg(test)]
#[path = "cli_tests.rs"]
mod tests;
