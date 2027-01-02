//! Server-controlled speculative prewarming for new Standard ACP Sessions.
//!
//! Only explicitly opted-in providers (Codex and Claude) prewarm on new-chat
//! draft selection. Every worker and transport stays owned by the Provider's
//! `RunTaskGroup` and shutdown watcher; no Talos history or native binding is
//! persisted until a real Turn atomically adopts the candidate.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use talos_agent::AgentResult;
use talos_config::EffectiveWorkspace;
use talos_run_control::{Cancellation, RunTaskCompletion};
use tokio::sync::{oneshot, Semaphore};
use tokio::time::Instant;

use crate::connection::{Connection, NativeSession, SessionWork};
use crate::{prompt, ProviderInner};

pub(crate) const MAX_PREWARM_CANDIDATES: usize = 4;
const PREWARM_START_TIMEOUT: Duration = Duration::from_secs(15);
const DISCARD_CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PrewarmKey {
    pub(crate) workspace_id: String,
    pub(crate) user_id: String,
    pub(crate) cwd: PathBuf,
}

impl PrewarmKey {
    pub(crate) fn for_workspace(workspace: &EffectiveWorkspace) -> Self {
        Self {
            workspace_id: workspace.workspace_id.clone(),
            user_id: workspace.user_id.clone(),
            cwd: workspace.root.clone(),
        }
    }
}

pub(crate) struct PreparedSession {
    pub(crate) connection: Connection,
    pub(crate) native: NativeSession,
    pub(crate) work: SessionWork,
    pub(crate) cwd: PathBuf,
    pub(crate) delivered_instructions: Option<String>,
}

type ClaimReply = oneshot::Sender<Option<PreparedSession>>;

struct Slot {
    generation: u64,
    created_at: Instant,
    /// Dropping `claim` signals immediate discard (during debounce, warm, or ready).
    /// Sending a `ClaimReply` claims the candidate (bypassing remaining debounce).
    claim: oneshot::Sender<ClaimReply>,
}

#[derive(Default)]
struct PrewarmState {
    next_generation: u64,
    entries: HashMap<PrewarmKey, Slot>,
}

pub(crate) struct PrewarmPool {
    state: Mutex<PrewarmState>,
    /// Bounds concurrent warming AND retiring workers; held through full cleanup.
    slots: Arc<Semaphore>,
}

impl Default for PrewarmPool {
    fn default() -> Self {
        Self {
            state: Mutex::new(PrewarmState::default()),
            slots: Arc::new(Semaphore::new(MAX_PREWARM_CANDIDATES)),
        }
    }
}

