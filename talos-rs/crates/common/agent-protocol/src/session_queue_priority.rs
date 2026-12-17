//! Product-owner queue priority coordination sent to the Worker execution store.

/// Published by the product queue owner before acknowledging User enqueue,
/// and updated upon User admission, withdrawal, or queue hold/release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionQueuePriorityUpdate {
    pub session_id: String,
    pub generation: u64,
    pub owner_id: String,
    pub owner_epoch: u64,
    pub revision: u64,
    pub pending_user_count: u32,
    pub queue_held: bool,
}

/// One Session's current User queue priority/hold state during owner reconciliation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionQueuePriorityEntry {
    pub session_id: String,
    pub generation: u64,
    pub pending_user_count: u32,
    pub queue_held: bool,
}

/// Reconciles abandoned priority markers against the real product owner on reconnect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionQueueOwnerReconcile {
    pub owner_id: String,
    pub owner_epoch: u64,
    pub revision: u64,
    pub entries: Vec<SessionQueuePriorityEntry>,
}
