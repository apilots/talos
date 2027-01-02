//! Resolve authorized bindings, metadata, and activity against the current agent definitions.
use crate::{Actor, TalosService};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::agent::AgentCatalogParams;
use talos_types::*;

pub(crate) fn provider_availability(
    definitions: Option<&super::AgentDefinitions>,
) -> AgentProviderListResponse {
    AgentProviderListResponse {
        data: AgentProviderKind::ALL
            .into_iter()
            .map(|provider_kind| {
                // Server-only environments expose the kernel catalog without Agent management.
                let unavailable_reason = match definitions {
                    Some(agents) => agents.unavailable_reason(provider_kind),
                    None if provider_kind == AgentProviderKind::Kernel => None,
                    None => Some(AgentProviderUnavailableReason::NotBundled),
                };
                AgentProviderAvailability {
                    provider_kind,
                    available: unavailable_reason.is_none(),
                    unavailable_reason,
                }
            })
            .collect(),
    }
}

impl super::AgentDefinitions {
    pub(crate) async fn provider_accounts(
        &self,
        context: &agent_protocol::EnvironmentContext,
        params: agent_protocol::ModelListParams,
    ) -> TalosResult<AgentProviderAccountStatusResponse> {
        let key =
            match params.agent_id {
                Some(id) => talos_agent::ProviderInstanceKey::Agent(id),
                None => talos_agent::ProviderInstanceKey::Shared(params.provider_kind.ok_or_else(
                    || TalosError::new(ErrorCode::InvalidRequest, "Missing Agent Provider"),
                )?),
            };
        self.catalog_harness(&key)?
            .provider_accounts(self.workspace(context, &key)?, params.refresh)
            .await
    }

    pub(crate) async fn model_catalog(
        &self,
        context: &agent_protocol::EnvironmentContext,
        params: agent_protocol::ModelListParams,
    ) -> TalosResult<Option<ModelListResponse>> {
        if let Some(agent_id) = params.agent_id {
            let key = talos_agent::ProviderInstanceKey::Agent(agent_id);
            return self
                .catalog_harness(&key)?
                .model_catalog(self.workspace(context, &key)?, params.refresh)
                .await;
        }
        self.provider_models(
            context,
            params.provider_kind.unwrap_or(AgentProviderKind::Kernel),
            params.refresh,
            params.prewarm,
        )
        .await
        .map(Some)
    }