impl PrewarmPool {
    /// Schedule a debounced speculative Standard Session prewarm for `workspace`.
    /// Non-blocking; skips when disabled, workspace root does not exist, or slots are saturated.
    pub(crate) async fn schedule(
        inner: &Arc<ProviderInner>,
        concurrent_prompts: bool,
        workspace: &EffectiveWorkspace,
        debounce: Duration,
        ttl: Duration,
    ) -> AgentResult<()> {
        if ttl.is_zero() {
            inner.prewarm.discard_workspace(workspace);
            return Ok(());
        }
        if !workspace.root.is_absolute() || !workspace.root.is_dir() {
            return Ok(());
        }
        let (tasks, mut shutdown) = {
            let started = inner.started.lock().await;
            let Some(provider) = started.as_ref() else {
                return Ok(());
            };
            (provider.control.tasks(), provider.shutdown.subscribe())
        };

        let key = PrewarmKey::for_workspace(workspace);
        {
            let state = inner.prewarm.state.lock().unwrap();
            if let Some(existing) = state.entries.get(&key) {
                if !existing.claim.is_closed() {
                    return Ok(());
                }
            }
        }

        // Evict oldest map entry when full before trying to acquire a bounded worker slot.
        {
            let mut state = inner.prewarm.state.lock().unwrap();
            state.entries.retain(|_, slot| !slot.claim.is_closed());
            while state.entries.len() >= MAX_PREWARM_CANDIDATES {
                let Some(oldest) = state
                    .entries
                    .iter()
                    .min_by_key(|(_, slot)| slot.created_at)
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                // Dropping the removed Slot signals its worker to discard asynchronously.
                state.entries.remove(&oldest);
            }
        }

        let Ok(slot_permit) = inner.prewarm.slots.clone().try_acquire_owned() else {
            return Ok(());
        };

        let (claim_tx, mut claim_rx) = oneshot::channel::<ClaimReply>();
        let generation = {
            let mut state = inner.prewarm.state.lock().unwrap();
            if let Some(existing) = state.entries.get(&key) {
                if !existing.claim.is_closed() {
                    return Ok(());
                }
            }
            state.next_generation += 1;
            let generation = state.next_generation;
            state.entries.insert(
                key.clone(),
                Slot {
                    generation,
                    created_at: Instant::now(),
                    claim: claim_tx,
                },
            );
            generation
        };

        let inner_task = Arc::clone(inner);
        let workspace_task = workspace.clone();
        let key_task = key.clone();
        let spawn_result = tasks.spawn(move |run_cancel| async move {
            let mut claimer: Option<ClaimReply> = None;
            let mut abandoned = false;

            // 1. Debounce: immediate claim bypasses remaining debounce; drop cancels before spawn.
            if !debounce.is_zero() {
                tokio::select! {
                    biased;
                    _ = run_cancel.requested() => abandoned = true,
                    _ = shutdown.changed() => abandoned = true,
                    signal = &mut claim_rx => match signal {
                        Ok(reply) => claimer = Some(reply),
                        Err(_) => abandoned = true,
                    },
                    _ = tokio::time::sleep(debounce) => {}
                }
            }

            if !abandoned {
                // 2. Bounded connect + initialize + session/new.
                let start_deadline = Instant::now() + PREWARM_START_TIMEOUT;
                let prepared = warm_standard_session(
                    &inner_task,
                    concurrent_prompts,
                    &workspace_task,
                    start_deadline,
                    &mut claim_rx,
                    &mut claimer,
                    &mut abandoned,
                    &run_cancel,
                    &mut shutdown,
                )
                .await;

                if let Some(prepared) = prepared {
                    if let Some(reply) = claimer.take() {
                        if let Err(Some(unclaimed)) = reply.send(Some(prepared)) {
                            retire_prepared(unclaimed).await;
                        }
                    } else if abandoned || run_cancel.is_requested() {
                        retire_prepared(prepared).await;
                    } else {
                        // 3. Ready: wait for claim, discard (claim_rx drop), TTL, or shutdown.
                        let expires_at = Instant::now() + ttl;
                        tokio::select! {
                            biased;
                            signal = &mut claim_rx => match signal {
                                Ok(reply) => {
                                    if let Err(Some(unclaimed)) = reply.send(Some(prepared)) {
                                        retire_prepared(unclaimed).await;
                                    }
                                }
                                Err(_) => retire_prepared(prepared).await,
                            },
                            _ = run_cancel.requested() => retire_prepared(prepared).await,
                            _ = shutdown.changed() => retire_prepared(prepared).await,
                            _ = tokio::time::sleep_until(expires_at) => {
                                inner_task.prewarm.remove_if_generation(&key_task, generation);
                                retire_prepared(prepared).await;
                            }
                        }
                    }
                } else if let Some(reply) = claimer.take() {
                    let _ = reply.send(None);
                }
            }

            inner_task
                .prewarm
                .remove_if_generation(&key_task, generation);
            drop(slot_permit);
            drop(shutdown);
            RunTaskCompletion::Confirmed(())
        });

        if spawn_result.is_err() {
            inner.prewarm.remove_if_generation(&key, generation);
        }
        Ok(())
    }

    /// Atomically claim a ready or in-flight candidate for adoption.
    /// Returns `Ok(None)` when no candidate exists or warming fails (caller cold starts).
    pub(crate) async fn take_for_adoption(
        inner: &Arc<ProviderInner>,
        key: &PrewarmKey,
        turn_cancel: &Cancellation,
        session_cancel: &Cancellation,
    ) -> AgentResult<Option<PreparedSession>> {
        let slot = {
            let mut state = inner.prewarm.state.lock().unwrap();
            state.entries.remove(key)
        };
        let Some(slot) = slot else {
            return Ok(None);
        };

        let (reply_tx, mut reply_rx) = oneshot::channel();
        if slot.claim.send(reply_tx).is_err() {
            return Ok(None);
        }

        tokio::select! {
            biased;
            _ = turn_cancel.requested() => {
                drain_cancelled_reply(&mut reply_rx, &inner.probe_drains).await;
                Err(crate::cancelled())
            }
            _ = session_cancel.requested() => {
                drain_cancelled_reply(&mut reply_rx, &inner.probe_drains).await;
                Err(crate::cancelled())
            }
            received = &mut reply_rx => match received {
                Ok(Some(prepared)) => Ok(Some(prepared)),
                Ok(None) | Err(_) => Ok(None),
            }
        }
    }

    /// Non-blocking discard for `workspace`; supervised worker handles close and reap.
    pub(crate) fn discard_workspace(&self, workspace: &EffectiveWorkspace) {
        let key = PrewarmKey::for_workspace(workspace);
        self.state.lock().unwrap().entries.remove(&key);
    }

    /// Non-blocking discard of all entries; dropping senders wakes all workers.
    pub(crate) fn discard_all(&self) {
        self.state.lock().unwrap().entries.clear();
    }

