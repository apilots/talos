//! Worker-local worktree capability consumed by the built-in tool.
use futures_util::stream::BoxStream;
use std::{future::Future, path::PathBuf, pin::Pin};
use talos_error::TalosResult;
use talos_types::{WorktreeRequest, WorktreeUpdate};

pub type WorktreeUpdateStream = BoxStream<'static, TalosResult<WorktreeUpdate>>;
/// A saved working directory is not itself a sandbox grant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckoutSnapshot {
    pub path: PathBuf,
    pub verified: bool,
}

pub type CheckoutFuture<'a> =
    Pin<Box<dyn Future<Output = TalosResult<Option<CheckoutSnapshot>>> + Send + 'a>>;

pub trait WorktreeControl: Send + Sync {
    fn execute(&self, user_id: String, request: WorktreeRequest) -> WorktreeUpdateStream;
    fn current_checkout<'a>(&'a self, user_id: &'a str, session_id: &'a str) -> CheckoutFuture<'a>;
}
