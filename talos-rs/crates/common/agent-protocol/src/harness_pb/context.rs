use crate::generated_pb_codecs::{
    decode_agent_config_value as decode_config_value,
    decode_session_environment as decode_environment,
    encode_agent_config_value_infallible as encode_config_value,
    encode_model_input_kind as encode_input_kind, encode_permission_mode as encode_permission,
    encode_reasoning_effort as encode_reasoning, encode_session_environment as encode_environment,
};
pub use crate::generated_pb_codecs::{
    encode_run_metrics_infallible as encode_metrics, encode_turn_ref_infallible as encode_turn_ref,
};

use std::path::PathBuf;

use agent_pb as pb;
use talos_agent_api::AgentRunMetrics;
use talos_config::{Config, ProviderModelConfig};
use talos_error::TalosResult;
use talos_types::{
    AgentTurnRef, ModelInfo, ModelInputKind, ModelRef, ModelSelection, ReasoningEffort,
    UserPermissionMode,
};

use super::invalid;
use crate::{AgentContext, AgentSessionContext};

pub(crate) fn validate_turn_ref(value: &AgentTurnRef) -> TalosResult<()> {
    if value.session_id.is_empty() || value.turn_id.is_empty() {
        return Err(invalid());
    }
    Ok(())
}

pub fn decode_turn_ref(value: Option<pb::TurnRef>) -> TalosResult<AgentTurnRef> {
    crate::generated_pb_codecs::decode_turn_ref(value.ok_or_else(invalid)?)
}

pub fn encode_session_context(value: AgentSessionContext) -> pb::SessionContext {
    pb::SessionContext {
        agent_id: value.agent_id,
        session_id: value.session_id,
        user_id: value.workspace.user_id,
        workspace_id: value.workspace.workspace_id,
        definition: value
            .definition
            .map(crate::generated_pb_codecs::encode_agent_definition_info_infallible),
    }
}

pub fn decode_session_context(
    value: Option<pb::SessionContext>,
    config: &Config,
) -> TalosResult<AgentSessionContext> {
    let value = value.ok_or_else(invalid)?;
    if value.agent_id.is_empty() || value.session_id.is_empty() {
        return Err(invalid());
    }
    Ok(AgentSessionContext {
        definition: value
            .definition
            .map(crate::generated_pb_codecs::decode_agent_definition_info)
            .transpose()?,
        agent_id: value.agent_id,
        session_id: value.session_id,
        workspace: config.workspaces.resolve(
            &config.talos_paths(),
            &value.workspace_id,
            &value.user_id,
        )?,
    })
}

pub fn encode_context(value: AgentContext) -> TalosResult<pb::AgentContext> {
    Ok(pb::AgentContext {
        tree_identity: Some(encode_tree_identity(value.tree_identity)),
        history_cursor: value
            .history_cursor
            .map(crate::execution_state_pb::encode_history_cursor),
        session: Some(encode_session_context(value.session)),
        turn_id: value.turn_id,
        project_id: value.project_id,
        working_directory: value
            .working_directory
            .map(crate::environment_pb::path)
            .transpose()?,
        environment: value.environment.map(encode_environment).transpose()?,
        model_selection: Some(encode_model_selection(value.model_selection)),
        permission_mode: value
            .permission_mode
            .map(encode_permission)
            .unwrap_or_default(),
    })
}

pub fn decode_context(
    value: Option<pb::AgentContext>,
    config: &Config,
) -> TalosResult<AgentContext> {
    let value = value.ok_or_else(invalid)?;
    if value.turn_id.is_empty() {
        return Err(invalid());
    }
    decode_queue_context(value, config)
}

pub fn decode_queue_context(value: pb::AgentContext, config: &Config) -> TalosResult<AgentContext> {
    Ok(AgentContext {
        tree_identity: decode_tree_identity(value.tree_identity)?,
        history_cursor: value
            .history_cursor
            .map(crate::execution_state_pb::decode_history_cursor)
            .transpose()?,
        session: decode_session_context(value.session, config)?,
        turn_id: value.turn_id,
        project_id: value.project_id,
        working_directory: value.working_directory.map(PathBuf::from),
        environment: value.environment.map(decode_environment).transpose()?,
        model: None,
        model_selection: decode_model_selection(value.model_selection)?,
        permission_mode: (value.permission_mode != 0)
            .then(|| decode_permission(value.permission_mode))
            .transpose()?,
    })
}

