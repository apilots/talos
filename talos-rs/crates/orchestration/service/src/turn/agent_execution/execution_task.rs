//! Own execution task joins and recover failures without losing durable Turn state.

use super::*;

impl AgentExecutionDriver {
    pub(super) async fn ingest_admission(
        &self,
        identity: AgentTurnRef,
        execution: AgentRunExecution,
        session: agent_protocol::AgentSessionContext,
        purpose: ExecutionPurpose,
    ) -> TalosResult<oneshot::Receiver<TalosResult<AgentRunSettlement>>> {
        let result = self
            .launch_execution(&identity, execution, session, purpose)
            .await;
        if result.is_err() {
            self.remove_live_execution(&identity);
        }
        result
    }

    async fn launch_execution(
        &self,
        identity: &AgentTurnRef,
        execution: AgentRunExecution,
        session: agent_protocol::AgentSessionContext,
        purpose: ExecutionPurpose,
    ) -> TalosResult<oneshot::Receiver<TalosResult<AgentRunSettlement>>> {
        let AgentRunExecution {
            admission,
            events,
            settlement,
        } = execution;
        let admitted_through = admission
            .events
            .last()
            .filter(|event| event.identity == *identity)
            .ok_or_else(|| {
                TalosError::internal("Worker admission does not match the requested Turn.")
            })?
            .sequence;
        let identity = identity.clone();
        admission.permit.consume().await?;
        if let Err(error) = self.project_worker(&session).await {
            self.report_warning(&identity, error).await;
        }
        let (completion_tx, completion_rx) = oneshot::channel();
        let (input_tx, input_rx) = mpsc::channel(1);
        let (terminal_commit_tx, _terminal_commit_rx) = watch::channel(false);
        let active = ActiveTimelineStream {
            admitted_through,
            identity: identity.clone(),
            session,
            input_tx,
            terminal_commit_tx,
        };
        self.promote_admission(active.clone())?;
        let source = self
            .sessions
            .load_record(&identity.session_id)
            .await?
            .ok_or_else(|| TalosError::internal("Product execution source is missing."))?;
        let observation_stop = self.observation_stop(&source.execution_node_id);
        let driver = self.clone();
        let task_active = active.clone();
        let task = tokio::spawn(async move {
            driver
                .drive(task_active, events, input_rx, settlement, observation_stop)
                .await
        });
        let task = tokio_util::task::AbortOnDropHandle::new(task);
        let driver = self.clone();
        self.spawn_delivery(async move {
            let result = match task.await {
                Ok(result) => result,
                Err(source) => {
                    let error = TalosError::internal_with_source(
                        "The Agent execution task stopped unexpectedly.",
                        source,
                    );
                    match driver
                        .execution_store
                        .get_agent_active_turn(&identity.session_id)
                        .await
                    {
                        Ok(Some(current)) if current.identity == identity => driver
                            .recover_failed_execution(&active, &error)
                            .await
                            .map(Some),
                        Ok(_) => Err(error),
                        Err(lookup_error) => {
                            talos_logging::report_error(&error);
                            Err(lookup_error)
                        }
                    }
                }
            };
            let mut result = match result {
                Ok(Some(settlement)) => Ok(settlement),
                Ok(None) => {
                    driver.remove_live_execution(&identity);
                    return;
                }
                Err(error) => Err(error),
            };
            if let Ok(settlement) = &result {
                if let Err(error) = Self::finish_product_delivery(&active, settlement, &purpose) {
                    result = Err(error);
                }
            }
            driver.remove_live_execution(&identity);
            // A cancelled receiver no longer owns reporting; committed facts remain intact.
            if let Err(result) = completion_tx.send(result) {
                match result {
                    Err(error)
                    | Ok(AgentRunSettlement::Finished {
                        result: Err(error), ..
                    }) => talos_logging::report_error(&error),
                    Ok(_) => {}
                }
            }
        });
        Ok(completion_rx)
    }
}
