//! Dream Memory formation policy, cursor state machine, and durable usage receipts.

use std::future::Future;
use std::sync::Arc;

use agent_protocol::{
    AgentHarness, AgentSessionContext, DreamMemoryFormation, DreamMemoryParams, DreamMemoryResult,
    MemoryUsageObserver,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::SqliteExecutionStore;

use super::driver::execution_unavailable;
use super::session_gate::Reservation;
use super::{session_instance_key, ExecutionCore};
use tokio_util::task::task_tracker::TaskTrackerToken;

type DreamGuards = (
    Reservation,
    Option<talos_run_control::SessionLease>,
    TaskTrackerToken,
);

impl ExecutionCore {
    pub(crate) async fn form_dream_memory(
        &self,
        mut params: DreamMemoryParams,
        admission: TaskTrackerToken,
    ) -> TalosResult<DreamMemoryResult> {
        let peer = self.require_peer_id()?;
        Self::validate_coordinator_id(&peer)?;
        let session = self.validate_local_session(params.session, false)?;
        params.session = session.clone();
        let owner = self.pin_session(&session.session_id)?;
        let reflection = self.session_gate.reflection(&session, &peer)?;
        let store = self
            .execution_store
            .as_ref()
            .ok_or_else(execution_unavailable)?;
        params.session = store.saved_session(&session).await?.unwrap_or(session);
        let bind = self.default_binder();
        form_dream_memory_with(
            store,
            params,
            |context| self.harness(&session_instance_key(context)),
            |context| bind(context),
            &self.stopped,
            Some((reflection, owner, admission)),
        )
        .await
    }
}

pub(crate) async fn form_dream_memory_with<FH, FB, FutB>(
    store: &Arc<SqliteExecutionStore>,
    mut params: DreamMemoryParams,
    resolve_harness: FH,
    bind_resources: FB,
    stopped: &tokio_util::sync::CancellationToken,
    guards: Option<DreamGuards>,
) -> TalosResult<DreamMemoryResult>
where
    FH: FnOnce(&AgentSessionContext) -> TalosResult<Arc<dyn AgentHarness>>,
    FB: FnOnce(&AgentSessionContext) -> FutB,
    FutB: Future<Output = TalosResult<Box<dyn Send>>>,
{
    if params.acknowledge {
        if !params.managed {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Dream acknowledgement requires managed consumption.",
            ));
        }
        let cursor = params.after_cursor.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "Dream acknowledgement requires a cursor.",
            )
        })?;
        store.acknowledge_dream(&params.session, cursor).await?;
        return Ok(DreamMemoryResult {
            formation: None,
            next_cursor: cursor.clone(),
            processed_until_seq: 0,
        });
    }
    let mut eligible = true;
    if params.managed {
        if params.after_cursor.is_some() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Managed Dream consumption selects its own cursor.",
            ));
        }
        let (cursor, pending) = match store.dream_consumption(&params.session).await {
            Ok(state) => state,
            Err(error) if error.is_code(ErrorCode::SessionNotFound) => {
                return Ok(DreamMemoryResult {
                    formation: None,
                    next_cursor: agent_protocol::DreamMemoryCursor {
                        generation: 0,
                        offset: 0,
                    },
                    processed_until_seq: 0,
                });
            }
            Err(error) => return Err(error),
        };
        params.after_cursor = cursor;
        eligible = pending;
    }
    let replay = store.read_dream_formation(&params).await?;
    if !eligible || replay.formation.is_some() {
        return Ok(if !eligible {
            DreamMemoryResult {
                processed_until_seq: 0,
                ..replay
            }
        } else {
            replay
        });
    }
    let harness = resolve_harness(&params.session)?;
    if !harness.capabilities().dream_memory {
        return Ok(replay);
    }
    let resources = bind_resources(&params.session).await?;
    let context = params.session;
    let observation = Arc::new(tokio::sync::Mutex::new(None));
    let observed = observation.clone();
    let history = store.clone();
    let observe_session = context.clone();
    let observe: MemoryUsageObserver = Box::new(move |usage| {
        Box::pin(async move {
            let formation = DreamMemoryFormation {
                covers_until_seq: None,
                model_usage: usage,
                failure: Some(
                    TalosError::new(
                        ErrorCode::ServiceUnavailable,
                        "Dream Memory formation was interrupted after its model call.",
                    )
                    .to_api_error(),
                ),
            };
            let cursor = history
                .append_dream_formation(&observe_session, &formation)
                .await?;
            *observed.lock().await = Some((cursor, formation));
            Ok(())
        })
    });
    let (mut sender, receiver) = tokio::sync::oneshot::channel();
    let store = store.clone();
    let stopped = stopped.clone();
    tokio::spawn(async move {
        let cancellation = tokio_util::sync::CancellationToken::new();
        // Caller cancellation must not release the lease until RunControl settles.
        let result = {
            let formation = async {
                let call =
                    harness.form_session_memory(context.clone(), observe, cancellation.clone());
                match &guards {
                    Some((reservation, _, _)) => {
                        reservation
                            .track_cleanup(super::session_gate::CleanupOperation::Dream, call)
                            .await
                    }
                    None => call.await,
                }
            };
            tokio::pin!(formation);
            tokio::select! {
                biased;
                () = sender.closed() => {
                    cancellation.cancel();
                    formation.await
                },
                () = stopped.cancelled() => {
                    cancellation.cancel();
                    formation.await
                },
                result = &mut formation => result,
            }
        };
        let outcome = async {
            let Some((cursor, mut formation)) = observation.lock().await.take() else {
                result?;
                return Ok(replay);
            };
            match result {
                Ok(covers_until_seq) => {
                    formation.covers_until_seq = covers_until_seq;
                    formation.failure = None;
                }
                Err(error) => {
                    talos_logging::report_error(&error);
                    formation.failure = Some(error.to_api_error());
                }
            }
            store
                .finish_dream_formation(&context, &cursor, &formation)
                .await?;
            Ok(DreamMemoryResult {
                formation: Some(formation),
                next_cursor: cursor,
                processed_until_seq: store.memory_progress(&context.session_id).await?,
            })
        }
        .await;
        // Keep shutdown waiting for the final Store write even if the caller left.
        drop(resources);
        drop(guards);
        if let Err(Err(error)) = sender.send(outcome) {
            talos_logging::report_error(&error);
        }
    });
    receiver.await.map_err(|error| {
        TalosError::internal_with_source("Dream Memory operation stopped.", error)
    })?
}
