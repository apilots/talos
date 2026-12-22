//! Authorized Agent catalog queries against unified `agents` + `sessions`.
use super::*;
use crate::node::NodeListScope;
use crate::sqlite_helpers::StorageRowExt;

const ERR_CATALOG: &str = "Stored Agent binding is invalid.";

pub struct AgentCatalogParams {
    pub agent_id: Option<String>,
    pub scope: NodeListScope,
    pub node_id: Option<String>,
    pub local_alias: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCatalogRecord {
    pub node_id: String,
    pub binding: agent_protocol::CatalogBinding,
    pub presentation: Option<agent_protocol::AgentPresentation>,
    pub activity: Option<u64>,
}

impl AgentCatalogParams {
    fn visibility(&self) -> (&str, &str, &str) {
        match &self.scope {
            NodeListScope::All => ("1", "", "1"),
            NodeListScope::Owner {
                user_id,
                include_embedded,
            } => ("0", user_id, if *include_embedded { "1" } else { "0" }),
            NodeListScope::Embedded => ("0", "", "1"),
        }
    }
}

impl SqliteAgentStore {
    pub(super) async fn query_catalog_rows(
        &self,
        params: AgentCatalogParams,
    ) -> TalosResult<Vec<(String, agent_protocol::CatalogBinding)>> {
        let (all, owner, embedded) = params.visibility();
        let agent = params.agent_id.as_deref().unwrap_or_default();
        let node = params.node_id.as_deref().unwrap_or_default();
        let local_alias = params.local_alias.as_deref().unwrap_or_default();
        let rows = self
            .storage
            .query(
                "SELECT a.node_id,a.agent_id,a.conversation_session_id,a.created_at*1000 AS created_ms
                 FROM agents a JOIN agent_nodes n ON n.node_id=a.node_id
                 WHERE a.pending=0 AND a.retired=0 AND a.system=0 AND n.revoked=0
                   AND (?='' OR a.agent_id=?)
                   AND (? OR n.owner_user_id=? OR (? AND n.mode='embedded'))
                   AND (?='' OR a.node_id=?)
                   AND (?='' OR a.node_id<>?)
                 ORDER BY a.node_id,a.agent_id",
                &[agent, agent, all, owner, embedded, node, node, local_alias, local_alias],
            )
            .await?;
        rows.iter()
            .map(|row| {
                Ok((
                    row.req_str("node_id", ERR_CATALOG)?,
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
        let (all, owner, embedded) = params.visibility();
        let agent = params.agent_id.as_deref().unwrap_or_default();
        let node = params.node_id.as_deref().unwrap_or_default();
        let local_alias = params.local_alias.as_deref().unwrap_or_default();
        let rows = self
            .storage
            .query(
                "SELECT
                    a.node_id,
                    a.agent_id,
                    a.conversation_session_id,
                    a.created_at * 1000 AS created_ms,
                    CASE WHEN a.revision > 0 AND a.user_id IN ('', ?) THEN a.shape ELSE NULL END AS shape,
                    CASE WHEN a.revision > 0 AND a.user_id IN ('', ?) THEN a.color ELSE NULL END AS color,
                    CASE WHEN a.revision > 0 AND a.user_id IN ('', ?) THEN a.file_id ELSE NULL END AS file_id,
                    CASE WHEN a.revision > 0 AND a.user_id IN ('', ?) THEN a.model_selection ELSE NULL END AS model_selection,
                    CASE WHEN a.revision > 0 AND a.user_id IN ('', ?) THEN a.revision ELSE 0 END AS revision,
                    CASE WHEN a.revision > 0 AND a.user_id IN ('', ?) THEN a.created_at ELSE 0 END AS created_at,
                    CASE WHEN a.revision > 0 AND a.user_id IN ('', ?) THEN a.updated_at ELSE 0 END AS updated_at,
                    MAX(
                        CASE WHEN s.binding_json IS NOT NULL AND s.retired = 0
                            AND json_extract(s.binding_json, '$.workspace.user_id') = ?
                            AND json_extract(s.binding_json, '$.agent_id') = a.agent_id
                        THEN MAX(COALESCE(CAST(json_extract(s.binding_json, '$._execution_scope.last_activity') AS INTEGER), 0), 0) * 1000
                        ELSE 0 END,
                        CASE WHEN (
                            (s.binding_json IS NOT NULL AND s.retired = 0
                                AND json_extract(s.binding_json, '$.workspace.user_id') = ?
                                AND json_extract(s.binding_json, '$.agent_id') = a.agent_id)
                            OR
                            (s.binding_json IS NULL AND s.retired = 0
                                AND COALESCE(s.workspace_user_id, s.user_id) = ?
                                AND s.agent_id = a.agent_id)
                        )
                        THEN MAX(COALESCE(CAST(json_extract(s.initial_statistics, '$.last_activity') AS INTEGER), 0), 0)
                        ELSE 0 END
                    ) AS last_activity_ms
                 FROM agents a
                 JOIN agent_nodes n ON n.node_id = a.node_id
                 LEFT JOIN sessions s ON a.conversation_session_id IS NOT NULL
                     AND s.session_key = a.conversation_session_id
                 WHERE a.pending = 0 AND a.retired = 0 AND a.system = 0 AND n.revoked = 0
                   AND (? = '' OR a.agent_id = ?)
                   AND (? OR n.owner_user_id = ? OR (? AND n.mode = 'embedded'))
                   AND (? = '' OR a.node_id = ?)
                   AND (? = '' OR a.node_id <> ?)
                 ORDER BY a.node_id, a.agent_id",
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
                    agent,
                    agent,
                    all,
                    owner,
                    embedded,
                    node,
                    node,
                    local_alias,
                    local_alias,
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
                    node_id: row.req_str("node_id", ERR_CATALOG)?,
                    binding: agent_protocol::CatalogBinding {
                        agent_id: row.req_str("agent_id", ERR_CATALOG)?,
                        conversation_session_id: row.opt_non_empty("conversation_session_id"),
                        created_at: row.req_u64("created_ms", ERR_CATALOG)?,
                    },
                    presentation,
                    activity: (last_activity_ms > 0).then_some(last_activity_ms),
                })
            })
            .collect()
    }
}
