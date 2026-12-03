//! Authorized read-only catalog queries over the management projection.
use super::TalosService;
use crate::Actor;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::{
    node::NodeListScope,
    personal_agent::{AgentCatalogCursor, AgentCatalogParams},
};
use talos_types::*;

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
            Some(node) => {
                self.read_computer(
                    actor,
                    GetNodeRequest {
                        node_id: node.clone(),
                    },
                )
                .await?;
                Some(self.resolve_computer_metadata_node(actor, &node).await?)
            }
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
        let page = self
            .agent_metadata_store()?
            .query_catalog(AgentCatalogParams {
                agent_id: request.agent_id,
                user_id: actor.user_id.clone(),
                scope,
                excluded_node: None,
                node_id,
                query: request.query,
                after,
                limit,
            })
            .await?;
        let available = self.nodes.available_node_ids().await;
        let alias = if page
            .data
            .iter()
            .any(|agent| agent.agent_ref.node_id == "embedded")
        {
            self.local_computer(actor).await?.node_id
        } else {
            None
        };
        let mut data = page.data;
        for agent in &mut data {
            agent.available &= agent.enabled
                && (agent.agent_ref.node_id == "embedded"
                    || available.contains(&agent.agent_ref.node_id));
            if agent.agent_ref.node_id == "embedded" {
                if let Some(alias) = &alias {
                    agent.agent_ref.node_id = alias.clone();
                }
            }
            if let Some(metadata) = &mut agent.metadata {
                metadata.agent_ref = agent.agent_ref.clone();
            }
        }
        let next_cursor = page
            .next_cursor
            .map(|cursor| {
                serde_json::to_vec(&cursor)
                    .map(|bytes| URL_SAFE_NO_PAD.encode(bytes))
                    .map_err(|error| {
                        TalosError::internal_with_source("Encode Agent catalog cursor.", error)
                    })
            })
            .transpose()?;
        Ok(AgentListResponse { data, next_cursor })
    }
}
fn invalid_cursor() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Agent catalog cursor is invalid.",
    )
}
