use super::{ApiCommand, Commands};
use clap::Subcommand;
use std::io::{IsTerminal, Read, Write};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::swarm::{BoardPageRequest, BoardRequest, MAX_FRAME_BYTES};

#[derive(Subcommand)]
pub(crate) enum SwarmCommand {
    /// Preview a plan for an existing Session. Confirmation is a separate action.
    Start {
        #[arg(long)]
        session: String,
        /// Supply the same ID when retrying a request after a lost response.
        #[arg(long)]
        request_id: Option<String>,
        #[arg(required = true, num_args = 1.., value_parser = nonblank)]
        objective: Vec<String>,
    },
    /// List this Session's tasks and their current plans.
    List {
        #[arg(long)]
        session: String,
    },
    #[command(subcommand, hide = true)]
    Board(BoardCommand),
    /// Display the current plan and assignment reservations.
    Status(Target),
    /// Confirm the exact plan that the user reviewed.
    Confirm(DecisionArgs),
    /// Reject an unconfirmed plan.
    Reject(DecisionArgs),
    /// Revoke access and request cancellation.
    Cancel(DecisionArgs),
    /// Replace the plan with a JSON file and require fresh confirmation.
    Edit {
        #[command(flatten)]
        decision: DecisionArgs,
        #[arg(long)]
        input_file: std::path::PathBuf,
    },
}

fn nonblank(value: &str) -> Result<String, &'static str> {
    if value.trim().is_empty() {
        return Err("Provide a non-empty objective.");
    }
    Ok(value.to_owned())
}

#[derive(clap::Args)]
pub(crate) struct Target {
    #[arg(long)]
    session: String,
    #[arg(long)]
    task: String,
}

#[derive(clap::Args)]
pub(crate) struct DecisionArgs {
    #[command(flatten)]
    target: Target,
    #[arg(long)]
    objective_revision: u64,
    #[arg(long)]
    plan_revision: u64,
    #[arg(long)]
    request_id: String,
}

impl DecisionArgs {
    fn request(self, action: talos_types::swarm::OwnerAction) -> talos_sdk::SwarmDecideRequest {
        use talos_types::swarm::{PlanDecision, Revision};
        talos_sdk::SwarmDecideRequest {
            session_id: self.target.session,
            decision: PlanDecision {
                task_id: self.target.task,
                client_request_id: self.request_id,
                expected_revision: Revision {
                    objective_revision: self.objective_revision,
                    plan_revision: self.plan_revision,
                },
                action,
            },
        }
    }
}

