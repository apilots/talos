//! Read and encode persisted Session records without exposing storage diagnostics to callers.

use std::path::PathBuf;

use super::SqliteSessionStore;
use crate::session::{SessionBinding, SessionRecord};
use crate::sqlite_helpers::{
    decode_json, encode_json, non_negative_i64_as, StorageQueryExt, StorageRowExt,
};
use agent_protocol::{SessionSettings, SessionStatistics};
use talos_error::{TalosError, TalosResult};
use talos_storage::Row;
use talos_types::{
    AgentProviderKind, ContextUsage, SessionConf, SessionKind, SessionUsage, TokenUsage,
    DEFAULT_SESSION_TITLE,
};

pub(super) const SESSION_COLUMNS: &str = "sessions.session_key, sessions.kind, sessions.provider_kind, agents.agent_id AS bound_agent_id, sessions.tree_root_session_id, sessions.user_id, sessions.source_type, sessions.source_provider, sessions.created_at, sessions.workspace_id, sessions.project_id";

pub(super) const SESSION_AGENT_JOIN: &str = "LEFT JOIN agent_session_roots agents ON agents.session_id = COALESCE(sessions.tree_root_session_id, sessions.session_key) AND agents.kind = sessions.kind";

pub(super) const HYDRATED_SESSION_SELECT: &str = "sessions.session_key, sessions.kind, sessions.provider_kind, agents.agent_id AS bound_agent_id, sessions.tree_root_session_id, sessions.user_id, sessions.source_type, sessions.source_provider, sessions.created_at, sessions.workspace_id, sessions.project_id,
    COALESCE(sessions.workspace_user_id, sessions.user_id) AS namespace,
    COALESCE(
        NULLIF(sessions.title, ''),
        CASE WHEN sessions.kind='work' THEN
            (SELECT w.title FROM agent_work_roots r JOIN agent_work w USING(work_id)
             WHERE r.session_id=sessions.session_key)
        ELSE (SELECT json_extract(t.result_json, '$.outcome.title')
         FROM session_title_results t
         WHERE t.session_id = sessions.session_key
           AND t.generation = sessions.generation
           AND json_extract(t.result_json, '$.outcome.type') = 'generated'
         ORDER BY t.rowid LIMIT 1) END,
        ''
    ) AS resolved_title,
    COALESCE(sessions.pinned, 0) AS pinned,
    sessions.settings,
    sessions.initial_statistics,
    (sessions.active_turn_id IS NOT NULL) AS has_active_turn,
    COALESCE(json_extract(sessions.binding_json, '$._execution_scope.last_activity'), 0) AS scope_last_activity,
    EXISTS(
        SELECT 1 FROM execution_events e
        WHERE e.session_id = sessions.session_key
          AND e.generation = sessions.generation
          AND (sessions.kind <> 'primary' OR e.event_offset <= sessions.primary_legacy_offset)
          AND e.event_kind = 'turnCompleted'
          AND json_extract(e.settlement_json, '$.type') = 'finished'
    ) OR (sessions.kind='primary' AND EXISTS (
        SELECT 1 FROM timeline t WHERE t.session_id=sessions.session_key
            AND t.generation=sessions.generation
            AND json_extract(t.notice_json,'$.notice.content.type')='primaryOutcome'
    )) AS has_history,
    (SELECT COUNT(*) * 2 FROM execution_events e
     WHERE e.session_id = sessions.session_key
       AND e.generation = sessions.generation
       AND (sessions.kind <> 'primary' OR e.event_offset <= sessions.primary_legacy_offset)
          AND e.event_kind = 'turnCompleted'
       AND json_extract(e.settlement_json, '$.type') = 'finished'
       AND EXISTS(
           SELECT 1 FROM execution_events u
           WHERE u.session_id = e.session_id
             AND u.generation = e.generation
             AND u.turn_id = e.turn_id
             AND u.event_kind = 'messageCompleted'
             AND u.message_role = 'user'
             AND u.event_offset < e.event_offset
       ))
    + CASE WHEN sessions.kind='primary' THEN (
        SELECT COUNT(*) FROM primary_user_inputs u
         WHERE u.session_id=sessions.session_key AND u.generation=sessions.generation
           AND u.event_offset > sessions.primary_legacy_offset
           AND EXISTS (SELECT 1 FROM timeline t WHERE t.session_id=u.session_id
                AND t.generation=u.generation AND t.turn_id=u.turn_id
                AND json_extract(t.notice_json,'$.notice.content.type')='primaryOutcome')
    ) + (
        SELECT COUNT(*) FROM timeline t
         WHERE t.session_id=sessions.session_key AND t.generation=sessions.generation
           AND json_extract(t.notice_json,'$.notice.content.type')='primaryOutcome'
           AND json_extract(t.notice_json,'$.notice.content.data.kind') <> 'failed'
           AND COALESCE(json_extract(t.notice_json,'$.notice.content.data.text'),'')<>''
    ) ELSE 0 END AS live_message_count,
    (SELECT json_extract(e.settlement_json, '$.metrics.context')
     FROM execution_events e
     WHERE e.session_id = sessions.session_key
       AND e.generation = sessions.generation
       AND e.event_kind = 'turnCompleted'
       AND json_extract(e.settlement_json, '$.type') = 'finished'
       AND json_extract(e.settlement_json, '$.metrics.context') IS NOT NULL
     ORDER BY e.event_offset DESC LIMIT 1) AS live_context_json,
    (SELECT json_group_array(json(json_extract(e.settlement_json, '$.metrics.usage')))
     FROM execution_events e
     WHERE e.session_id = sessions.session_key
       AND e.generation = sessions.generation
       AND e.event_kind = 'turnCompleted'
       AND json_extract(e.settlement_json, '$.type') = 'finished'
       AND (sessions.generation <> 0
            OR sessions.forked_at_turn_id IS NULL
            OR e.event_offset > COALESCE((
                SELECT MAX(f.event_offset)
                FROM execution_events f
                WHERE f.session_id = sessions.session_key
                  AND f.generation = 0
                  AND f.turn_id = sessions.forked_at_turn_id
                  AND json_extract(f.settlement_json, '$.type') = 'finished'
            ), 0))
     ORDER BY e.event_offset) AS live_usage_json";

