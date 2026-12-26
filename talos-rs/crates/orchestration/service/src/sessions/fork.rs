use crate::{Actor, ServiceResult, TalosService};
use sha2::{Digest, Sha256};
use talos_error::{ErrorCode, TalosError};
use talos_types::{SessionForkRequest, SessionInfo};

impl TalosService {
    /// Extend the caller's completed conversation in an independently owned Session.
    pub async fn fork_session(
        &self,
        actor: &Actor,
        request: SessionForkRequest,
    ) -> ServiceResult<SessionInfo> {
        if request.session_id.trim().is_empty()
            || request.at_turn_id.trim().is_empty()
            || request.request_id.trim().is_empty()
            || request.request_id.len() > 256
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Fork requires a source Session, a terminal Turn and a bounded request ID.",
            ));
        }
        let key = serde_json::to_vec(&(&actor.user_id, &request.session_id, &request.request_id))
            .map_err(|error| {
            TalosError::internal_with_source("Encode Session Fork identity.", error)
        })?;
        let hash = Sha256::digest(key);
        let id = uuid::Builder::from_custom_bytes(hash[..16].try_into().expect("SHA-256 prefix"))
            .into_uuid()
            .to_string();
        // Serialize identical concurrent fork requests before reserving SessionGate
        // so idempotent retries wait for the in-flight fork and return the same child.
        let _fork = self
            .execution_gate
            .for_key(&format!("fork:{id}"))
            .write_owned()
            .await;
        let child_exists = self.sessions.load_binding(&id).await?.is_some();
        let binding_id = if child_exists {
            &id
        } else {
            &request.session_id
        };
        let binding = self.access.load_session_binding(actor, binding_id).await?;
        if binding.session_kind != talos_types::SessionKind::Standard {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Fork is available for standard Sessions only.",
            ));
        }
        if binding.tree_root_session_id.is_some() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Fork is available for primary Sessions only.",
            ));
        }
        if binding.bound_agent_id.is_some()
            || self
                .sessions
                .find_agent_conversation(&binding.id)
                .await?
                .is_some()
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Fork is available for ordinary Provider Sessions only.",
            ));
        }
        self.sessions
            .ensure_execution_supported(&binding.id)
            .await?;
        self.connect_selected_computer(actor, talos_types::LOCAL_COMPUTER_ID)
            .await?;
        let binding = self.sessions.resolve_settings(binding).await?;
        let lock_source = !child_exists && self.turns.uses_native_sessions(&binding);
        if lock_source {
            let (first_id, second_id) = if request.session_id < id {
                (request.session_id.as_str(), id.as_str())
            } else {
                (id.as_str(), request.session_id.as_str())
            };
            let _first_pin = self.turns.pin_session(first_id)?;
            let _second_pin = self.turns.pin_session(second_id)?;
            self.turns
                .run_fork_maintenance(first_id, second_id, || async {
                    self.turns
                        .reconcile_session_if_needed(&request.session_id)
                        .await?;
                    let (child, cutoff) = self
                        .turns
                        .fork_session_history(
                            &binding,
                            &request.session_id,
                            child_exists,
                            &id,
                            request.at_turn_id,
                        )
                        .await?;
                    self.turns.project_fork_history(&child, cutoff).await?;
                    self.get_session(actor, &id).await
                })
                .await
        } else {
            let _child = self.turns.pin_session(&id)?;
            self.turns
                .run_session_maintenance(&id, || async {
                    let (child, cutoff) = self
                        .turns
                        .fork_session_history(
                            &binding,
                            &request.session_id,
                            child_exists,
                            &id,
                            request.at_turn_id,
                        )
                        .await?;
                    self.turns.project_fork_history(&child, cutoff).await?;
                    self.get_session(actor, &id).await
                })
                .await
        }
    }
}
