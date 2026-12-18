//! Authenticated client `session/send` routing and authorized `session/history` delivery attribution.

use std::collections::HashMap;

use talos_agent_api::SessionHistoryTurn;
use talos_error::{ErrorCode, TalosError};
use talos_store::session::SessionRecord;
use talos_types::{
    SessionDeliveryInput, SessionSendInput, SessionSendRequest, SessionSendResponse,
    SessionTreeIdentity,
};

use super::TalosService;
use crate::{Actor, ServiceResult};

const EMBEDDED_NODE_ID: &str = "embedded";

impl TalosService {
    /// Reserve or replay an authenticated client Session delivery on the embedded local Worker.
    ///
    /// Target and forward source Sessions are verified on every call including replays, and
    /// unsupported Worker routes are rejected before any durable reservation occurs.
    pub async fn send_session_message(
        &self,
        actor: &Actor,
        request: SessionSendRequest,
    ) -> ServiceResult<SessionSendResponse> {
        if actor.user_id.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Session delivery requires an authenticated actor.",
            ));
        }

        let target = self.access.load_session(actor, &request.session_id).await?;
        if target.execution_node_id != EMBEDDED_NODE_ID {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Session delivery is supported only for Sessions on the embedded local Worker.",
            ));
        }
        self.access
            .ensure_worker_access(actor, &target.execution_node_id)
            .await?;

        if let SessionSendInput::Forward { turn, .. } = &request.input {
            let source = self.access.load_session(actor, &turn.session_id).await?;
            if source.execution_node_id != EMBEDDED_NODE_ID {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Forwarding is supported only from Sessions on the embedded local Worker.",
                ));
            }
            self.access
                .ensure_worker_access(actor, &source.execution_node_id)
                .await?;
        }

        let port = self.turns.embedded_session_delivery_port().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Embedded local Worker is unavailable for Session delivery.",
            )
        })?;
        if let Some(receipt) = port
            .replay_client_delivery(&actor.user_id, request.clone())
            .await?
        {
            return Ok(receipt);
        }
        let _ownership = self.turns.pin_session(&request.session_id)?;
        let _delivery_gate = self
            .acquire_delivery_policy_gate(port.as_ref(), &request.session_id)
            .await;
        let _execution_guard = self.execution_gate.for_node("embedded").read_owned().await;
        let target = self.access.load_session(actor, &request.session_id).await?;
        let context = match self.delivery_policy_context(&target).await {
            Ok(context) => context,
            Err(error) => {
                // A concurrent identical send may have committed while we awaited its gate.
                return match port.replay_client_delivery(&actor.user_id, request).await? {
                    Some(receipt) => Ok(receipt),
                    None => Err(error),
                };
            }
        };
        port.reserve_client_delivery(&actor.user_id, request, &context)
            .await
    }

    pub async fn get_session_history(
        &self,
        actor: &Actor,
        request: talos_types::SessionHistoryRequest,
    ) -> ServiceResult<talos_agent_api::SessionHistoryResponse> {
        let session = self
            .access
            .load_history_session(actor, &request.session_id)
            .await?;
        self.refresh_embedded_history_projection(&session).await;
        let mut response = self
            .history
            .read_sorted(
                &request.session_id,
                request.cursor.as_deref(),
                request.limit,
                request.sort.unwrap_or_default(),
            )
            .await?;
        if request.include_delivery_input {
            self.resolve_history_delivery_inputs(actor, &session, &mut response.data)
                .await?;
        }
        Ok(response)
    }

    /// Project any newly committed embedded Worker events before reading canonical history so
    /// Worker-drained delivery Turns appear without Worker-to-Server callbacks.
    pub(super) async fn refresh_embedded_history_projection(&self, session: &SessionRecord) {
        if session.execution_node_id != EMBEDDED_NODE_ID
            || self.turns.embedded_session_delivery_port().is_none()
        {
            return;
        }
        let Ok(true) = self.sessions.supports_worker_execution(&session.id).await else {
            return;
        };
        if let Err(error) = self.turns.refresh_active_turn(session).await {
            if !error.is_code(ErrorCode::ServiceUnavailable)
                && !error.is_code(ErrorCode::Timeout)
                && !error.is_code(ErrorCode::SessionNotFound)
                && !error.is_code(ErrorCode::SessionHeld)
            {
                talos_logging::report_error(&error);
            }
        }
    }

    /// Resolve authorized `SessionHistoryTurn.deliveryInput` attribution for returned Turns,
    /// redacting any details whose owning delivery or forward source is inaccessible.
    pub(super) async fn resolve_history_delivery_inputs(
        &self,
        actor: &Actor,
        session: &SessionRecord,
        turns: &mut [SessionHistoryTurn],
    ) -> ServiceResult<()> {
        if turns.is_empty() {
            return Ok(());
        }
        let identities: Vec<_> = turns.iter().map(|turn| turn.identity.clone()).collect();
        let delivery_ids = self.history.read_delivery_input_ids(&identities).await?;
        if delivery_ids.is_empty() {
            return Ok(());
        }
        let embedded_port = (session.execution_node_id == EMBEDDED_NODE_ID)
            .then(|| self.turns.embedded_session_delivery_port())
            .flatten();
        let mut session_access: HashMap<(String, Option<u64>), bool> = HashMap::new();

        for turn in turns {
            let key = (
                turn.identity.session_id.clone(),
                turn.identity.turn_id.clone(),
            );
            let Some(delivery_id) = delivery_ids.get(&key).cloned() else {
                continue;
            };
            let attribution = match (&embedded_port, !actor.user_id.trim().is_empty()) {
                (Some(port), true) => {
                    port.read_delivery_attribution(&delivery_id, &actor.user_id)
                        .await?
                }
                _ => None,
            };
            let attribution = match attribution {
                Some(attribution)
                    if attribution.admitted_turn_id.as_deref()
                        == Some(turn.identity.turn_id.as_str())
                        && self
                            .can_disclose_delivery_session(
                                actor,
                                &attribution.target_session_id,
                                Some(attribution.target_generation),
                                &mut session_access,
                            )
                            .await =>
                {
                    Some(attribution)
                }
                _ => None,
            };
            let Some(attribution) = attribution else {
                turn.delivery_input = Some(SessionDeliveryInput {
                    delivery_id,
                    trigger_source: None,
                    message_id: None,
                    author: None,
                    source_turn: None,
                });
                continue;
            };
            let is_forward = attribution.forward_source_turn.is_some();
            let source_turn = match attribution.forward_source_turn {
                None => None,
                Some(source_turn) => {
                    let allowed = self
                        .can_disclose_delivery_session(
                            actor,
                            &source_turn.session_id,
                            attribution.forward_source_generation,
                            &mut session_access,
                        )
                        .await;
                    allowed.then_some(source_turn)
                }
            };
            let author_source_allowed = match attribution.author_source_turn.as_ref() {
                Some(source) => {
                    self.can_disclose_delivery_session(
                        actor,
                        &source.session_id,
                        attribution.author_source_generation,
                        &mut session_access,
                    )
                    .await
                }
                None => true,
            };
            let source_turn = source_turn.filter(|_| author_source_allowed);
            turn.delivery_input = Some(SessionDeliveryInput {
                delivery_id,
                trigger_source: Some(attribution.trigger_source),
                message_id: (author_source_allowed && (!is_forward || source_turn.is_some()))
                    .then_some(attribution.message_id),
                author: (author_source_allowed && (!is_forward || source_turn.is_some()))
                    .then_some(attribution.author),
                source_turn,
            });
        }
        Ok(())
    }

    async fn can_disclose_delivery_session(
        &self,
        actor: &Actor,
        source_session_id: &str,
        expected_generation: Option<u64>,
        cache: &mut HashMap<(String, Option<u64>), bool>,
    ) -> bool {
        let key = (source_session_id.to_owned(), expected_generation);
        if let Some(allowed) = cache.get(&key) {
            return *allowed;
        }
        let allowed = async {
            let Ok(source) = self
                .access
                .load_history_session(actor, source_session_id)
                .await
            else {
                return false;
            };
            if source.execution_node_id != EMBEDDED_NODE_ID
                || !matches!(source.tree_identity, SessionTreeIdentity::Primary)
            {
                return false;
            }
            if self
                .access
                .ensure_worker_access(actor, &source.execution_node_id)
                .await
                .is_err()
            {
                return false;
            }
            if let Some(expected_generation) = expected_generation {
                let Ok(current_generation) =
                    self.sessions.product_history_generation(&source.id).await
                else {
                    return false;
                };
                if current_generation != expected_generation {
                    return false;
                }
            }
            true
        }
        .await;
        cache.insert(key, allowed);
        allowed
    }
}