pub(super) fn encode_session_settings(record: &SessionRecord) -> TalosResult<String> {
    let settings = SessionSettings {
        model_selection: record.conf.model_selection.clone(),
        permission_mode: record.conf.user_permission_mode,
        current_directory: record
            .current_directory
            .as_deref()
            .map(|p| {
                p.to_str()
                    .map(str::to_owned)
                    .ok_or_else(|| TalosError::internal("Invalid Session directory."))
            })
            .transpose()?,
        environment: record.environment.clone(),
    };
    encode_json(&settings, "Session settings")
}

pub(super) fn encode_initial_statistics(record: &SessionRecord) -> TalosResult<String> {
    let stats = SessionStatistics {
        tokens: (record.usage.tokens != TokenUsage::default()).then(|| record.usage.tokens.clone()),
        context: record.usage.context.clone(),
        message_count: record.message_count,
        created_at: record.created_at,
        last_activity: record.last_activity,
    };
    encode_json(&stats, "Session statistics")
}

pub(super) fn persisted_title(title: &str) -> &str {
    if title.trim() == DEFAULT_SESSION_TITLE {
        ""
    } else {
        title
    }
}

impl SqliteSessionStore {
    #[cfg(test)]
    pub(crate) fn normalized_optional_string(value: Option<String>) -> Option<String> {
        crate::sqlite_helpers::normalized_optional_string(value)
    }

