//! Authorized Agent references only. Activity, search and pagination belong to Worker.
use super::*;
use crate::node::NodeListScope;
use crate::sqlite_helpers::StorageRowExt;

const ERR_METADATA: &str = "Stored Agent binding is invalid.";

pub struct AgentCatalogParams {
    pub agent_id: Option<String>,
    pub user_id: String,
    pub scope: NodeListScope,
    pub node_id: Option<String>,
    pub local_alias: Option<String>,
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

impl StorageAgentMetadataStore {
    pub async fn query_catalog(
        &self,
        params: AgentCatalogParams,
    ) -> TalosResult<Vec<(String, agent_protocol::CatalogBinding)>> {
        let (all, owner, embedded) = params.visibility();
        let agent = params.agent_id.as_deref().unwrap_or_default();
        let node = params.node_id.as_deref().unwrap_or_default();
        let local_alias = params.local_alias.as_deref().unwrap_or_default();
        let rows=self.storage.query(
            "SELECT a.node_id,a.agent_id,a.conversation_session_id,a.created_at*1000 AS created_ms,s.history_generation
             FROM agent_bindings a JOIN agent_nodes n ON n.node_id=a.node_id
             LEFT JOIN sessions s ON s.session_key=a.conversation_session_id AND s.user_id=?
               AND s.agent_id=a.agent_id AND s.execution_node_id=a.node_id AND s.tree_root_session_id IS NULL
             WHERE a.retired=0 AND a.system=0
               AND (?='' OR a.agent_id=?)
               AND (? OR n.owner_user_id=? OR (? AND n.mode='embedded'))
               AND (?='' OR a.node_id=?)
               AND (?='' OR a.node_id<>?)
               AND NOT EXISTS (SELECT 1 FROM managed_workers w WHERE w.node_id=a.node_id)
             ORDER BY a.node_id,a.agent_id",
            &[&params.user_id,agent,agent,all,owner,embedded,node,node,local_alias,local_alias],
        ).await?;
        rows.iter()
            .map(|row| {
                Ok((
                    row.req_str("node_id", ERR_METADATA)?,
                    agent_protocol::CatalogBinding {
                        agent_id: row.req_str("agent_id", ERR_METADATA)?,
                        conversation_session_id: row.opt_non_empty("conversation_session_id"),
                        generation: row.get_i64("history_generation").map(|v| v as u64),
                        created_at: row.req_u64("created_ms", ERR_METADATA)?,
                    },
                ))
            })
            .collect()
    }
}
