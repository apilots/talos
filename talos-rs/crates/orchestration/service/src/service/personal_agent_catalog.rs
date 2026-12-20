//! Resolve authorized bindings against the current Worker inventory.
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
        let mut params = AgentCatalogParams {
            agent_id: request.agent_id,
            user_id: actor.user_id.clone(),
            scope,
            node_id,
            local_alias: alias.clone().filter(|id| id != "embedded"),
            matches: None,
            after,
            limit,
        };
        let nodes = store.catalog_nodes(&params).await?;
        let available = self.nodes.available_node_ids().await;
        if nodes
            .iter()
            .any(|id| id != "embedded" && !available.contains(id))
        {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "An Agent catalog Computer is offline.",
            ));
        }
        let query = request.query.unwrap_or_default().to_ascii_lowercase();
        let mut definitions = std::collections::HashMap::new();
        for id in nodes {
            let environment = self
                .access
                .coordinator()
                .worker_environment(&id, &actor.user_id)
                .await?;
            let inventory = environment
                .list_agent_definitions(crate::access::worker_environment_context(actor))
                .await?;
            for definition in inventory.data {
                if !definition.system && definition.name.to_ascii_lowercase().contains(&query) {
                    definitions.insert(
                        (id.clone(), definition.agent_id.clone()),
                        (definition, environment.clone()),
                    );
                }
            }
        }
        params.matches = Some(definitions.keys().cloned().collect());
        let page = store.query_catalog(params).await?;
        let mut data = Vec::with_capacity(page.data.len());
        for binding in page.data {
            let mut agent_ref = binding.agent_ref;
            let (definition, environment) = definitions
                .remove(&(agent_ref.node_id.clone(), agent_ref.agent_id.clone()))
                .filter(|(d, _)| d.conversation_session_id == binding.conversation_session_id)
                .ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::Conflict,
                        "Agent binding changed during catalog read.",
                    )
                })?;
            let mut metadata = self
                .agent_presentation(actor, environment.as_ref(), &agent_ref, None)
                .await?;
            if agent_ref.node_id == "embedded" {
                if let Some(alias) = &alias {
                    agent_ref.node_id = alias.clone();
                }
            }
            if let Some(value) = &mut metadata {
                value.agent_ref = agent_ref.clone();
            }
            data.push(AgentSummary {
                activity: binding.activity,
                conversation_session_id: binding.conversation_session_id,
                agent_ref,
                name: definition.name,
                enabled: definition.enabled,
                provider_kind: definition.provider_kind,
                definition_revision: definition.definition_revision,
                system: definition.system,
                metadata,
                available: definition.enabled && definition.provider_available,
            });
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
