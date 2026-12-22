//! Own execution task joins and recover failures without losing durable Turn state.

use super::*;

impl AgentExecutionDriver {
    pub(super) async fn ingest_admission(
        &self,
        identity: AgentTurnRef,
        execution_node_id: &str,
        execution: AgentRunExecution,
        session: agent_protocol::AgentSessionContext,
    ) -> TalosResult<oneshot::Receiver<TalosResult<AgentRunSettlement>>> {
        let result = self
            .launch_execution(&identity, execution_node_id, execution, session)
            .await;
        if result.is_err() {
            self.remove_live_execution(&identity);
        }
        result
    }

    async fn launch_execution(
        &self,
        identity: &AgentTurnRef,
        execution_node_id: &str,
        execution: AgentRunExecution,
        session: agent_protocol::AgentSessionContext,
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
        if let Err(error) = self.deliver_events(&session).await {
            self.report_warning(&identity, error).await;
        }
        let (completion_tx, completion_rx) = oneshot::channel();
        let (terminal_commit_tx, _terminal_commit_rx) = watch::channel(false);
        let active = ActiveTimelineStream {
            execution_id: super::next_execution_id(),
            admitted_through,
            identity: identity.clone(),
            session,
            terminal_commit_tx,
        };
        self.promote_admission(active.clone())?;
        let observation_stop = self.observation_stop(execution_node_id);
        let driver = self.clone();
        let task_active = active.clone();
        let task = tokio::spawn(async move {
            driver
                .drive(task_active, events, settlement, observation_stop)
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
                    driver
                        .recover_failed_execution(&active, &error)
                        .await
                        .map(Some)
                }
            };
            let result = match result {
                Ok(Some(settlement)) => Ok(settlement),
                Ok(None) => {
                    driver.remove_stream(&active);
                    return;
                }
                Err(error) => Err(error),
            };
            if matches!(&result, Ok(AgentRunSettlement::Finished { .. })) {
                active.terminal_commit_tx.send_replace(true);
            }
            driver.remove_stream(&active);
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
