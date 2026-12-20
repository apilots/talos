//! Durable lifecycle intent and checkpoints in the authoritative Computer directory.

use sqlx::FromRow;
use talos_error::ApiError;

#[derive(Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(rename_all = "snake_case")]
pub enum ManagedWorkerDesired {
    Running,
    IdleSleep,
    ManualStop,
    Deleting,
}

#[derive(Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(rename_all = "snake_case")]
pub enum ManagedWorkerAction {
    Create,
    Start,
    Wake,
    Sleep,
    Stop,
    Reset,
    Delete,
}

#[derive(Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(rename_all = "snake_case")]
pub enum ManagedWorkerStep {
    Provision,
    Ensure,
    Start,
    Wait,
    Stop,
    RemoveForReset,
    RemoveForDelete,
    RemoveHome,
    RecoverCredential,
    FinalizeDelete,
    Stable,
}

#[derive(Clone, FromRow)]
pub struct ManagedWorkerRecord {
    pub instance_id: String,
    pub owner_user_id: String,
    pub node_id: String,
    pub conversation_session_id: String,
    pub short_id: String,
    pub image: String,
    pub revision: i64,
    pub generation: u32,
    pub desired: ManagedWorkerDesired,
    pub operation: Option<ManagedWorkerAction>,
    pub step: ManagedWorkerStep,
    pub home_ready: bool,
    pub last_activity_at: i64,
    pub operation_at: i64,
    pub error: Option<sqlx::types::Json<ApiError>>,
}

#[derive(FromRow)]
pub struct ManagedWorkerDeletion {
    pub instance_id: String,
    pub node_id: String,
    pub generation: u32,
}

pub enum ManagedWorkerWrite {
    Checkpoint,
    /// Atomically fence new durable admissions and revoke registration.
    Suspend,
}
