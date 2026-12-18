use std::future::Future;
use std::pin::Pin;

use talos_error::TalosResult;
use talos_types::{SwarmControlResult, SwarmToolRequest};
pub use talos_types::{SwarmToolRole, BOARD_POST_TOOL_NAME, BOARD_READ_TOOL_NAME, SWARM_TOOL_NAME};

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
