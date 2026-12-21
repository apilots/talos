//! Durable pause control, scoped to the real callback execution instance.
//! Definitions and observed outcomes remain owned by the original scheduler.
use std::{future::Future, pin::Pin};
use talos_error::TalosResult;
use talos_types::BuiltinJobId;

pub type NativeJobStoreFuture<'a, T> = Pin<Box<dyn Future<Output = TalosResult<T>> + Send + 'a>>;

/// A command parameter, not a public database record or authorization proof.
pub struct SetNativeJobPaused<'a> {
    pub execution_instance_id: &'a str,
    pub job_id: BuiltinJobId,
    pub paused: bool,
}

pub trait NativeJobControlStore: Send + Sync {
    /// Load before scheduler startup, including callbacks marked run-on-start.
    fn load_paused<'a>(
        &'a self,
        execution_instance_id: &'a str,
    ) -> NativeJobStoreFuture<'a, Vec<BuiltinJobId>>;
    fn set_paused<'a>(&'a self, update: SetNativeJobPaused<'a>) -> NativeJobStoreFuture<'a, ()>;
}