    pub(crate) fn parse_session_record(row: &Row) -> TalosResult<SessionBinding> {
        let id = row.get_string("session_key").unwrap_or_default();
        let tree_root_session_id = row.opt_trimmed("tree_root_session_id");
        if tree_root_session_id.as_deref() == Some(id.as_str()) {
            return Err(TalosError::internal("Session cannot be its own tree root."));
        }
        let kind_raw = row.opt_trimmed("kind").ok_or_else(|| {
            TalosError::internal("Session is missing its kind.")
                .context(format!("session '{id}' is missing its kind"))
        })?;
        let session_kind = SessionKind::parse(&kind_raw)?;
        let provider_raw = row.opt_trimmed("provider_kind").ok_or_else(|| {
            TalosError::internal("Session is missing its provider kind.")
                .context(format!("session '{id}' is missing its provider kind"))
        })?;
        let provider_kind = AgentProviderKind::parse(&provider_raw)?;
        let bound_agent_id = row.opt_trimmed("bound_agent_id");
        let workspace_id = row.opt_trimmed("workspace_id").ok_or_else(|| {
            TalosError::internal("Session is missing its workspace binding.")
                .context(format!("session '{id}' is missing its workspace binding"))
        })?;
        let created_at = non_negative_i64_as(row, "created_at");
        Ok(SessionBinding {
            id,
            session_kind,
            provider_kind,
            bound_agent_id,
            tree_root_session_id,
            workspace_id,
            user_id: row.get_string("user_id").unwrap_or_default(),
            source_type: row.enum_col("source_type", "session source_type")?,
            source_provider: row.enum_col("source_provider", "session source_provider")?,
            created_at,
            project_id: row.opt_trimmed("project_id"),
        })
    }

