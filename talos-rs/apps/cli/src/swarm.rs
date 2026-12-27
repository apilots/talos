use clap::Subcommand;
use std::io::{Read, Write};
use talos_types::swarm::{BoardPageRequest, MAX_PLAN_BYTES};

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
    /// Read a page of posts from the task board.
    Board {
        #[command(flatten)]
        target: Target,
        #[arg(long, conflicts_with = "before_seq")]
        after_seq: Option<u64>,
        #[arg(long)]
        before_seq: Option<u64>,
        #[arg(long)]
        limit: Option<u32>,
    },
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
    file.take(MAX_PLAN_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_PLAN_BYTES {
        return Err("Swarm plan exceeds the size limit.".into());
    }
    serde_json::from_slice(&bytes).map_err(|_| "Invalid Swarm plan JSON.".into())
}

pub(super) async fn execute(
    client: &mut impl talos_sdk::GatewayClient,
    command: SwarmCommand,
    out: &mut impl Write,
) -> Result<(), Box<dyn std::error::Error>> {
    use talos_types::swarm::OwnerAction;
    let request = match command {
        SwarmCommand::Board {
            target,
            after_seq,
            before_seq,
            limit,
        } => {
            let result = client
                .list_swarm_board(talos_sdk::SwarmBoardListRequest {
                    session_id: target.session,
                    task_id: target.task,
                    page: BoardPageRequest {
                        after_seq,
                        before_seq,
                        limit,
                    },
                })
                .await?;
            writeln!(out, "{}", serde_json::to_string(&result)?)?;
            return Ok(());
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

#[cfg(test)]
#[path = "swarm_tests.rs"]
mod tests;
