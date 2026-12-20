//! Joined, read-only catalog projection. Permission scope is supplied by the directory owner.
use super::*;
use crate::node::NodeListScope;
use crate::sqlite_helpers::{encode_json, StorageRowExt};
use talos_types::AgentActivity;

const ERR_METADATA: &str = "Stored Agent binding is invalid.";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AgentCatalogCursor {
    pub last_activity: i64,
    pub node_id: String,
    pub agent_id: String,
}

pub struct AgentCatalogParams {
    pub agent_id: Option<String>,
    pub user_id: String,
    pub scope: NodeListScope,
    pub node_id: Option<String>,
    pub local_alias: Option<String>,
    pub matches: Option<Vec<(String, String)>>,
    pub after: Option<AgentCatalogCursor>,
    pub limit: u32,
}

pub struct AgentCatalogPage {
    pub data: Vec<AgentCatalogBinding>,
    pub next_cursor: Option<AgentCatalogCursor>,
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
    /// Resolve every required source before paging, including offline Computers.
    pub async fn catalog_nodes(&self, params: &AgentCatalogParams) -> TalosResult<Vec<String>> {
        let (all, owner, embedded) = params.visibility();
        let node = params.node_id.as_deref().unwrap_or("");
        let alias = params.local_alias.as_deref().unwrap_or("");
        let agent = params.agent_id.as_deref().unwrap_or("");
        self.storage
            .query(
                "SELECT DISTINCT a.node_id FROM agent_bindings a JOIN agent_nodes n USING(node_id)
             WHERE a.retired=0 AND a.system=0 AND (?='' OR a.agent_id=?)
               AND (? OR n.owner_user_id=? OR (? AND n.mode='embedded'))
               AND (?='' OR a.node_id=?) AND (?='' OR a.node_id<>?)
               AND NOT EXISTS (SELECT 1 FROM managed_workers w WHERE w.node_id=a.node_id)",
                &[agent, agent, all, owner, embedded, node, node, alias, alias],
            )
            .await?
            .iter()
            .map(|row| row.req_str("node_id", ERR_METADATA))
            .collect()
    }

    pub async fn query_catalog(&self, params: AgentCatalogParams) -> TalosResult<AgentCatalogPage> {
        let (all, owner, embedded) = params.visibility();
        let agent = params.agent_id.as_deref().unwrap_or_default();
        let node = params.node_id.as_deref().unwrap_or_default();
        let local_alias = params.local_alias.as_deref().unwrap_or_default();
        let matches = encode_json(&params.matches, "Agent matches")?;
        let after = &params.after;
        let after_time = after
            .as_ref()
            .map(|value| value.last_activity)
            .unwrap_or(i64::MAX)
            .to_string();
        let after_node = after
            .as_ref()
            .map(|value| value.node_id.as_str())
            .unwrap_or("");
        let after_agent = after
            .as_ref()
            .map(|value| value.agent_id.as_str())
            .unwrap_or("");
        let limit = params.limit.clamp(1, 100) as usize;
        let query_limit = (limit + 1).to_string();
        let rows = self.storage.query(
            "SELECT a.node_id,a.agent_id,a.conversation_session_id,
                s.last_activity AS conversation_activity,
                COALESCE(s.last_activity,a.created_at*1000) AS activity_order
             FROM agent_bindings a JOIN agent_nodes n ON n.node_id=a.node_id
             LEFT JOIN sessions s ON s.session_key=a.conversation_session_id AND s.user_id=?
               AND s.agent_id=a.agent_id AND s.execution_node_id=a.node_id
             WHERE a.retired=0 AND a.system=0
               AND (?='' OR a.agent_id=?)
               AND (? OR n.owner_user_id=? OR (? AND n.mode='embedded'))
               AND (?='' OR a.node_id=?)
               AND (?='' OR a.node_id<>?)
               AND NOT EXISTS (SELECT 1 FROM managed_workers w WHERE w.node_id=a.node_id)
               AND (?='null' OR (a.node_id,a.agent_id) IN (SELECT json_extract(value,'$[0]'),json_extract(value,'$[1]') FROM json_each(?)))
               AND (COALESCE(s.last_activity,a.created_at*1000)<CAST(? AS INTEGER) OR (COALESCE(s.last_activity,a.created_at*1000)=CAST(? AS INTEGER) AND (a.node_id>? OR (a.node_id=? AND a.agent_id>?))))
             ORDER BY activity_order DESC,a.node_id,a.agent_id LIMIT ?",
            &[&params.user_id,agent,agent,all,owner,embedded,node,node,local_alias,local_alias,&matches,&matches,&after_time,&after_time,after_node,after_node,after_agent,&query_limit],
        ).await?;
        let (visible, next_cursor) =
            crate::sqlite_helpers::finalize_keyset_page(rows, limit, |row| {
                Ok::<_, TalosError>(AgentCatalogCursor {
                    last_activity: row.req_i64("activity_order", ERR_METADATA)?,
                    node_id: row.req_str("node_id", ERR_METADATA)?,
                    agent_id: row.req_str("agent_id", ERR_METADATA)?,
                })
            });
        let data = visible
            .iter()
            .map(|row| {
                let agent_ref = AgentRef {
                    node_id: row.req_str("node_id", ERR_METADATA)?,
                    agent_id: row.req_str("agent_id", ERR_METADATA)?,
                };
                Ok(AgentCatalogBinding {
                    activity: row.get_i64("conversation_activity").map(|last_activity| {
                        AgentActivity {
                            last_activity_at: last_activity / 1000,
                        }
                    }),
                    conversation_session_id: row.opt_non_empty("conversation_session_id"),
                    agent_ref,
                })
            })
            .collect::<TalosResult<Vec<_>>>()?;
        Ok(AgentCatalogPage {
            data,
            next_cursor: next_cursor.transpose()?,
        })
    }
}
