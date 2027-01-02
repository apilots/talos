use agent_protocol::{AgentContext, AgentRunIntent, AgentRunParams, AgentSessionContext};
use talos_agent_api::{AgentMessage, AgentMessageRole, AgentMessageStatus};
use talos_config::{Config, ProviderModelConfig};

pub fn configure_model(config: &mut Config) {
    config.llm.anthropic.models = vec![ProviderModelConfig {
        name: config.llm.model.clone(),
        context_window: 32768,
        ..ProviderModelConfig::new(config.llm.model.clone())
    }];
}

pub fn run_params(config: &Config, scope: AgentSessionContext, message_id: &str) -> AgentRunParams {
    let model_selection = talos_types::resolve_default_model_selection(&config.llm).unwrap();
    let model = talos_types::resolve_model_catalog(&config.llm)
        .into_iter()
        .find(|model| {
            model.provider == model_selection.model_ref.provider
                && model.model.id == model_selection.model_ref.id
        })
        .unwrap();
    AgentRunParams {
        child_start: None,
        agent_origin: None,
        session_input: None,
        subagent_limit: None,
        command: None,
        automation_origin: None,
        context: AgentContext {
            tree_identity: talos_types::SessionTreeIdentity::Primary,
            history_cursor: None,
            session: scope,
            turn_id: "turn-1".into(),
            project_id: None,
            working_directory: None,
            environment: None,
            model: Some(model),
            model_selection,
            permission_mode: Default::default(),
        },
        input: AgentMessage {
            message_id: message_id.into(),
            turn_id: "turn-1".into(),
            role: AgentMessageRole::User,
            status: AgentMessageStatus::Completed,
            blocks: vec![],
            created_at: 1,
            completed_at: Some(1),
        },
        intent: AgentRunIntent::Start,
    }
}
