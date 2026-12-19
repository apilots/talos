//! Worker-local worktree capability consumed by the built-in tool.
use futures_util::stream::BoxStream;
use std::{future::Future, path::PathBuf, pin::Pin};
use talos_error::TalosResult;
use talos_types::{WorktreeRequest, WorktreeUpdate};

pub type WorktreeUpdateStream = BoxStream<'static, TalosResult<WorktreeUpdate>>;
pub type CheckoutFuture<'a> =
    Pin<Box<dyn Future<Output = TalosResult<Option<PathBuf>>> + Send + 'a>>;

pub trait WorktreeControl: Send + Sync {
    fn execute(&self, user_id: String, request: WorktreeRequest) -> WorktreeUpdateStream;
    /// Stored path, even when unavailable, for conversation and recovery.
    fn current_checkout<'a>(&'a self, user_id: &'a str, session_id: &'a str) -> CheckoutFuture<'a>;
    /// Validate the binding before granting a tool access to the checkout.
    fn checked_checkout<'a>(&'a self, user_id: &'a str, session_id: &'a str) -> CheckoutFuture<'a>;
}
