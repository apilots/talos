//! Read-only checkout snapshot used to validate Kernel tool execution.
use std::{future::Future, path::PathBuf, pin::Pin};
use talos_error::TalosResult;

/// A saved working directory is not itself a sandbox grant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckoutSnapshot {
    pub path: PathBuf,
    pub verified: bool,
}

pub type CheckoutFuture<'a> =
    Pin<Box<dyn Future<Output = TalosResult<Option<CheckoutSnapshot>>> + Send + 'a>>;

pub trait WorktreeControl: Send + Sync {
    fn current_checkout<'a>(&'a self, user_id: &'a str, session_id: &'a str) -> CheckoutFuture<'a>;
}
