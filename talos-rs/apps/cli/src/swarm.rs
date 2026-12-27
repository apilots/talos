use super::{ApiCommand, Commands};
use clap::Subcommand;
use std::io::{IsTerminal, Read, Write};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::swarm::{BoardPageRequest, BoardRequest, MAX_FRAME_BYTES};

#[derive(Subcommand)]
pub(crate) enum SwarmCommand {
    #[command(subcommand)]
    Board(BoardCommand),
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
