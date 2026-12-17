//! Per-owner OS file leases and Worker-side queue priority owner lifecycle.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use agent_protocol::{SessionQueueOwnerReconcile, SessionQueuePriorityUpdate};
use sha2::{Digest, Sha256};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_fs::{std_fs, FileLock, FileSystem};

use crate::session_delivery::DeliveryAdmissionRuntime;
use crate::TalosWorker;

use super::SessionDeliveryDrainState;

/// Per-owner OS file locks under `<data_dir>/worker/queue-owners/` so a surviving personal
/// process can prove a sibling producer crashed and prune only its abandoned markers.
pub(crate) struct QueueOwnerLeases {
    root: PathBuf,
    held: Mutex<HashMap<String, FileLock>>,
}

impl QueueOwnerLeases {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self {
            root,
            held: Mutex::new(HashMap::new()),
        }
    }

    fn lock_path(&self, owner_id: &str) -> PathBuf {
        let mut digest = Sha256::new();
        digest.update(owner_id.as_bytes());
        let hash = format!("{:x}", digest.finalize());
        self.root.join(format!("{hash}.lock"))
    }

    pub(crate) fn acquire(&self, owner_id: &str) -> TalosResult<()> {
        let mut held = self
            .held
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if held.contains_key(owner_id) {
            return Ok(());
        }
        let path = self.lock_path(owner_id);
        let Some(lock) = std_fs().try_file_lock(&path)? else {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Queue priority owner lease is already held by another live process.",
            ));
        };
        held.insert(owner_id.to_owned(), lock);
        Ok(())
    }

    pub(crate) fn release(&self, owner_id: &str) {
        self.held
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(owner_id);
    }

    pub(crate) fn release_all(&self) {
        self.held
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }

    /// Return the subset of `owner_ids` that are neither held by this process nor locked by
    /// any live sibling process (proving the owning process exited or crashed).
    pub(crate) fn detect_dead_owners(&self, owner_ids: &[String]) -> TalosResult<Vec<String>> {
        let held = self
            .held
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut dead = Vec::new();
        for owner_id in owner_ids {
            if held.contains_key(owner_id) {
                continue;
            }
            let path = self.lock_path(owner_id);
            if !path.exists() {
                continue;
            }
            if let Some(probe) = std_fs().try_file_lock(&path)? {
                drop(probe);
                dead.push(owner_id.clone());
            }
        }
        Ok(dead)
    }
}

/// Probe all registered queue owners via local OS file locks and prune any whose owning process
/// has died — even when the dead owner only blocks Loop/Goal without pending deliveries.
pub(super) async fn prune_all_dead_queue_owners(
    runtime: &DeliveryAdmissionRuntime,
    delivery_drain: &SessionDeliveryDrainState,
    owner_leases: &QueueOwnerLeases,
) -> TalosResult<Vec<String>> {
    let owners = runtime.execution_store.list_all_queue_owners().await?;
    if owners.is_empty() {
        return Ok(Vec::new());
    }
    let dead = owner_leases.detect_dead_owners(&owners)?;
    if dead.is_empty() {
        return Ok(Vec::new());
    }
    let unblocked = runtime
        .execution_store
        .prune_dead_queue_owners(&dead)
        .await?;
    for id in &unblocked {
        delivery_drain.notify_session_ready(id);
    }
    Ok(unblocked)
}

impl TalosWorker {
    /// Claim a durable monotonic epoch and process-scoped OS lease for an embedded queue owner.
    pub async fn claim_session_queue_owner(&self, owner_id: &str) -> TalosResult<u64> {
        self.queue_owner_leases.acquire(owner_id)?;
        match self
            .execution_store
            .claim_session_queue_owner(owner_id)
            .await
        {
            Ok(epoch) => Ok(epoch),
            Err(error) => {
                self.queue_owner_leases.release(owner_id);
                Err(error)
            }
        }
    }

    /// Publish pending User queue priority or hold for one embedded Session generation.
    pub async fn publish_session_queue_priority(
        &self,
        update: SessionQueuePriorityUpdate,
    ) -> TalosResult<()> {
        let unblocked = self
            .execution_store
            .publish_session_queue_priority(&update)
            .await?;
        if unblocked {
            self.delivery_drain.notify_session_ready(&update.session_id);
        }
        Ok(())
    }

    /// Reconcile one embedded product owner's live queue snapshot without affecting other owners.
    pub async fn reconcile_session_queue_owner(
        &self,
        reconcile: SessionQueueOwnerReconcile,
    ) -> TalosResult<()> {
        let unblocked = self
            .execution_store
            .reconcile_session_queue_owner(&reconcile)
            .await?;
        for session_id in unblocked {
            self.delivery_drain.notify_session_ready(&session_id);
        }
        Ok(())
    }

    /// Release one embedded product owner's lease and markers cleanly on shutdown.
    pub async fn release_session_queue_owner(
        &self,
        owner_id: &str,
        owner_epoch: u64,
    ) -> TalosResult<()> {
        let unblocked = self
            .execution_store
            .release_session_queue_owner(owner_id, owner_epoch)
            .await?;
        self.queue_owner_leases.release(owner_id);
        for session_id in unblocked {
            self.delivery_drain.notify_session_ready(&session_id);
        }
        Ok(())
    }

    /// Observe whether an embedded Session's current generation has a pending durable delivery.
    pub async fn has_pending_session_delivery(&self, session_id: &str) -> TalosResult<bool> {
        self.execution_store
            .has_pending_delivery_for_session(session_id)
            .await
    }
}
