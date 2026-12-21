//! The journal owns progress. Only effects awaiting presentation cross this boundary.
use super::TimelineEventService;
use agent_protocol::{AgentSessionEventCursor, SessionTimelineRequest as Query};
use talos_error::{TalosError, TalosResult};

pub(crate) struct PendingEffect {
    pub cursor: AgentSessionEventCursor,
    pub identity: talos_agent_api::AgentTurnRef,
    pub occurred_at: i64,
    pub completed: bool,
    pub registration_warning: Option<talos_types::AutomationMode>,
}

impl TimelineEventService {
    pub(crate) async fn delivery_cursor(
        &self,
        id: &str,
    ) -> TalosResult<Option<AgentSessionEventCursor>> {
        let reply = self
            .timeline(
                id,
                Query {
                    delivery: true,
                    ..Default::default()
                },
            )
            .await?;
        Ok(
            (reply.delivered_offset > 0).then(|| AgentSessionEventCursor {
                session_id: id.into(),
                generation: reply.generation,
                offset: reply.delivered_offset,
            }),
        )
    }

    pub(crate) async fn pending_worker_settlements(
        &self,
        id: &str,
    ) -> TalosResult<Vec<PendingEffect>> {
        let reply = self
            .timeline(
                id,
                Query {
                    delivery: true,
                    pending_effects: true,
                    ..Default::default()
                },
            )
            .await?;
        reply
            .pending
            .into_iter()
            .map(|fact| {
                Ok(PendingEffect {
                    cursor: AgentSessionEventCursor {
                        session_id: id.into(),
                        generation: reply.generation,
                        offset: fact.offset,
                    },
                    identity: talos_agent_api::AgentTurnRef::new(id, fact.turn_id),
                    occurred_at: fact.occurred_at,
                    completed: fact.completed,
                    registration_warning: match fact.missing_registration.as_deref() {
                        None => None,
                        Some("goal") => Some(talos_types::AutomationMode::Goal),
                        Some("loop") => Some(talos_types::AutomationMode::Loop),
                        _ => {
                            return Err(TalosError::internal(
                                "Worker returned an invalid automation mode.",
                            ))
                        }
                    },
                })
            })
            .collect()
    }

    pub(crate) async fn complete_worker_settlement(
        &self,
        cursor: &AgentSessionEventCursor,
    ) -> TalosResult<()> {
        self.timeline(
            &cursor.session_id,
            Query {
                delivery: true,
                generation: cursor.generation,
                settled_offset: Some(cursor.offset),
                ..Default::default()
            },
        )
        .await?;
        Ok(())
    }
}
