use std::future::Future;
use std::pin::Pin;

use talos_error::TalosResult;
use talos_types::{SwarmControlResult, SwarmToolRequest};

pub const SWARM_TOOL_NAME: &str = "swarm";
pub const BOARD_POST_TOOL_NAME: &str = "board_post";
pub const BOARD_READ_TOOL_NAME: &str = "board_read";

/// Invocation-scoped Swarm tool visibility role resolved for a Session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SwarmToolRole {
    #[default]
    Hidden,
    Member,
    Coordinator,
}

impl SwarmToolRole {
    /// Returns whether `tool_name` is visible and callable for this Session role.
    pub fn allows_tool(self, tool_name: &str) -> bool {
        match tool_name {
            SWARM_TOOL_NAME => matches!(self, Self::Coordinator),
            BOARD_POST_TOOL_NAME | BOARD_READ_TOOL_NAME => {
                matches!(self, Self::Member | Self::Coordinator)
            }
            _ => true,
        }
    }

    /// Returns whether `tool_name` belongs to the Swarm collaboration tool set.
    pub fn is_swarm_tool(tool_name: &str) -> bool {
        matches!(
            tool_name,
            SWARM_TOOL_NAME | BOARD_POST_TOOL_NAME | BOARD_READ_TOOL_NAME
        )
    }
}

/// Object-safe future for authenticated Swarm control operations.
pub type SwarmControlFuture<'a, T = SwarmControlResult> =
    Pin<Box<dyn Future<Output = TalosResult<T>> + Send + 'a>>;

/// Restricted Tool-facing port implemented by application composition.
///
/// Caller identity comes from the trusted runtime invocation context, never from
/// model arguments. The owning Service enforces Swarm confirmation gates, role
/// authorization, worktree safety, and board persistence.
pub trait SwarmControl: Send + Sync {
    fn execute(&self, request: SwarmToolRequest) -> SwarmControlFuture<'_>;

    fn session_role<'a>(&'a self, session_id: &'a str) -> SwarmControlFuture<'a, SwarmToolRole> {
        let _ = session_id;
        Box::pin(async { Ok(SwarmToolRole::Hidden) })
    }
}
