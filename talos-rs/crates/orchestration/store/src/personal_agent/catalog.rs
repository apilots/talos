//! Joined, read-only catalog projection. Permission scope is supplied by the directory owner.
use super::*;
use crate::node::NodeListScope;
use talos_types::AgentSummary;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AgentCatalogCursor {
    pub created_at: i64,
    pub node_id: String,
    pub agent_id: String,
}

pub struct AgentCatalogParams {
    pub agent_id: Option<String>,
    pub user_id: String,
    pub scope: NodeListScope,
    pub excluded_node: Option<String>,
    pub node_id: Option<String>,
    pub query: Option<String>,
    pub after: Option<AgentCatalogCursor>,
    pub limit: u32,
}

pub struct AgentCatalogPage {
    pub data: Vec<AgentSummary>,
    pub next_cursor: Option<AgentCatalogCursor>,
}

impl StorageAgentMetadataStore {
    /// Query definition observations and presentation metadata in one bounded read.
    /// Availability is a directory observation overlaid by the application service.
    pub async fn query_catalog(&self, params: AgentCatalogParams) -> TalosResult<AgentCatalogPage> {
        let (all, owner, embedded) = match params.scope {
            NodeListScope::All => ("1", String::new(), "1"),
            NodeListScope::Owner {
                user_id,
                include_embedded,
            } => ("0", user_id, if include_embedded { "1" } else { "0" }),
            NodeListScope::Embedded => ("0", String::new(), "1"),
        };
        let agent = params.agent_id.unwrap_or_default();
        let node = params.node_id.unwrap_or_default();
        let excluded = params.excluded_node.unwrap_or_default();
        let query = params.query.unwrap_or_default();
        let after = params.after;
        let after_time = after
            .as_ref()
            .map(|value| value.created_at)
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
            "SELECT a.*, n.mode, n.status, m.avatar_type, m.avatar_shape, m.avatar_color, m.avatar_file_id, m.model_selection_json,
                m.revision AS metadata_revision, m.created_at AS metadata_created_at, m.updated_at AS metadata_updated_at
             FROM agent_definition_observations a JOIN agent_nodes n ON n.node_id=a.node_id
             LEFT JOIN agent_metadata m ON m.user_id=? AND m.node_id=a.node_id AND m.agent_id=a.agent_id
             WHERE a.retired=0 AND a.system=0
               AND (?='' OR a.agent_id=?)
               AND (? OR n.owner_user_id=? OR (? AND n.mode='embedded'))
               AND (?='' OR a.node_id<>?) AND (?='' OR a.node_id=?)
               AND NOT EXISTS (SELECT 1 FROM managed_workers w WHERE w.node_id=a.node_id)
               AND instr(lower(a.name),lower(?))>0
               AND (a.created_at<? OR (a.created_at=? AND (a.node_id>? OR (a.node_id=? AND a.agent_id>?))))
             ORDER BY a.created_at DESC,a.node_id,a.agent_id LIMIT ?",
            &[&params.user_id,&agent,&agent,all,&owner,embedded,&excluded,&excluded,&node,&node,&query,&after_time,&after_time,after_node,after_node,after_agent,&query_limit],
        ).await?;
        let has_more = rows.len() > limit;
        let visible = &rows[..rows.len().min(limit)];
        let data = visible
            .iter()
            .map(|row| {
                let observation = parse_observation(row)?;
                let metadata = row
                    .get_string("avatar_type")
                    .map(|kind| {
                        let avatar = match kind.as_str() {
                            "preset" => AgentAvatar::Preset {
                                shape: enum_value(text(row, "avatar_shape")?)?,
                                color: enum_value(text(row, "avatar_color")?)?,
                            },
                            "image" => AgentAvatar::Image {
                                file_id: text(row, "avatar_file_id")?,
                            },
                            _ => {
                                return Err(TalosError::internal("Stored Agent avatar is invalid."))
                            }
                        };
                        Ok(AgentMetadata {
                            agent_ref: observation.agent_ref.clone(),
                            avatar,
                            model_selection: super::model_preference(row)?,
                            metadata_revision: revision(row, "metadata_revision")?,
                            created_at: number(row, "metadata_created_at")?,
                            updated_at: number(row, "metadata_updated_at")?,
                        })
                    })
                    .transpose()?;
                Ok(AgentSummary {
                    conversation_session_id: observation.conversation_session_id,
                    agent_ref: observation.agent_ref,
                    name: observation.name,
                    enabled: observation.enabled,
                    provider_kind: observation.provider_kind,
                    definition_revision: observation.definition_revision,
                    system: observation.system,
                    metadata,
                    available: text(row, "status")? == "enabled",
                })
            })
            .collect::<TalosResult<Vec<_>>>()?;
        let next_cursor = if has_more {
            visible
                .last()
                .map(|row| {
                    Ok::<_, TalosError>(AgentCatalogCursor {
                        created_at: number(row, "created_at")?,
                        node_id: text(row, "node_id")?,
                        agent_id: text(row, "agent_id")?,
                    })
                })
                .transpose()?
        } else {
            None
        };
        Ok(AgentCatalogPage { data, next_cursor })
    }
}
