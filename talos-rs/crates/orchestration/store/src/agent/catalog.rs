//! Authorized Agent catalog queries against unified `agents` + `sessions`.
use super::*;
use crate::sqlite_helpers::StorageRowExt;
use talos_types::LOCAL_COMPUTER_ID;

const ERR_CATALOG: &str = "Stored Agent binding is invalid.";

#[derive(Default)]
pub struct AgentCatalogParams {
    pub agent_id: Option<String>,
    pub team_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCatalogRecord {
    pub binding: agent_protocol::CatalogBinding,
    pub presentation: Option<agent_protocol::AgentPresentation>,
    pub activity: Option<u64>,
    pub team_id: Option<String>,
    pub role: Option<talos_types::AgentRole>,
}

impl SqliteAgentStore {
    pub(super) async fn query_catalog_rows(
        &self,
        params: AgentCatalogParams,
    ) -> TalosResult<Vec<(String, agent_protocol::CatalogBinding)>> {
        let agent = params.agent_id.as_deref().unwrap_or_default();
        let rows = self
            .storage
            .query(
                "SELECT agent_id, conversation_session_id, created_at*1000 AS created_ms
                 FROM agents
                 WHERE retired=0 AND system=0
                   AND (?='' OR agent_id=?)
                 ORDER BY agent_id",
                &[agent, agent],
            )
            .await?;
        rows.iter()
            .map(|row| {
                Ok((
                    LOCAL_COMPUTER_ID.to_owned(),
                    agent_protocol::CatalogBinding {
                        agent_id: row.req_str("agent_id", ERR_CATALOG)?,
                        conversation_session_id: row.opt_non_empty("conversation_session_id"),
                        created_at: row.req_u64("created_ms", ERR_CATALOG)?,
                    },
                ))
            })
            .collect()
    }

    /// Fetch authorized catalog bindings, user-scoped presentation, and session last activity in one SQL query.
    pub(super) async fn list_catalog_with_activity_rows(
        &self,
        params: AgentCatalogParams,
        user_id: &str,
    ) -> TalosResult<Vec<AgentCatalogRecord>> {
        let agent = params.agent_id.as_deref().unwrap_or_default();
        let team = params.team_id.as_deref().unwrap_or_default();
        let rows = self
            .storage
            .query(
                "SELECT *,
                    COALESCE(
                        NULLIF((last_activity_ms / 1000) * 1000, 0),
                        NULLIF(CASE WHEN revision > 0 THEN updated_at * 1000 ELSE 0 END, 0),
                        NULLIF(CASE WHEN revision > 0 THEN created_at * 1000 ELSE 0 END, 0),
                        0
                    ) AS sort_ms
                 FROM (
                     SELECT
                         a.agent_id,
                         a.conversation_session_id,
                         a.created_at * 1000 AS created_ms,
                         CASE WHEN a.user_id = ? THEN a.team_id ELSE NULL END AS team_id,
                         CASE WHEN a.user_id = ? THEN a.role ELSE NULL END AS role,
                         CASE WHEN a.revision > 0 AND a.user_id IN ('', ?) THEN a.shape ELSE NULL END AS shape,
                         CASE WHEN a.revision > 0 AND a.user_id IN ('', ?) THEN a.color ELSE NULL END AS color,
                         CASE WHEN a.revision > 0 AND a.user_id IN ('', ?) THEN a.material ELSE NULL END AS material,
                         CASE WHEN a.revision > 0 AND a.user_id IN ('', ?) THEN a.file_id ELSE NULL END AS file_id,
                         CASE WHEN a.revision > 0 AND a.user_id IN ('', ?) THEN a.model_selection ELSE NULL END AS model_selection,
                         CASE WHEN a.revision > 0 AND a.user_id IN ('', ?) THEN a.revision ELSE 0 END AS revision,
                         CASE WHEN a.revision > 0 AND a.user_id IN ('', ?) THEN a.created_at ELSE 0 END AS created_at,
                         CASE WHEN a.revision > 0 AND a.user_id IN ('', ?) THEN a.updated_at ELSE 0 END AS updated_at,
                         MAX(
                             CASE WHEN s.binding_json IS NOT NULL AND s.retired = 0
                                 AND json_extract(s.binding_json, '$.workspace.user_id') = ?
                                 AND json_extract(s.binding_json, '$.bound_agent_id') = a.agent_id
                             THEN MAX(COALESCE(CAST(json_extract(s.binding_json, '$._execution_scope.last_activity') AS INTEGER), 0), 0) * 1000
                             ELSE 0 END,
                             CASE WHEN (
                                 (s.binding_json IS NOT NULL AND s.retired = 0
                                     AND json_extract(s.binding_json, '$.workspace.user_id') = ?
                                     AND json_extract(s.binding_json, '$.bound_agent_id') = a.agent_id)
                                 OR
                                 (s.binding_json IS NULL AND s.retired = 0
                                     AND COALESCE(s.workspace_user_id, s.user_id) = ?
                                     AND s.session_key = a.conversation_session_id)
                             )
                             THEN MAX(COALESCE(CAST(json_extract(s.initial_statistics, '$.last_activity') AS INTEGER), 0), 0)
                             ELSE 0 END
                         ) AS last_activity_ms
                      FROM agents a
                      LEFT JOIN sessions s ON a.conversation_session_id IS NOT NULL
                          AND s.session_key = a.conversation_session_id
                      WHERE a.retired = 0 AND a.system = 0
                        AND (? = '' OR a.agent_id = ?)
                        AND (? = '' OR (a.user_id = ? AND a.team_id = ?))
                 )
                 ORDER BY CASE WHEN role = 'leader' THEN 0 ELSE 1 END ASC, sort_ms DESC, agent_id ASC",
                &[
                    user_id,
                    user_id,
                    user_id,
                    user_id,
                    user_id,
                    user_id,
                    user_id,
                    user_id,
                    user_id,
                    user_id,
                    user_id,
                    user_id,
                    user_id,
                    agent,
                    agent,
                    team,
                    user_id,
                    team,
                ],
            )
            .await?;
        rows.iter()
            .map(|row| {
                let presentation_revision = row.req_u64("revision", ERR_CATALOG)?;
                let presentation = if presentation_revision > 0 {
                    Some(decode_presentation_row(row)?)
                } else {
                    None
                };
                let last_activity_ms = row.req_u64("last_activity_ms", ERR_CATALOG)?;
                Ok(AgentCatalogRecord {
                    binding: agent_protocol::CatalogBinding {
                        agent_id: row.req_str("agent_id", ERR_CATALOG)?,
                        conversation_session_id: row.opt_non_empty("conversation_session_id"),
                        created_at: row.req_u64("created_ms", ERR_CATALOG)?,
                    },
                    presentation,
                    activity: (last_activity_ms > 0).then_some(last_activity_ms),
                    team_id: row.opt_non_empty("team_id"),
                    role: teams::decode_role(row.opt_non_empty("role"))?,
                })
            })
            .collect()
    }
}
