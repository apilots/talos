//! Shared synthetic execution facts for product-side projection tests.
use crate::session::{SessionStore, SqliteSessionStore};
use agent_protocol::{
    AgentCommittedEvent, AgentExecutionPurpose, AgentExecutionSettlement, AgentSessionEventCursor,
};
use talos_agent_api::{AgentEvent, AgentEventPayload, AgentMessageRole, AgentRunMetrics};
use talos_error::{TalosError, TalosResult};

pub struct TestExecutionEvents {
    pub events: Vec<AgentEvent>,
    pub metrics: Option<AgentRunMetrics>,
    pub automation_origin: Option<talos_types::AutomationTurnOrigin>,
    pub purpose: AgentExecutionPurpose,
    pub after_cursor: Option<Option<AgentSessionEventCursor>>,
    pub history_supplement: Option<talos_agent_api::trajectory::SessionHistorySupplement>,
}
impl TestExecutionEvents {
    pub fn new(events: Vec<AgentEvent>) -> Self {
        Self {
            events,
            metrics: None,
            automation_origin: None,
            purpose: AgentExecutionPurpose::Turn,
            after_cursor: None,
            history_supplement: None,
        }
    }
}

use crate::session::AgentEventRecord;
#[derive(Debug, PartialEq)]
pub struct DeliveryCommit {
    pub events: Vec<AgentEventRecord>,
    #[cfg(any(test, feature = "test-support"))]
    pub active_turn: Option<talos_agent_api::TimelineActiveTurn>,
    pub cursor: AgentSessionEventCursor,
}

pub fn last_projected_event(commit: DeliveryCommit) -> crate::session::AgentEventRecord {
    commit
        .events
        .into_iter()
        .last()
        .expect("terminal execution projection")
}

pub trait ProjectTestEvents {
    fn project_test_events(
        &self,
        batch: TestExecutionEvents,
    ) -> impl std::future::Future<Output = TalosResult<DeliveryCommit>> + Send;
}
impl ProjectTestEvents for SqliteSessionStore {
    async fn project_test_events(&self, batch: TestExecutionEvents) -> TalosResult<DeliveryCommit> {
        let first = batch
            .events
            .first()
            .ok_or_else(|| TalosError::internal("Execution fixture needs events"))?;
        let session_id = first.identity.session_id.clone();
        self.get_session_record(&session_id)
            .await?
            .ok_or_else(|| TalosError::internal("Execution fixture needs a product Session"))?;
        let journal = self.test_journal().await;
        let scope = agent_protocol::AgentSessionContext {
            session_id: session_id.clone(),
            ..crate::test_fixtures::session()
        };
        let generation = journal
            .execution
            .execution_state(&scope)
            .await?
            .map(|state| state.history_cursor.history_generation)
            .unwrap_or_default();
        let after_cursor = match batch.after_cursor {
            Some(cursor) => cursor,
            None => crate::test_fixtures::delivery_cursor(&journal.execution, &session_id).await?,
        };
        let offset = after_cursor.as_ref().map_or(0, |cursor| cursor.offset);
        let events = batch
            .events
            .into_iter()
            .enumerate()
            .map(|(index, event)| {
                let user_message = match &event.payload {
                    AgentEventPayload::MessageCompleted(message)
                        if message.role == AgentMessageRole::User =>
                    {
                        Some(message)
                    }
                    _ => None,
                };
                let automation_input = user_message.and_then(|message| {
                    batch.automation_origin.clone().map(|origin| {
                        talos_types::AutomationInputOrigin {
                            message_id: message.message_id.clone(),
                            origin,
                        }
                    })
                });
                let metrics = batch.metrics.clone().unwrap_or_default();
                let settlement = match &event.payload {
                    AgentEventPayload::WaitingForInput(_) => {
                        Some(AgentExecutionSettlement::WaitingForInput { metrics })
                    }
                    payload if payload.is_terminal() => Some(AgentExecutionSettlement::Finished {
                        missing_registration: None,
                        metrics,
                        memory_usage: vec![],
                    }),
                    _ => None,
                };
                let history_supplement = event
                    .payload
                    .is_terminal()
                    .then(|| batch.history_supplement.clone())
                    .flatten();
                AgentCommittedEvent {
                    cursor: AgentSessionEventCursor {
                        session_id: session_id.clone(),
                        generation,
                        offset: offset + index as i64 + 1,
                    },
                    event,
                    settlement,
                    execution_purpose: batch.purpose,
                    automation_input,
                    command: None,
                    execution_model: None,
                    history_supplement,
                }
            })
            .collect::<Vec<_>>();
        crate::test_fixtures::seed_events(&journal.execution, &session_id, generation, &events)
            .await?;
        // Event offsets belong to the complete execution journal, not one Session.
        // Read the committed pages instead of inventing offsets for later Sessions.
        let mut committed = Vec::new();
        let mut after = after_cursor;
        let cursor = loop {
            let page = journal
                .execution
                .read_events(agent_protocol::AgentSessionEventsParams {
                    session: scope.clone(),
                    after_cursor: after,
                    limit: agent_protocol::MAX_EXECUTION_PAGE_EVENTS,
                })
                .await?;
            crate::test_fixtures::acknowledge(&journal.execution, &page).await?;
            let more = page.has_more;
            let cursor = page.next_cursor;
            committed.extend(page.events);
            if !more {
                break cursor;
            }
            after = Some(cursor);
        };
        let mut commit = DeliveryCommit {
            events: committed
                .into_iter()
                .map(|fact| AgentEventRecord {
                    event_seq: fact.cursor.offset,
                    persisted_at: fact.event.occurred_at,
                    event: fact.event,
                })
                .collect(),
            active_turn: None,
            cursor,
        };
        let page = journal
            .timeline(
                &session_id,
                generation,
                agent_protocol::SessionTimelineRequest {
                    descending: true,
                    limit: Some(commit.events.len() as u32),
                    ..Default::default()
                },
            )
            .await?;
        for (event, position) in commit.events.iter_mut().rev().zip(page.positions) {
            assert_eq!(position.sequence, Some(event.event.sequence));
            assert_eq!(position.turn_id, event.event.identity.turn_id);
            event.event_seq = position.event_seq;
            event.persisted_at = position.persisted_at;
        }
        let page = journal
            .timeline(
                &session_id,
                generation,
                agent_protocol::SessionTimelineRequest {
                    active: true,
                    ..Default::default()
                },
            )
            .await?;
        commit.active_turn = page
            .active_json
            .map(|body| serde_json::from_str(&body).unwrap());
        Ok(commit)
    }
}

