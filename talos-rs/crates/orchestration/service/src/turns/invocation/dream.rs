use std::sync::Arc;

use agent_protocol::{DreamMemoryFormation, DreamMemoryParams, DreamMemoryResult};
use talos_error::{ErrorCode, TalosError};
use talos_run_control::{ActiveRunControl, CancellationPolicy, RunTaskCompletion, RunTermination};

use super::settlement::{cleanup_confirmed, cleanup_error, spawn_error};
use super::{DefaultAgentHarness, RUN_COMPLETION_TIMEOUT};
use talos_agent::{
    AgentOperationControl, AgentProvider, AgentResult, AgentSessionContext, MemoryUsageObserver,
};

impl<P: AgentProvider> DefaultAgentHarness<P> {
    pub(super) async fn form_dream_memory(
        &self,
        params: DreamMemoryParams,
    ) -> AgentResult<DreamMemoryResult> {
        self.validate_session_context(&params.session)?;
        let cache_key = super::SessionCacheKey::from(&params.session);
        // Dream formation requires the same idle Session admission as clear.
        let (operation_id, invocation_id, control, _) =
            self.reserve_session_operation(&cache_key, false)?;
        let harness = self.clone();
        let (mut sender, receiver) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let result = {
                let formation = harness.drive_memory(params, control.clone());
                tokio::pin!(formation);
                tokio::select! {
                    result = &mut formation => result,
                    () = sender.closed() => {
                        control.settle(RunTermination::Cancelled {
                            policy: CancellationPolicy { grace: RUN_COMPLETION_TIMEOUT },
                        }).await;
                        formation.await
                    }
                }
            };
            let settlement = control
                .settle(RunTermination::Completed {
                    timeout: RUN_COMPLETION_TIMEOUT,
                })
                .await;
            let result = if cleanup_confirmed(&settlement) {
                harness.finish_session_operation(&cache_key, &operation_id, invocation_id, None);
                result
            } else {
                harness.keep_session_cleanup_pending(
                    &cache_key,
                    &operation_id,
                    invocation_id,
                    control,
                );
                Err(cleanup_error(&settlement))
            };
            if let Err(Err(error)) = sender.send(result) {
                talos_logging::report_error(&error);
            }
        });
        receiver.await.map_err(|error| {
            TalosError::internal_with_source("Dream Memory operation stopped.", error)
        })?
    }

    async fn call_memory_provider(
        &self,
        context: AgentSessionContext,
        observe: MemoryUsageObserver,
        control: Arc<ActiveRunControl>,
    ) -> AgentResult<Option<u64>> {
        let provider = self.inner.provider.clone();
        let provider_control = AgentOperationControl::from_run_control(&control);
        let task = control.tasks().spawn(move |cancellation| async move {
            let result = tokio::select! {
                biased;
                () = cancellation.requested() => Err(TalosError::new(ErrorCode::Cancelled, "Dream Memory formation was cancelled.")),
                result = provider.form_dream_memory(context, observe, provider_control) => result,
            };
            RunTaskCompletion::Confirmed(result)
        }).map_err(spawn_error)?;
        task.await.map_err(|error| {
            TalosError::internal_with_source("Dream Memory Provider task stopped.", error)
        })?
    }

    async fn drive_memory(
        &self,
        mut params: DreamMemoryParams,
        control: Arc<ActiveRunControl>,
    ) -> AgentResult<DreamMemoryResult> {
        if params.acknowledge {
            if !params.managed {
                return Err(talos_error::TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "Dream acknowledgement requires managed consumption.",
                ));
            }
            let cursor = params.after_cursor.as_ref().ok_or_else(|| {
                talos_error::TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "Dream acknowledgement requires a cursor.",
                )
            })?;
            self.inner
                .execution_store
                .acknowledge_dream(&params.session, cursor)
                .await?;
            return Ok(DreamMemoryResult {
                formation: None,
                next_cursor: cursor.clone(),
                processed_until_seq: 0,
            });
        }
        let mut eligible = true;
        if params.managed {
            if params.after_cursor.is_some() {
                return Err(talos_error::TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "Managed Dream consumption selects its own cursor.",
                ));
            }
            let (cursor, pending) = match self
                .inner
                .execution_store
                .dream_consumption(&params.session)
                .await
            {
                Ok(state) => state,
                Err(error) if error.is_code(talos_error::ErrorCode::SessionNotFound) => {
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
        let replay = self
            .inner
            .execution_store
            .read_dream_formation(&params)
            .await?;
        if !eligible {
            return Ok(DreamMemoryResult {
                processed_until_seq: 0,
                ..replay
            });
        }
        if replay.formation.is_some() {
            return Ok(replay);
        }
        let context = params.session;
        let observation = Arc::new(tokio::sync::Mutex::new(None));
        let observed = observation.clone();
        let history = self.inner.execution_store.clone();
        let session = context.clone();
        let result = self
            .call_memory_provider(
                context.clone(),
                Box::new(move |usage| {
                    Box::pin(async move {
                        let formation = DreamMemoryFormation {
                            covers_until_seq: None,
                            model_usage: usage,
                            failure: Some(
                                talos_error::TalosError::new(
                                    talos_error::ErrorCode::ServiceUnavailable,
                                    "Dream Memory formation was interrupted after its model call.",
                                )
                                .to_api_error(),
                            ),
                        };
                        let cursor = history.append_dream_formation(&session, &formation).await?;
                        *observed.lock().await = Some((cursor, formation));
                        Ok(())
                    })
                }),
                control,
            )
            .await;
        let Some((cursor, mut formation)) = observation.lock().await.take() else {
            result?;
            return Ok(replay);
        };
        match result {
            Ok(result) => {
                formation.covers_until_seq = result;
                formation.failure = None;
            }
            Err(error) => {
                talos_logging::report_error(&error);
                formation.failure = Some(error.to_api_error());
            }
        }
        self.inner
            .execution_store
            .finish_dream_formation(&context, &cursor, &formation)
            .await?;
        Ok(DreamMemoryResult {
            formation: Some(formation),
            next_cursor: cursor,
            processed_until_seq: self
                .inner
                .execution_store
                .memory_progress(&context.session_id)
                .await?,
        })
    }
}