    pub(super) fn parse_hydrated_session(row: &Row) -> TalosResult<(SessionRecord, bool, String)> {
        let binding = Self::parse_session_record(row)?;
        let namespace = row.get_string("namespace").unwrap_or_default();
        let title = row
            .get_string("resolved_title")
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| DEFAULT_SESSION_TITLE.to_string());
        let pinned = row.get_i64("pinned").unwrap_or_default() != 0;
        let settings: Option<SessionSettings> = row
            .get_string("settings")
            .as_deref()
            .map(|raw| decode_json(raw, "Session settings"))
            .transpose()?;
        let mut conf = SessionConf::default();
        let mut environment = None;
        let mut current_directory = None;
        if let Some(saved) = settings {
            conf.model_selection = saved.model_selection;
            conf.user_permission_mode = saved.permission_mode;
            environment = saved.environment;
            current_directory = saved.current_directory.map(PathBuf::from);
        }
        let mut stats: SessionStatistics = row
            .get_string("initial_statistics")
            .as_deref()
            .map(|raw| decode_json(raw, "Session statistics"))
            .transpose()?
            .unwrap_or_default();
        let scope_activity_secs = row.get_i64("scope_last_activity").unwrap_or_default();
        let scope_activity_ms = (scope_activity_secs.max(0) as u64).saturating_mul(1000);
        stats.last_activity = stats.last_activity.max(scope_activity_ms);
        let has_history = row.get_i64("has_history").unwrap_or_default() != 0;
        if has_history {
            let mut live_tokens = TokenUsage::default();
            if let Some(raw_usage) = row.get_string("live_usage_json") {
                let usages: Vec<Option<TokenUsage>> =
                    decode_json(&raw_usage, "Session live usage")?;
                for item in usages.into_iter().flatten() {
                    live_tokens.accumulate(&item);
                }
            }
            let live_context: Option<ContextUsage> = row
                .get_string("live_context_json")
                .as_deref()
                .map(|raw| decode_json(raw, "Session live context"))
                .transpose()?;
            let live_messages = row.get_i64("live_message_count").unwrap_or_default().max(0) as u64;
            stats.tokens = Some(live_tokens);
            stats.context = live_context;
            stats.message_count = stats.message_count.saturating_add(live_messages);
        }
        let created_at = if stats.created_at != 0 {
            stats.created_at
        } else {
            binding.created_at
        };
        let last_activity = if stats.last_activity == 0 {
            created_at
        } else {
            stats.last_activity
        };
        let has_active_turn = row.get_i64("has_active_turn").unwrap_or_default() != 0;
        let record = SessionRecord {
            id: binding.id,
            session_kind: binding.session_kind,
            provider_kind: binding.provider_kind,
            bound_agent_id: binding.bound_agent_id,
            tree_root_session_id: binding.tree_root_session_id,
            workspace_id: binding.workspace_id,
            title,
            user_id: binding.user_id,
            source_type: binding.source_type,
            source_provider: binding.source_provider,
            environment,
            created_at,
            last_activity,
            message_count: stats.message_count,
            latest_turn_seq: stats.message_count / 2,
            usage: SessionUsage {
                tokens: stats.tokens.unwrap_or_default(),
                context: stats.context,
            },
            conf,
            project_id: binding.project_id,
            current_directory,
            pinned,
        };
        Ok((record, has_active_turn, namespace))
    }

    /// File binding only. A private root never becomes a public Session or
    /// gains the source's automation control. Admission rechecks under lock.
    pub async fn swarm_resource_source(&self, id: &str) -> TalosResult<Option<SessionBinding>> {
        let sql = format!(
            "SELECT {SESSION_COLUMNS} FROM sessions {SESSION_AGENT_JOIN}
             JOIN swarm_tasks t ON t.source_id=sessions.session_key AND t.source_generation=sessions.generation
             JOIN swarm_assignments a ON a.task_id=t.task_id
             JOIN swarm_private_roots r ON r.task_id=t.task_id AND r.assignment_id=a.assignment_id
             JOIN sessions m ON m.session_key=r.session_id AND m.session_key=a.session_id
             WHERE m.session_key=? AND m.generation=a.generation AND m.user_id=t.account_id
             AND m.workspace_id=sessions.workspace_id AND m.provider_kind=sessions.provider_kind
             AND m.read_only=0 AND m.retired=0 AND sessions.user_id=t.account_id
             AND COALESCE(sessions.workspace_user_id,sessions.user_id)=t.account_id
             AND sessions.settings IS NOT NULL AND sessions.tree_root_session_id IS NULL
             AND sessions.read_only=0 AND sessions.retired=0 AND agents.agent_id IS NULL
             AND t.status='active'
             AND a.revoked=0 AND a.state='pending' AND a.objective_revision=t.objective_revision
             AND a.plan_revision=t.plan_revision"
        );
        self.storage
            .query_opt(&sql, &[id])
            .await?
            .as_ref()
            .map(Self::parse_session_record)
            .transpose()
    }

    pub(super) async fn fetch_session_row(&self, session_key: &str) -> TalosResult<Option<Row>> {
        let sql = format!(
            "SELECT {SESSION_COLUMNS} FROM sessions {SESSION_AGENT_JOIN} WHERE sessions.session_key = ? AND sessions.settings IS NOT NULL
             AND NOT EXISTS (SELECT 1 FROM swarm_private_sessions WHERE session_id=sessions.session_key)"
        );
        self.storage.query_opt(&sql, &[session_key]).await
    }

    pub(super) async fn fetch_hydrated_session_row(
        &self,
        session_key: &str,
    ) -> TalosResult<Option<Row>> {
        let sql = format!(
            "SELECT {HYDRATED_SESSION_SELECT} FROM sessions {SESSION_AGENT_JOIN} WHERE sessions.session_key = ? AND sessions.settings IS NOT NULL
             AND NOT EXISTS (SELECT 1 FROM swarm_private_sessions WHERE session_id=sessions.session_key) AND sessions.retired = 0"
        );
        self.storage.query_opt(&sql, &[session_key]).await
    }
}
