//! Resolve authorized bindings against the current Worker inventory.
use super::TalosService;
use crate::Actor;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::{node::NodeListScope, personal_agent::AgentCatalogParams};
use talos_types::*;

#[derive(serde::Serialize, serde::Deserialize)]
struct AgentCatalogCursor {
    last_activity: u64,
    node_id: String,
    agent_id: String,
}

impl TalosService {
    pub async fn list_agents(
        &self,
        actor: &Actor,
        request: AgentListRequest,
    ) -> TalosResult<AgentListResponse> {
        if let Some(agent_id) = &request.agent_id {
            talos_config::validate_agent_id(agent_id)?;
            if request.node_id.is_none() {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Exact Agent lookup requires a Computer identity.",
                ));
            }
        }
        let limit = request.limit.unwrap_or(50);
        if !(1..=100).contains(&limit) {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Agent list limit must be between 1 and 100.",
            ));
        }
        let node_id = match request.node_id {
            Some(node) => Some(self.read_computer_with_metadata_node(actor, &node).await?.0),
            None => None,
        };
        let after = request
            .cursor
            .map(|value| {
                URL_SAFE_NO_PAD
                    .decode(value)
                    .map_err(|_| invalid_cursor())
                    .and_then(|bytes| {
                        serde_json::from_slice::<AgentCatalogCursor>(&bytes)
                            .map_err(|_| invalid_cursor())
                    })
            })
            .transpose()?;
        let include_embedded = if self.node_type == NodeType::Personal {
            true
        } else {
            match self.access.ensure_product_config_access(actor).await {
                Ok(()) => true,
                Err(error)
                    if error.is_code(ErrorCode::PermissionDenied)
                        || error.is_code(ErrorCode::Unauthenticated) =>
                {
                    false
                }
                Err(error) => return Err(error),
            }
        };
        let scope = if actor.auth_disabled && include_embedded {
            NodeListScope::Embedded
        } else {
            NodeListScope::Owner {
                user_id: actor.user_id.clone(),
                include_embedded,
            }
        };
        let alias = self.local_computer(actor).await?.node_id;
        let store = self.agent_metadata_store()?;
        let params = AgentCatalogParams {
            agent_id: request.agent_id,
            scope,
            node_id,
            local_alias: alias.clone().filter(|id| id != "embedded"),
        };
        let mut nodes = std::collections::BTreeMap::new();
        for (id, binding) in store.query_catalog(params).await? {
            nodes
                .entry(id)
                .or_insert_with(std::collections::HashMap::new)
                .insert(binding.agent_id.clone(), binding);
        }
        let available = self.nodes.available_node_ids().await;
        if nodes
            .keys()
            .any(|id| id != "embedded" && !available.contains(id))
        {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "An Agent catalog Computer is offline.",
            ));
        }
        let query = request.query.unwrap_or_default().to_ascii_lowercase();
        let mut rows = Vec::new();
        for (id, mut bindings) in nodes {
            let environment = self
                .access
                .coordinator()
                .worker_environment(&id, &actor.user_id)
                .await?;
            // Routing uses the internal binding. The merge and its cursor use the
            // same Computer ID that clients receive in each Agent reference.
            let id = public_node_id(id, alias.as_deref());
            let page = environment
                .list_agent_catalog(
                    crate::access::worker_environment_context(actor),
                    agent_protocol::CatalogQuery {
                        bindings: bindings.values().cloned().collect(),
                        search: query.clone(),
                        limit: limit + 1,
                        after_activity: after.as_ref().map(|c| c.last_activity),
                        after_agent: after
                            .as_ref()
                            .map(|c| c.agent_id.clone())
                            .unwrap_or_default(),
                        node_order: after.as_ref().map_or(0, |c| id.cmp(&c.node_id) as i32),
                    },
                )
                .await?;
            for entry in page.entries {
                let definition =
                    agent_protocol::generated_pb_codecs::decode_agent_definition_observation(
                        entry
                            .definition
                            .ok_or_else(TalosError::authorization_denied)?,
                    )?;
                let binding = bindings
                    .remove(&definition.agent_id)
                    .filter(|b| {
                        !definition.system
                            && b.conversation_session_id == definition.conversation_session_id
                    })
                    .ok_or_else(TalosError::authorization_denied)?;
                let agent_ref = AgentRef {
                    node_id: id.clone(),
                    agent_id: definition.agent_id.clone(),
                };
                let sort = (
                    std::cmp::Reverse(entry.activity.unwrap_or(binding.created_at)),
                    id.clone(),
                    definition.agent_id.clone(),
                );
                let activity = entry.activity.map(|ms| AgentActivity {
                    last_activity_at: (ms / 1000) as i64,
                });
                let metadata = entry
                    .presentation
                    .map(|v| Self::decode_presentation(&agent_ref, v))
                    .transpose()?;
                rows.push((
                    sort,
                    AgentSummary {
                        activity,
                        conversation_session_id: binding.conversation_session_id,
                        agent_ref,
                        name: definition.name,
                        enabled: definition.enabled,
                        provider_kind: definition.provider_kind,
                        definition_revision: definition.definition_revision,
                        system: definition.system,
                        metadata,
                        available: definition.enabled && definition.provider_available,
                    },
                ));
            }
        }
        rows.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let more = rows.len() > limit as usize;
        rows.truncate(limit as usize);
        let next_cursor = rows
            .last()
            .filter(|_| more)
            .map(
                |((std::cmp::Reverse(last_activity), node_id, agent_id), _)| AgentCatalogCursor {
                    last_activity: *last_activity,
                    node_id: node_id.clone(),
                    agent_id: agent_id.clone(),
                },
            )
            .map(|cursor| {
                serde_json::to_vec(&cursor)
                    .map(|bytes| URL_SAFE_NO_PAD.encode(bytes))
                    .map_err(|error| {
                        TalosError::internal_with_source("Encode Agent catalog cursor.", error)
                    })
            })
            .transpose()?;
        let data = rows.into_iter().map(|(_, row)| row).collect();
        Ok(AgentListResponse { data, next_cursor })
    }
}
fn public_node_id(id: String, alias: Option<&str>) -> String {
    match (id.as_str(), alias) {
        ("embedded", Some(alias)) => alias.to_owned(),
        _ => id,
    }
}

#[test]
fn cursor_compares_the_local_alias_with_remote_computers() {
    let local = public_node_id("embedded".into(), Some("z-local"));
    let remote = public_node_id("remote".into(), Some("z-local"));
    assert!(local > remote);
    assert_eq!(public_node_id("embedded".into(), None), "embedded");
}

fn invalid_cursor() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Agent catalog cursor is invalid.",
    )
}