/// Minimal product binding for tests that only inspect synthetic execution facts.
pub fn test_session_record(session_id: &str) -> crate::session::SessionRecord {
    crate::session::SessionRecord {
        session_kind: talos_types::SessionKind::Standard,
        id: session_id.into(),
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: None,
        tree_root_session_id: None,
        workspace_id: "default".into(),
        title: talos_types::DEFAULT_SESSION_TITLE.into(),
        user_id: "user-1".into(),
        source_type: talos_types::talos::SessionSourceType::System,
        source_provider: talos_types::talos::SessionSourceProvider::System,
        environment: None,
        created_at: 1,
        last_activity: 1,
        message_count: 0,
        latest_turn_seq: 0,
        usage: talos_types::SessionUsage::default(),
        conf: talos_types::SessionConf::default(),
        project_id: None,
        current_directory: None,
        pinned: false,
    }
}

/// Isolated real execution database and JSONL files, created only for journal tests.
pub struct Journal {
    pub execution: std::sync::Arc<crate::SqliteExecutionStore>,
    _dir: tempfile::TempDir,
}

impl Journal {
    pub(crate) async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let execution = crate::SqliteExecutionStore::open(&dir.path().join("execution.sqlite"))
            .await
            .unwrap();
        Self {
            execution: std::sync::Arc::new(execution),
            _dir: dir,
        }
    }

    pub async fn timeline(
        &self,
        id: &str,
        generation: u64,
        mut request: agent_protocol::SessionTimelineRequest,
    ) -> TalosResult<agent_protocol::SessionTimeline> {
        let scope = crate::test_fixtures::session();
        request.provider_kind = scope.provider_kind;
        request.bound_agent_id = scope.bound_agent_id;
        request.session_id = id.into();
        request.generation = generation;
        self.execution
            .session_timeline(&scope.workspace.user_id, request)
            .await
    }
}

#[cfg(test)]
impl crate::session::SessionRecord {
    pub(crate) fn into_binding(self) -> crate::session::SessionBinding {
        crate::session::SessionBinding {
            id: self.id,
            session_kind: self.session_kind,
            provider_kind: self.provider_kind,
            bound_agent_id: self.bound_agent_id,
            tree_root_session_id: self.tree_root_session_id,
            workspace_id: self.workspace_id,
            user_id: self.user_id,
            source_type: self.source_type,
            source_provider: self.source_provider,
            created_at: self.created_at,
            project_id: self.project_id,
        }
    }
}

impl SqliteSessionStore {
    pub async fn test_journal(&self) -> &Journal {
        self.journal.get_or_init(Journal::new).await
    }
}
