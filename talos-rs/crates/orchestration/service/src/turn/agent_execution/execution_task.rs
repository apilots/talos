//! Own execution task joins and recover failures without losing durable Turn state.

use super::*;

impl AgentExecutionDriver {
    pub(super) async fn ingest_admission(
        &self,
        identity: AgentTurnRef,
        execution: AgentRunExecution,
        session: agent_protocol::AgentSessionContext,
        mut ingress: IngressReservation,
    ) -> TalosResult<oneshot::Receiver<TalosResult<AgentRunSettlement>>> {
        let AgentRunExecution {
            admission,
            events,
            settlement,
        } = execution;
        let admitted_through = admission
            .events
            .last()
            .filter(|event| event.identity == identity)
            .ok_or_else(|| {
                TalosError::internal("Execution admission does not match the requested Turn.")
            })?
            .sequence;
        admission.permit.consume().await?;
        // Once ExecutionEngine has consumed admission, it owns SessionGate::Reservation.
        // Mock coordinators without ExecutionEngine keep the ingress reservation until delivery settles.
        ingress.release_if_handed_off();
        if let Err(error) = self.deliver_events(&session).await {
            self.report_warning(&identity, error).await;
        }
        let (completion_tx, completion_rx) = oneshot::channel();
        let (terminal_commit_tx, _terminal_commit_rx) = watch::channel(false);
        let mock_ingress = Arc::new(Mutex::new(Some(ingress)));
        let active = ActiveTimelineStream {
            execution_id: super::next_execution_id(),
            admitted_through,
            identity,
            session,
            terminal_commit_tx,
            mock_ingress: mock_ingress.clone(),
        };
        self.register_stream(active.clone());
        let driver = self.clone();
        let task_active = active.clone();
        let task = tokio::spawn(async move { driver.drive(task_active, events, settlement).await });
        let task = tokio_util::task::AbortOnDropHandle::new(task);
        let driver = self.clone();
        self.spawn_delivery(async move {
            let _mock_ingress = mock_ingress;
            let result = match task.await {
                Ok(result) => result,
                Err(source) => {
                    let error = TalosError::internal_with_source(
                        "The Agent execution task stopped unexpectedly.",
                        source,
                    );
                    driver.recover_failed_execution(&active, &error).await
                }
            };
            if matches!(&result, Ok(AgentRunSettlement::Finished { .. })) {
                active.terminal_commit_tx.send_replace(true);
            }
            driver.remove_stream(&active);
            drop(_mock_ingress.lock().expect("mock ingress lock").take());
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