pub fn encode_tree_identity(value: talos_types::SessionTreeIdentity) -> pb::AgentSessionTree {
    let identity = match value {
        talos_types::SessionTreeIdentity::Primary => {
            pb::agent_session_tree::Identity::Primary(pb::Empty {})
        }
        talos_types::SessionTreeIdentity::Subagent {
            parent,
            tree_root_session_id,
            path,
        } => pb::agent_session_tree::Identity::Subagent(pb::AgentSubagentSession {
            parent: Some(encode_turn_ref(parent)),
            tree_root_session_id,
            path: path.to_string(),
        }),
    };
    pb::AgentSessionTree {
        identity: Some(identity),
    }
}

pub fn decode_tree_identity(
    value: Option<pb::AgentSessionTree>,
) -> TalosResult<talos_types::SessionTreeIdentity> {
    match value.and_then(|value| value.identity).ok_or_else(invalid)? {
        pb::agent_session_tree::Identity::Primary(_) => {
            Ok(talos_types::SessionTreeIdentity::Primary)
        }
        pb::agent_session_tree::Identity::Subagent(value) => {
            if value.tree_root_session_id.is_empty() {
                return Err(invalid());
            }
            Ok(talos_types::SessionTreeIdentity::Subagent {
                parent: decode_turn_ref(value.parent)?,
                tree_root_session_id: value.tree_root_session_id,
                path: value.path.parse()?,
            })
        }
    }
}

pub fn decode_metrics(value: Option<pb::RunMetrics>) -> TalosResult<AgentRunMetrics> {
    crate::generated_pb_codecs::decode_run_metrics(value.ok_or_else(invalid)?)
}

pub fn encode_model_selection(value: ModelSelection) -> pb::ModelSelection {
    pb::ModelSelection {
        agent_options: value.agent_options.map(|options| pb::AgentConfigValues {
            values: options
                .into_iter()
                .map(|(id, value)| (id, encode_config_value(value)))
                .collect(),
        }),
        provider: value.model_ref.provider,
        model_id: value.model_ref.id,
        reasoning_effort: value.reasoning_effort.map(encode_reasoning),
    }
}

pub fn decode_model_selection(value: Option<pb::ModelSelection>) -> TalosResult<ModelSelection> {
    let value = value.ok_or_else(invalid)?;
    if value.provider.is_empty() || (value.model_id.is_empty() && value.agent_options.is_none()) {
        return Err(invalid());
    }
    Ok(ModelSelection {
        agent_options: value
            .agent_options
            .map(|options| {
                options
                    .values
                    .into_iter()
                    .map(|(id, value)| Ok((id, decode_config_value(value)?)))
                    .collect::<TalosResult<_>>()
            })
            .transpose()?,
        model_ref: ModelRef {
            provider: value.provider,
            id: value.model_id,
        },
        reasoning_effort: value.reasoning_effort.map(decode_reasoning).transpose()?,
    })
}

pub fn encode_model(value: ModelInfo) -> pb::ModelInfo {
    let model = value.model;
    pb::ModelInfo {
        provider: value.provider,
        provider_name: value.provider_name,
        reasoning_reset: value
            .reasoning_reset
            .map(crate::generated_pb_codecs::encode_reasoning_reset),
        reasoning_replay: crate::generated_pb_codecs::encode_reasoning_replay(
            model.reasoning_replay,
        ),
        request_parameters_json: model
            .request_parameters
            .into_iter()
            .map(|(key, value)| (key, value.to_string()))
            .collect(),
        id: model.id,
        name: model.name,
        context_window: model.context_window,
        reasoning: model.reasoning,
        reasoning_effort: encode_reasoning(model.reasoning_effort),
        reasoning_efforts: model.reasoning_efforts.map(|values| pb::ReasoningEfforts {
            values: values.into_iter().map(encode_reasoning).collect(),
        }),
        speed: crate::generated_pb_codecs::encode_model_speed(model.speed),
        input: model.input.into_iter().map(encode_input_kind).collect(),
        cost: Some(crate::generated_pb_codecs::encode_model_cost_infallible(
            model.cost,
        )),
    }
}