fn read_plan(
    path: &std::path::Path,
) -> Result<talos_types::swarm::SwarmPlan, Box<dyn std::error::Error>> {
    // Remote authentication owns stdin, even when redirected from a file.
    if ["-", "/dev/stdin", "/dev/fd/0", "/proc/self/fd/0"]
        .iter()
        .any(|reserved| path == std::path::Path::new(reserved))
        || !path.symlink_metadata()?.is_file()
    {
        return Err("Provide a regular JSON plan file.".into());
    }
    let file = std::fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err("Provide a regular JSON plan file.".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_FRAME_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_FRAME_BYTES {
        return Err("Swarm plan exceeds the size limit.".into());
    }
    serde_json::from_slice(&bytes).map_err(|_| "Invalid Swarm plan JSON.".into())
}

pub(super) async fn execute_owner(
    client: &mut impl talos_sdk::GatewayClient,
    command: SwarmCommand,
    out: &mut impl Write,
) -> Result<(), Box<dyn std::error::Error>> {
    use talos_types::swarm::OwnerAction;
    let request = match command {
        SwarmCommand::Board(_) => {
            return Err("Board commands require the private role channel.".into())
        }
        SwarmCommand::Start {
            session,
            objective,
            request_id,
        } => {
            let result = client
                .start_swarm(talos_sdk::SwarmStartRequest {
                    session_id: session,
                    objective: objective.join(" ").trim().to_owned(),
                    client_request_id: request_id
                        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                })
                .await?;
            writeln!(out, "{}", serde_json::to_string(&result)?)?;
            return Ok(());
        }
        SwarmCommand::List { session } => {
            let result = client
                .list_swarms(talos_sdk::SwarmListRequest {
                    session_id: session,
                })
                .await?;
            writeln!(out, "{}", serde_json::to_string(&result)?)?;
            return Ok(());
        }
        SwarmCommand::Status(target) => {
            let result = client
                .get_swarm(talos_sdk::SwarmGetRequest {
                    session_id: target.session,
                    task_id: target.task,
                })
                .await?;
            writeln!(out, "{}", serde_json::to_string(&result)?)?;
            return Ok(());
        }
        SwarmCommand::Confirm(args) => args.request(OwnerAction::Confirm),
        SwarmCommand::Reject(args) => args.request(OwnerAction::Reject),
        SwarmCommand::Cancel(args) => args.request(OwnerAction::Cancel),
        SwarmCommand::Edit {
            decision,
            input_file,
        } => decision.request(OwnerAction::Edit(read_plan(&input_file)?)),
    };
    let result = client.decide_swarm(request).await?;
    writeln!(out, "{}", serde_json::to_string(&result)?)?;
    Ok(())
}

#[derive(Subcommand)]
pub enum BoardCommand {
    /// Read a page of posts from the current role's board.
    Read {
        #[arg(long, conflicts_with = "before_seq")]
        after_seq: Option<u64>,
        #[arg(long)]
        before_seq: Option<u64>,
        #[arg(long)]
        limit: Option<u32>,
    },
    /// Pipe a JSON object with clientRequestId, expectedRevision and body to stdin.
    Post,
}

impl ApiCommand {
    pub fn swarm_board(&self) -> Option<&BoardCommand> {
        match &self.command {
            Commands::Swarm(SwarmCommand::Board(board)) => Some(board),
            _ => None,
        }
    }
}

impl BoardCommand {
    pub async fn execute(&self, out: &mut impl Write) -> TalosResult<()> {
        let client = talos_sdk::SwarmBoardClient::from_env()?;
        let request = match *self {
            Self::Read {
                after_seq,
                before_seq,
                limit,
            } => BoardRequest::Read(BoardPageRequest {
                after_seq,
                before_seq,
                limit,
            }),
            Self::Post => {
                let stdin = std::io::stdin();
                if stdin.is_terminal() {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Pipe a board post as JSON to stdin.",
                    ));
                }
                read_post(stdin.lock())?
            }
        };
        let page = client.request(request).await?;
        let json = serde_json::to_string(&page).map_err(|error| {
            TalosError::internal_with_source("Could not encode board receipt.", error)
        })?;
        writeln!(out, "{json}").map_err(|error| {
            TalosError::internal_with_source("Could not write board receipt.", error)
        })
    }
}

fn read_post(input: impl Read) -> TalosResult<BoardRequest> {
    let mut bytes = Vec::new();
    input
        .take(MAX_FRAME_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            TalosError::from_source(
                ErrorCode::InvalidRequest,
                "Could not read board post.",
                error,
            )
        })?;
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Board post exceeds the size limit.",
        ));
    }
    let invalid = |error| {
        TalosError::from_source(
            ErrorCode::InvalidRequest,
            "Invalid board post. Provide clientRequestId, expectedRevision and body as JSON.",
            error,
        )
    };
    // Serde also accepts positional arrays for structs. Require named fields at both levels.
    let post = serde_json::from_slice(&bytes).map_err(invalid)?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(invalid)?;
    if !value["expectedRevision"].is_object() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Provide a JSON object with an expectedRevision object.",
        ));
    }
    Ok(BoardRequest::Post(post))
}

#[cfg(test)]
#[path = "swarm_tests.rs"]
mod tests;
