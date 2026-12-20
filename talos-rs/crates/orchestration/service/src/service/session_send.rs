//! Authenticated client `session/send` routing and authorized `session/history` delivery attribution.

use std::collections::HashMap;

use agent_protocol::{DeliveryCommand, DeliveryScope};
use talos_agent_api::SessionHistoryTurn;
use talos_error::{ErrorCode, TalosError};
use talos_store::session::SessionRecord;
use talos_types::{
    AgentRef, AgentTurnRef, SessionDeliveryAuthor, SessionDeliveryInput,
    SessionDeliveryTriggerSource, SessionSendInput, SessionSendRequest, SessionSendResponse,
    SessionTreeIdentity,
};

use super::TalosService;
use crate::{Actor, ServiceResult};

impl TalosService {
    /// Authorize both ends before waking the selected Worker, including on replay.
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
        let node = &target.execution_node_id;
        self.access.ensure_worker_access(actor, node).await?;
        if let SessionSendInput::Forward { turn, .. } = &request.input {
            let source = self.access.load_session(actor, &turn.session_id).await?;
            if source.execution_node_id != *node {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Forwarding requires Sessions on the same Worker.",
                ));
            }
        }
        let _ownership = self.turns.pin_session(&request.session_id)?;
        let _admission = self.nodes.acquire_managed_worker(actor, node).await?;
        let _guard = self.execution_gate.for_node(node).read_owned().await;
        let target = self.access.load_session(actor, &request.session_id).await?;
        if target.execution_node_id != *node {
            return Err(TalosError::authorization_denied());
        }
        self.sessions.ensure_execution_supported(&target.id).await?;
        let prepared = async {
            self.turns.import_before_admission(&target).await?;
            self.sessions
                .build_prepared_agent_context(&target, AgentTurnRef::new(&target.id, ""), None)
                .await
        }
        .await;
        let context = match prepared {
            Ok(context) => context,
            Err(error) => {
                // A receipt outlives its model or checkout. Normal reservation replays atomically.
                let scope = self.sessions.build_agent_session_context(&target).await?;
                return self
                    .sessions
                    .delivery_command(
                        DeliveryScope::Saved(Box::new(scope)),
                        &actor.user_id,
                        DeliveryCommand::Replay(request),
                    )
                    .await?
                    .receipt
                    .ok_or(error);
            }
        };
        let receipt = self
            .sessions
            .delivery_command(
                DeliveryScope::Prepared(Box::new(context)),
                &actor.user_id,
                DeliveryCommand::Reserve(request),
            )
            .await?
            .receipt
            .ok_or_else(|| TalosError::internal("Missing Worker delivery receipt"))?;
        self.turns.observe_worker(&target, u64::MAX);
        Ok(receipt)
    }

    pub async fn get_session_history(
        &self,
        actor: &Actor,
        request: talos_types::SessionHistoryRequest,
    ) -> ServiceResult<talos_agent_api::SessionHistoryResponse> {
        let session = self
            .prepare_history_read(actor, &request.session_id)
            .await?;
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

    /// Resolve authorized `SessionHistoryTurn.deliveryInput` attribution for returned Turns,
    /// redacting any details whose owning delivery or forward source is inaccessible.
    async fn resolve_history_delivery_inputs(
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
        let node = &session.execution_node_id;
        let mut attributions = HashMap::new();
        if !actor.user_id.trim().is_empty()
            && self.access.ensure_worker_access(actor, node).await.is_ok()
            && !self
                .sessions
                .execution_node_permanently_removed(session)
                .await?
        {
            let scope = self.sessions.build_agent_session_context(session).await?;
            let ids: Vec<_> = delivery_ids.values().cloned().collect();
            for page in ids.chunks(agent_protocol::DELIVERY_ATTRIBUTION_PAGE) {
                match self
                    .sessions
                    .delivery_command(
                        DeliveryScope::Saved(Box::new(scope.clone())),
                        &actor.user_id,
                        DeliveryCommand::Attribution {
                            delivery_ids: page.to_vec(),
                        },
                    )
                    .await
                {
                    Ok(reply) => attributions.extend(
                        reply
                            .attributions
                            .into_iter()
                            .map(|item| (item.delivery_id.clone(), item)),
                    ),
                    Err(error)
                        if error.is_code(ErrorCode::ServiceUnavailable)
                            || error.is_code(ErrorCode::Timeout)
                            || error.is_code(ErrorCode::PermissionDenied)
                            || error.is_code(ErrorCode::SessionNotFound) =>
                    {
                        break
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        let mut session_access: HashMap<(String, u64), bool> = HashMap::new();

        for turn in turns {
            let key = (
                turn.identity.session_id.clone(),
                turn.identity.turn_id.clone(),
            );
            let Some(delivery_id) = delivery_ids.get(&key).cloned() else {
                continue;
            };
            let attribution = attributions.remove(&delivery_id);
            let attribution = match attribution {
                Some(attribution)
                    if attribution.delivery_id == delivery_id
                        && attribution.admitted_turn_id.as_deref()
                            == Some(turn.identity.turn_id.as_str())
                        && self
                            .can_disclose_delivery_session(
                                node,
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
                            node,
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
                        node,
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
                trigger_source: Some(match attribution.trigger_source {
                    SessionDeliveryAuthor::User { user_id } => {
                        SessionDeliveryTriggerSource::User { user_id }
                    }
                    SessionDeliveryAuthor::Agent { agent_id } => {
                        SessionDeliveryTriggerSource::Agent {
                            agent: AgentRef {
                                node_id: node.clone(),
                                agent_id,
                            },
                        }
                    }
                }),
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
        node: &str,
        actor: &Actor,
        source_session_id: &str,
        expected_generation: Option<u64>,
        cache: &mut HashMap<(String, u64), bool>,
    ) -> bool {
        let Some(expected_generation) = expected_generation else {
            return false;
        };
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
            if source.execution_node_id != node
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
            self.sessions
                .product_history_generation(&source.id)
                .await
                .is_ok_and(|generation| generation == expected_generation)
        }
        .await;
        cache.insert(key, allowed);
        allowed
    }
}
