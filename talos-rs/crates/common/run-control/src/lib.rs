mod session_owner;
pub use session_owner::{SessionLease, SessionOwner};
mod cancellation;
mod control;
mod task_group;

pub use cancellation::Cancellation;
pub use control::{
    ActiveRunControl, CancellationMode, CancellationPolicy, RunControlScope, RunTermination,
    Settlement, SettlementKind,
};
pub use task_group::{
    CleanupFailure, CleanupReport, RunTask, RunTaskCompletion, RunTaskGroup, SpawnError,
};

/// Point at which a running Turn consumes admitted input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputBoundary {
    BeforeModel,
    Waiting,
    FinalAnswer,
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