    fn remove_if_generation(&self, key: &PrewarmKey, generation: u64) {
        let mut state = self.state.lock().unwrap();
        if state
            .entries
            .get(key)
            .is_some_and(|slot| slot.generation == generation)
        {
            state.entries.remove(key);
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.state
            .lock()
            .unwrap()
            .entries
            .values()
            .filter(|slot| !slot.claim.is_closed())
            .count()
    }

    #[cfg(test)]
    pub(crate) fn available_slots(&self) -> usize {
        self.slots.available_permits()
    }
}

async fn drain_cancelled_reply(
    reply_rx: &mut oneshot::Receiver<Option<PreparedSession>>,
    drains: &Arc<Semaphore>,
) {
    reply_rx.close();
    if let Ok(Some(prepared)) = reply_rx.try_recv() {
        discard_prepared_detached(prepared, drains).await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn warm_standard_session(
    inner: &Arc<ProviderInner>,
    concurrent_prompts: bool,
    workspace: &EffectiveWorkspace,
    deadline: Instant,
    claim_rx: &mut oneshot::Receiver<ClaimReply>,
    claimer: &mut Option<ClaimReply>,
    abandoned: &mut bool,
    run_cancel: &Cancellation,
    shutdown: &mut tokio::sync::watch::Receiver<()>,
) -> Option<PreparedSession> {
    let connect_fut = inner.connect_for_prewarm(concurrent_prompts);
    tokio::pin!(connect_fut);
    let connection = loop {
        tokio::select! {
            biased;
            _ = run_cancel.requested() => return None,
            _ = shutdown.changed() => return None,
            _ = tokio::time::sleep_until(deadline) => return None,
            signal = &mut *claim_rx, if claimer.is_none() && !*abandoned => match signal {
                Ok(reply) => *claimer = Some(reply),
                Err(_) => {
                    *abandoned = true;
                    return None;
                }
            },
            res = &mut connect_fut => match res {
                Ok(conn) => break conn,
                Err(error) => {
                    talos_logging::report_error(&error);
                    return None;
                }
            }
        }
    };

    let Some(handle) = connection.handle() else {
        let _ = connection.shutdown().await;
        return None;
    };

    let instructions = match tokio::time::timeout_at(
        deadline,
        prompt::workspace_instructions(workspace, handle.supports_system_prompt()),
    )
    .await
    {
        Ok(Ok(instructions)) => instructions,
        Ok(Err(error)) => {
            talos_logging::report_error(&error);
            drop(handle);
            let _ = connection.shutdown().await;
            return None;
        }
        Err(_) => {
            drop(handle);
            let _ = connection.shutdown().await;
            return None;
        }
    };
    let delivered_instructions = instructions
        .as_deref()
        .map(prompt::instructions_fingerprint);
    let work = SessionWork::default();

    // Let in-flight session/new finish under deadline even if abandoned so any
    // late native session is closed via session/close before process teardown.
    let native = {
        let create_fut = handle.create(&workspace.root, work.clone(), instructions);
        tokio::pin!(create_fut);
        loop {
            tokio::select! {
                biased;
                _ = run_cancel.requested() => break None,
                _ = shutdown.changed() => break None,
                _ = tokio::time::sleep_until(deadline) => break None,
                signal = &mut *claim_rx, if claimer.is_none() && !*abandoned => match signal {
                    Ok(reply) => *claimer = Some(reply),
                    Err(_) => *abandoned = true,
                },
                res = &mut create_fut => match res {
                    Ok(native) => break Some(native),
                    Err(error) => {
                        talos_logging::report_error(&error);
                        break None;
                    }
                }
            }
        }
    };
    drop(handle);
    let Some(native) = native else {
        let _ = connection.shutdown().await;
        return None;
    };

    Some(PreparedSession {
        connection,
        native,
        work,
        cwd: workspace.root.clone(),
        delivered_instructions,
    })
}

/// Supervised worker teardown: close native session and await full process reap
/// while holding the pool's bounded worker slot permit.
async fn retire_prepared(prepared: PreparedSession) {
    let PreparedSession {
        connection, native, ..
    } = prepared;
    let _ = tokio::time::timeout(DISCARD_CLOSE_TIMEOUT, native.session.close()).await;
    drop(native);
    if let Err(error) = connection.shutdown().await {
        talos_logging::report_error(&error);
    }
}

/// Fast-path teardown when a caller-side adoption check rejects or cancels a
/// claimed session: close native session and detach drain onto P0's pool.
pub(crate) async fn discard_prepared_detached(prepared: PreparedSession, drains: &Arc<Semaphore>) {
    let PreparedSession {
        connection, native, ..
    } = prepared;
    let _ = tokio::time::timeout(DISCARD_CLOSE_TIMEOUT, native.session.close()).await;
    drop(native);
    let permit = drains.clone().try_acquire_owned().ok();
    if let Err(error) = connection.detach_shutdown(permit).await {
        talos_logging::report_error(&error);
    }
}

#[cfg(test)]
#[path = "prewarm_tests.rs"]
mod tests;