    pub(crate) async fn session_activity(
        &self,
        context: &agent_protocol::EnvironmentContext,
        params: SessionActivityRequest,
        session_owner: Option<&talos_run_control::SessionOwner>,
    ) -> TalosResult<SessionActivityResponse> {
        let key = talos_agent::ProviderInstanceKey::for_session(
            params.provider_kind,
            params.bound_agent_id.as_deref(),
        );
        let harness = self.target_harnesses().harness(&key)?;
        let workspace = self.workspace(context, &key)?;
        let _source = if params.action == SessionActivityAction::NativeHistory {
            let owner = session_owner.ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Execution runtime is unavailable.",
                )
            })?;
            Some(owner.pin(&params.session_id)?)
        } else {
            None
        };
        harness
            .session_activity(
                agent_protocol::AgentSessionContext {
                    session_kind: params.session_kind,
                    provider_kind: params.provider_kind,
                    bound_agent_id: params.bound_agent_id,
                    session_id: params.session_id,
                    workspace,
                    definition: None,
                },
                params.action,
            )
            .await
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct AgentCatalogCursor {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    is_leader: bool,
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
        let selected_node = self.selected_metadata_node(actor).await?;
        let target_node = match request.node_id {
            Some(node) => {
                let resolved = self.resolve_computer_metadata_node(actor, &node).await?;
                if selected_node
                    .as_deref()
                    .is_some_and(|selected| selected != resolved)
                {
                    return Ok(AgentListResponse {
                        data: Vec::new(),
                        next_cursor: None,
                    });
                }
                Some(self.read_computer_with_metadata_node(actor, &node).await?.0)
            }
            None => selected_node,
        };
        if let Some(node) = &target_node {
            if node != LOCAL_COMPUTER_ID {
                return Err(TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "An Agent catalog Computer is offline.",
                ));
            }
        }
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
        let alias = self.local_computer(actor).await?.node_id;
        let store = self.agent_metadata_store()?;
        let params = AgentCatalogParams {
            agent_id: request.agent_id,
            team_id: request.team_id,
        };
        // Read metadata and its in-memory definition from the same publication.
        let _inventory = self
            .execution_gate
            .for_key(LOCAL_COMPUTER_ID)
            .read_owned()
            .await;
        let mut records = std::collections::HashMap::new();
        for record in store
            .list_agent_catalog_with_activity(params, &actor.user_id)
            .await?
        {
            records.insert(record.binding.agent_id.clone(), record);
        }
        let available = self.nodes.available_node_ids().await;
        if !available.contains(LOCAL_COMPUTER_ID) {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "An Agent catalog Computer is offline.",
            ));
        }
        self.access
            .local_environment(actor, LOCAL_COMPUTER_ID)
            .await?;
        // Routing uses the internal binding. The merge and its cursor use the
        // same Computer ID that clients receive in each Agent reference.
        let public_id = public_node_id(LOCAL_COMPUTER_ID, alias.as_deref());
        let definitions = self.definitions()?.list().await;
        let query = request.query.unwrap_or_default().to_ascii_lowercase();
        let mut rows = Vec::new();
        for definition in definitions {
            if definition.system || !definition.name.to_ascii_lowercase().contains(&query) {
                continue;
            }
            let Some(record) = records.remove(&definition.agent_id) else {
                continue;
            };
            if definition.conversation_session_id != record.binding.conversation_session_id {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Agent binding changed during catalog read.",
                ));
            }
            let agent_ref = AgentRef {
                node_id: public_id.to_owned(),
                agent_id: definition.agent_id,
            };
            let activity = record.activity.map(|ms| AgentActivity {
                last_activity_at: (ms / 1000) as i64,
            });
            let metadata = record
                .presentation
                .map(|value| Self::decode_presentation(&agent_ref, value))
                .transpose()?;
            let order = agent_sort_timestamp_ms(activity.as_ref(), metadata.as_ref());
            let is_leader = record.role == Some(AgentRole::Leader);
            if let Some(cursor) = &after {
                let cmp = cursor
                    .is_leader
                    .cmp(&is_leader)
                    .then_with(|| cursor.last_activity.cmp(&order))
                    .then_with(|| public_id.cmp(&cursor.node_id))
                    .then_with(|| agent_ref.agent_id.cmp(&cursor.agent_id));
                if cmp.is_le() {
                    continue;
                }
            }
            rows.push((
                order,
                AgentSummary {
                    activity,
                    conversation_session_id: record.binding.conversation_session_id,
                    agent_ref,
                    name: definition.name,
                    enabled: definition.enabled,
                    provider_kind: definition.provider_kind,
                    definition_revision: definition.definition_revision,
                    system: definition.system,
                    metadata,
                    available: definition.enabled && definition.provider_available,
                    team_id: record.team_id,
                    role: record.role,
                },
            ));
        }
        catalog_page(rows, limit)
    }
}

pub(super) fn to_epoch_ms(value: i64) -> u64 {
    if value <= 0 {
        0
    } else if value < 1_000_000_000_000 {
        (value as u64).saturating_mul(1000)
    } else {
        value as u64
    }
}

pub(super) fn agent_sort_timestamp_ms(
    activity: Option<&AgentActivity>,
    metadata: Option<&AgentMetadata>,
) -> u64 {
    if let Some(activity) = activity {
        return to_epoch_ms(activity.last_activity_at);
    }
    if let Some(metadata) = metadata {
        let ts = if metadata.updated_at > 0 {
            metadata.updated_at
        } else {
            metadata.created_at
        };
        return to_epoch_ms(ts);
    }
    0
}

pub(super) fn catalog_page(
    mut rows: Vec<(u64, AgentSummary)>,
    limit: u32,
) -> TalosResult<AgentListResponse> {
    rows.sort_unstable_by(|(at, a), (bt, b)| {
        let a_leader = a.role == Some(AgentRole::Leader);
        let b_leader = b.role == Some(AgentRole::Leader);
        b_leader
            .cmp(&a_leader)
            .then_with(|| bt.cmp(at))
            .then_with(|| a.agent_ref.node_id.cmp(&b.agent_ref.node_id))
            .then_with(|| a.agent_ref.agent_id.cmp(&b.agent_ref.agent_id))
    });
    let more = rows.len() > limit as usize;
    rows.truncate(limit as usize);
    let next_cursor = rows
        .last()
        .filter(|_| more)
        .map(|(activity, summary)| AgentCatalogCursor {
            is_leader: summary.role == Some(AgentRole::Leader),
            last_activity: *activity,
            node_id: summary.agent_ref.node_id.clone(),
            agent_id: summary.agent_ref.agent_id.clone(),
        })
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

pub(super) fn public_node_id<'a>(id: &'a str, alias: Option<&'a str>) -> &'a str {
    if id == LOCAL_COMPUTER_ID {
        alias.unwrap_or(id)
    } else {
        id
    }
}

fn invalid_cursor() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Agent catalog cursor is invalid.",
    )
}