pub fn decode_model(value: Option<pb::ModelInfo>) -> TalosResult<ModelInfo> {
    let value = value.ok_or_else(invalid)?;
    if value.provider.is_empty() || value.id.is_empty() {
        return Err(invalid());
    }
    let speed = crate::generated_pb_codecs::decode_model_speed(value.speed, invalid)?;
    let cost = value.cost.ok_or_else(invalid)?;
    let provider_name = value.provider_name;
    let mut info = ModelInfo::from_provider_model(
        value.provider,
        ProviderModelConfig {
            reasoning_efforts: value
                .reasoning_efforts
                .map(|values| {
                    values
                        .values
                        .into_iter()
                        .map(decode_reasoning)
                        .collect::<TalosResult<Vec<_>>>()
                })
                .transpose()?,
            reasoning_replay: crate::generated_pb_codecs::decode_reasoning_replay(
                value.reasoning_replay,
                invalid,
            )?,
            request_parameters: value
                .request_parameters_json
                .into_iter()
                .map(|(key, value)| Ok((key, serde_json::from_str(&value).map_err(|_| invalid())?)))
                .collect::<TalosResult<_>>()?,
            id: value.id,
            name: value.name,
            context_window: value.context_window,
            reasoning: value.reasoning,
            reasoning_effort: decode_reasoning(value.reasoning_effort)?,
            speed,
            input: value
                .input
                .into_iter()
                .map(decode_input_kind)
                .collect::<TalosResult<_>>()?,
            cost: crate::generated_pb_codecs::decode_model_cost_infallible(cost),
        },
    );
    info.provider_name = provider_name;
    info.reasoning_reset = value
        .reasoning_reset
        .map(|v| crate::generated_pb_codecs::decode_reasoning_reset(v, invalid))
        .transpose()?;
    if matches!(
        info.reasoning_reset,
        Some(talos_types::ReasoningReset::Inherit | talos_types::ReasoningReset::Off)
    ) {
        info.selection_capabilities.default_reasoning_effort = None;
    }
    Ok(info)
}

fn decode_reasoning(value: i32) -> TalosResult<ReasoningEffort> {
    crate::generated_pb_codecs::decode_reasoning_effort(value, invalid)
}

fn decode_input_kind(value: i32) -> TalosResult<ModelInputKind> {
    crate::generated_pb_codecs::decode_model_input_kind(value, invalid)
}

fn decode_permission(value: i32) -> TalosResult<UserPermissionMode> {
    crate::generated_pb_codecs::decode_permission_mode(value, invalid)
}

#[cfg(test)]
mod tests {
    use talos_config::{EffectiveWorkspace, TalosPaths};

    use super::*;

    #[test]
    fn context_projection_resolves_the_node_workspace_without_using_control_plane_root() {
        let node_home = PathBuf::from("/tmp/talos-remote-node");
        let config = Config::default().with_runtime_paths(TalosPaths::from_home(node_home.clone()));
        let context = AgentContext {
            tree_identity: talos_types::SessionTreeIdentity::Primary,
            history_cursor: None,
            session: AgentSessionContext {
                definition: None,
                agent_id: "talos".into(),
                session_id: "session-1".into(),
                workspace: EffectiveWorkspace {
                    workspace_id: "default".into(),
                    user_id: "user-1".into(),
                    root: "/tmp/control-plane-workspace/user-1".into(),
                },
            },
            turn_id: "turn-1".into(),
            project_id: Some("project-1".into()),
            working_directory: Some("src".into()),
            environment: None,
            model: Some(ModelInfo::from_provider_model(
                "openai",
                ProviderModelConfig {
                    reasoning_replay: Default::default(),
                    reasoning_efforts: None,
                    request_parameters: Default::default(),
                    id: "model-1".into(),
                    name: "Model".into(),
                    context_window: 128_000,
                    reasoning: true,
                    reasoning_effort: ReasoningEffort::High,
                    speed: talos_types::ModelSpeed::Fast,
                    input: vec![ModelInputKind::Text, ModelInputKind::Image],
                    cost: talos_config::ModelCostConfig::default(),
                },
            )),
            model_selection: ModelSelection::new(
                ModelRef {
                    provider: "openai".into(),
                    id: "model-1".into(),
                },
                Some(ReasoningEffort::High),
            ),
            permission_mode: Some(UserPermissionMode::AskForApproval),
        };

        let mut wire = encode_context(context.clone()).unwrap();
        let decoded = decode_context(Some(wire.clone()), &config).unwrap();
        wire.turn_id.clear();
        assert!(decode_context(Some(wire.clone()), &config).is_err());
        let queued = decode_queue_context(wire, &config).unwrap();
        assert!(queued.turn_id.is_empty());
        assert_eq!(queued.session, decoded.session);
        assert_eq!(
            decoded.session.workspace.root,
            node_home.join("workspace-talos/user-1")
        );
        assert_eq!(
            decoded.session.workspace.user_id,
            context.session.workspace.user_id
        );
        assert!(decoded.model.is_none());
        assert_eq!(decoded.model_selection, context.model_selection);
        assert_eq!(decoded.permission_mode, context.permission_mode);
    }
}
