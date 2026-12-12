use std::collections::BTreeSet;
use std::sync::Mutex;

use async_trait::async_trait;
use talos_error::TalosResult;
use talos_store::session::{
    AccumulateSessionUsageParams, PatchSessionParams, SessionQuery, SessionRecord, SessionStore,
    SessionSummary, SessionTreeIdentity,
};
use talos_types::{ContextUsage, SessionUsage};

#[derive(Default)]
pub(crate) struct RecordingSessionStore {
    pub(crate) records: Mutex<Vec<SessionRecord>>,
    pub(crate) history_cursor: Mutex<Option<talos_types::SessionHistoryCursor>>,
    pub(crate) legacy_sessions: Mutex<BTreeSet<String>>,
    pub(crate) listed_queries: Mutex<Vec<SessionQuery>>,
}

impl RecordingSessionStore {
    pub(crate) fn from_records(records: Vec<SessionRecord>) -> Self {
        Self {
            records: Mutex::new(records),
            ..Self::default()
        }
    }
}

#[async_trait]
impl SessionStore for RecordingSessionStore {
    async fn ensure_worker_execution_session(&self, session_id: &str) -> TalosResult<()> {
        if self.legacy_sessions.lock().unwrap().contains(session_id) {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "This Session is read-only history.",
            ));
        }
        Ok(())
    }

    async fn get_history_cursor(
        &self,
        _session_id: &str,
    ) -> TalosResult<Option<talos_types::SessionHistoryCursor>> {
        Ok(self.history_cursor.lock().unwrap().clone())
    }
    async fn set_generated_title(
        &self,
        identity: &talos_agent_api::AgentTurnRef,
        title: &str,
    ) -> TalosResult<bool> {
        let mut records = self.records.lock().unwrap();
        let record = records
            .iter_mut()
            .find(|record| record.id == identity.session_id);
        if let Some(record) = record {
            record.title = title.to_string();
            return Ok(true);
        }
        Ok(false)
    }

    async fn insert_session_record(&self, record: &SessionRecord) -> TalosResult<()> {
        self.records.lock().unwrap().push(record.clone());
        Ok(())
    }

    async fn get_session_record(&self, session_id: &str) -> TalosResult<Option<SessionRecord>> {
        Ok(self
            .records
            .lock()
            .unwrap()
            .iter()
            .find(|record| record.id == session_id)
            .cloned())
    }

    async fn get_subagent_record(
        &self,
        tree_root_session_id: &str,
        agent_path: &talos_types::AgentPath,
    ) -> TalosResult<Option<SessionRecord>> {
        Ok(self
            .records
            .lock()
            .unwrap()
            .iter()
            .find(|record| match &record.tree_identity {
                SessionTreeIdentity::Subagent {
                    tree_root_session_id: root,
                    path,
                    ..
                } => root == tree_root_session_id && path == agent_path,
                SessionTreeIdentity::Primary => false,
            })
            .cloned())
    }

    async fn list_session_records(&self, query: &SessionQuery) -> TalosResult<Vec<SessionRecord>> {
        self.listed_queries.lock().unwrap().push(query.clone());
        let offset = query.offset.unwrap_or_default();
        let limit = query.limit.unwrap_or(usize::MAX);
        Ok(self
            .records
            .lock()
            .unwrap()
            .iter()
            .filter(|record| {
                query
                    .user_id
                    .as_ref()
                    .is_none_or(|user_id| &record.user_id == user_id)
            })
            .filter(|record| {
                query
                    .project_id
                    .as_ref()
                    .is_none_or(|project_id| record.project_id.as_ref() == Some(project_id))
            })
            .skip(offset)
            .take(limit)
            .cloned()
            .collect())
    }

    async fn active_session_ids(
        &self,
        _session_ids: &[String],
    ) -> TalosResult<std::collections::BTreeSet<String>> {
        Ok(std::collections::BTreeSet::new())
    }

    async fn count_session_records(&self, query: &SessionQuery) -> TalosResult<usize> {
        Ok(self
            .records
            .lock()
            .unwrap()
            .iter()
            .filter(|record| {
                query
                    .user_id
                    .as_ref()
                    .is_none_or(|user_id| &record.user_id == user_id)
            })
            .count())
    }

    async fn summarize_sessions(&self, user_id: &str) -> TalosResult<SessionSummary> {
        let records = self.records.lock().unwrap();
        let (session_count, message_count) = records
            .iter()
            .filter(|record| record.user_id == user_id)
            .fold((0_u64, 0_u64), |(count, messages), record| {
                (count + 1, messages + record.message_count)
            });
        Ok(SessionSummary {
            session_count,
            message_count,
        })
    }

    async fn has_active_subagent_turn(&self, _tree_root_session_id: &str) -> TalosResult<bool> {
        Ok(false)
    }

    async fn has_nonterminal_turns(&self, _node_id: Option<&str>) -> TalosResult<bool> {
        Ok(false)
    }

    async fn patch_session(
        &self,
        params: PatchSessionParams,
    ) -> TalosResult<Option<SessionRecord>> {
        let mut records = self.records.lock().unwrap();
        let Some(stored) = records
            .iter_mut()
            .find(|stored| stored.id == params.session_id)
        else {
            return Ok(None);
        };
        use talos_store::session::SessionRecordPatch;
        match params.change {
            SessionRecordPatch::Settings {
                conf,
                current_directory,
                pinned,
            } => {
                stored.conf = conf;
                stored.current_directory = current_directory;
                if let Some(pinned) = pinned {
                    stored.pinned = pinned;
                }
                stored.last_activity = params.last_activity;
            }
            SessionRecordPatch::Pinned(pinned) => {
                stored.pinned = pinned;
            }
        }
        Ok(Some(stored.clone()))
    }

    async fn accumulate_session_usage(
        &self,
        params: AccumulateSessionUsageParams,
    ) -> TalosResult<Option<SessionRecord>> {
        let mut records = self.records.lock().unwrap();
        let Some(stored) = records
            .iter_mut()
            .find(|stored| stored.id == params.session_id)
        else {
            return Ok(None);
        };
        stored.usage.tokens.accumulate(&params.tokens);
        stored.last_activity = params.last_activity;
        Ok(Some(stored.clone()))
    }

    async fn clear_session_history(&self, session_id: &str, cleared_at: u64) -> TalosResult<bool> {
        let mut records = self.records.lock().unwrap();
        let Some(record) = records.iter_mut().find(|record| record.id == session_id) else {
            return Ok(false);
        };
        record.title = talos_types::DEFAULT_SESSION_TITLE.to_string();
        record.last_activity = cleared_at;
        record.message_count = 0;
        record.latest_turn_seq = 0;
        record.memory_processed_until_event_seq = 0;
        record.usage = SessionUsage::default();
        Ok(true)
    }

    async fn update_context_usage(
        &self,
        session_id: &str,
        context_usage: &ContextUsage,
    ) -> TalosResult<bool> {
        let mut records = self.records.lock().unwrap();
        let Some(stored) = records.iter_mut().find(|stored| stored.id == session_id) else {
            return Ok(false);
        };
        stored.usage.context = Some(context_usage.clone());
        Ok(true)
    }

    async fn advance_memory_processed_until_event_seq(
        &self,
        session_id: &str,
        _expected_until_seq: u64,
        next_until_seq: u64,
    ) -> TalosResult<()> {
        if let Some(record) = self
            .records
            .lock()
            .unwrap()
            .iter_mut()
            .find(|record| record.id == session_id)
        {
            record.memory_processed_until_event_seq = next_until_seq;
        }
        Ok(())
    }

    async fn delete_session_record(&self, session_id: &str) -> TalosResult<bool> {
        let mut records = self.records.lock().unwrap();
        let len_before = records.len();
        records.retain(|record| record.id != session_id);
        Ok(records.len() != len_before)
    }

    async fn discard_unstarted_session(&self, _session_id: &str) -> TalosResult<bool> {
        unreachable!("This fixture does not discard Sessions.")
    }

    async fn delete_session_tree(&self, tree_root_session_id: &str) -> TalosResult<bool> {
        let mut records = self.records.lock().unwrap();
        let len_before = records.len();
        records.retain(|record| {
            record.id != tree_root_session_id
                && !matches!(
                    &record.tree_identity,
                    SessionTreeIdentity::Subagent {
                        tree_root_session_id: root,
                        ..
                    } if root == tree_root_session_id
                )
        });
        Ok(records.len() != len_before)
    }
}
