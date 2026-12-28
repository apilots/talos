//! Dispatch committed operations after source settlement. The durable admission
//! changes the operation state in the same transaction, including live Steer.
use crate::turns::{queue::LocalInputSource, TurnService};
use agent_protocol::{AgentCommandIdentity, AgentInputParams};
use sha2::{Digest, Sha256};
use talos_error::{ErrorCode, TalosResult};
use talos_store::work::Delivery;
use talos_types::{AgentTurnRef, AgentUserContent, AgentUserInput, IdempotentCommand};

impl TurnService {
    pub(crate) async fn dispatch_agent_operations(&self) {
        if self.core.is_management_only() {
            return;
        }
        let Ok(store) = self.core.execution_store() else {
            return;
        };
        let mut after = None;
        loop {
            let page = match store
                .pending_agent_deliveries(
                    after
                        .as_ref()
                        .map(|(n, id): &(i64, String)| (*n, id.as_str())),
                )
                .await
            {
                Ok(page) => page,
                Err(e) => {
                    talos_logging::report_error(&e);
                    return;
                }
            };
            if page.is_empty() {
                return;
            }
            after = page.last().map(|(offset, id, _)| (*offset, id.clone()));
            for (_, id, revision) in page {
                if let Err(e) = Box::pin(self.dispatch_agent_operation(&id, revision)).await {
                    if !e.is_code(ErrorCode::ActiveTurnRunning)
                        && !e.is_code(ErrorCode::SessionHeld)
                        && !e.is_code(ErrorCode::Conflict)
                    {
                        talos_logging::report_error(&e);
                        if !agent_protocol::AgentAdmissionUnconfirmed::contains(&e)
                            && matches!(
                                e.error_code(),
                                ErrorCode::InvalidRequest
                                    | ErrorCode::PermissionDenied
                                    | ErrorCode::ResourceNotFound
                                    | ErrorCode::SessionNotFound
                            )
                        {
                            if let Err(error) = store.reject_agent_delivery(&id, revision).await {
                                talos_logging::report_error(&error);
                            }
                        }
                    }
                }
            }
        }
    }

    async fn dispatch_agent_operation(&self, id: &str, revision: i64) -> TalosResult<()> {
        let store = self.core.execution_store()?;
        let Some(d) = store.agent_delivery(id).await? else {
            return store.reject_agent_delivery(id, revision).await;
        };
        if d.revision != revision {
            return Ok(());
        }
        let session = &d.target_session;
        let lease = self.pin_session(session)?;
        let lock = self.queue.lock_dispatch(session).await;
        if !self.pending_inputs(session)?.is_empty() {
            return Ok(());
        }
        let record = self.sessions.delivery_session(&d).await?;
        let mut context = self
            .sessions
            .build_agent_context(&record, AgentTurnRef::new(session, format!("turn_{id}")))
            .await?;
        let (peer, _) = self.authorize_automation(&mut context)?;
        let active = self.core.durable_state(&context.session).await?.active_turn;
        if active.is_some() && d.work_id.is_none() {
            return Ok(());
        }
        let mut input = AgentUserInput {
            content: vec![AgentUserContent::Text {
                text: d.brief.clone(),
            }],
        };
        if let Some(raw) = &d.file_ids {
            let ids: Vec<String> = serde_json::from_str(raw).map_err(|error| {
                talos_error::TalosError::internal_with_source(
                    "Invalid delegated file references",
                    error,
                )
            })?;
            input.content.extend(
                ids.into_iter()
                    .map(|file_id| AgentUserContent::File { file_id }),
            );
        }
        let origin = d.origin();
        if let Some(identity) = active {
            // A waiting Turn must resume through its pending user action.
            if !matches!(
                store.active_turn_state(session).await?,
                Some((current, talos_agent_api::ActiveTurnState::Running)) if current == identity
            ) {
                return Ok(());
            }
            let input = agent_protocol::completed_agent_user_input(
                &identity.turn_id,
                &format!("msg_{id}"),
                input,
                d.created_at,
            )?;
            let admission = self
                .execution()
                .admit_input(
                    AgentInputParams {
                        agent_origin: Some(origin),
                        session_input: None,
                        command: Some(command(&d, IdempotentCommand::TurnInput)),
                        provider_kind: record.provider_kind,
                        bound_agent_id: record.bound_agent_id,
                        identity,
                        input,
                    },
                    Some(&peer),
                )
                .await;
            let Some(permit) = steer_permit(admission)? else {
                return Ok(());
            };
            drop(lock);
            drop(lease);
            permit.consume().await?;
        } else {
            let (binding, bind) = self.bind_automation_command(context, &peer).await?;
            self.execution()
                .submit_local_input(
                    &binding,
                    &bind,
                    input,
                    None,
                    LocalInputSource::Agent {
                        origin: &origin,
                        command: command(&d, IdempotentCommand::TurnSubmission),
                        created_at: d.created_at,
                    },
                    None,
                )
                .await?;
        }
        Ok(())
    }
}

fn command(delivery: &Delivery, command: IdempotentCommand) -> AgentCommandIdentity {
    AgentCommandIdentity {
        command,
        idempotency_key: format!("agent:{}", delivery.operation_id),
        request_id: delivery.operation_id.clone(),
        request_hash: format!(
            "{:x}",
            Sha256::new()
                .chain_update(delivery.brief.as_bytes())
                .chain_update([0])
                .chain_update(delivery.file_ids.as_deref().unwrap_or_default())
                .finalize()
        ),
    }
}

// Unsupported live input or a Turn finishing during preflight leaves the revision
// pending until idle. Never retry a potentially committed admission as a new Turn.
fn steer_permit(
    admission: TalosResult<TalosResult<agent_protocol::AgentAdmission>>,
) -> TalosResult<Option<agent_protocol::AgentAdmissionPermit>> {
    match admission.flatten() {
        Err(error)
            if matches!(
                error.error_code(),
                ErrorCode::InvalidRequest | ErrorCode::ResourceNotFound
            ) && !agent_protocol::AgentAdmissionUnconfirmed::contains(&error) =>
        {
            Ok(None)
        }
        other => other.map(|admission| Some(admission.permit)),
    }
}

#[cfg(test)]
#[path = "dispatch_tests.rs"]
mod tests;
