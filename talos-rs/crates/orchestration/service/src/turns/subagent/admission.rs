//! Child creation and follow-up share the execution Session and Turn gates.
use super::*;
use agent_protocol::{AgentContext, AgentRunIntent, AgentRunParams};
use talos_error::ErrorCode;
use talos_types::{
    AgentUserContent, AgentUserInput, ModelListResponse, ModelSelection, SessionConf,
    SessionConfigOverridePolicy, SubagentRef,
};
use uuid::Uuid;

const MAX_SUBAGENT_PROMPT_BYTES: usize = 32 * 1024;
const MAX_FOLLOW_UP_PROMPT_BYTES: usize = 32 * 1024;

impl SubagentService {
    pub(super) async fn spawn(
        &self,
        request: SpawnSubagentRequest,
    ) -> TalosResult<SubagentSpawnResult> {
        Self::validate_request(&request)?;
        let service = self.clone();
        // Do not strand a registered path if a Tool stops awaiting the result.
        tokio::spawn(async move { service.spawn_owned(request).await })
            .await
            .map_err(|err| TalosError::internal_with_source("Child admission failed", err))?
    }

    async fn spawn_owned(&self, request: SpawnSubagentRequest) -> TalosResult<SubagentSpawnResult> {
        let caller = self.authorize_caller(&request.caller).await?;
        let path = caller.path.join(&request.task_name)?;
        let (host, peer) = self.execution(&request.caller)?;
        let execution = host.driver()?;
        let limit = execution.core.subagent_depth();
        if path.depth() > limit {
            return Err(TalosError::new(
                ErrorCode::SessionBudgetExceeded,
                format!("Delegation is limited to {limit} child levels. Complete the assigned task directly."),
            ));
        }
        let parent = execution.core.child_parent(&self.session, &peer)?;
        let model_selection =
            Self::child_model(&execution.core, parent.context(), request.model_selection).await?;
        let root = self
            .store
            .session_scope(&caller.tree_root_session_id)
            .await?
            .ok_or_else(TalosError::authorization_denied)?;
        let created_at = chrono::Utc::now().timestamp_millis() as u64;
        let child = ChildSession {
            provider_kind: self.session.provider_kind,
            bound_agent_id: self.session.bound_agent_id.clone(),
            subagent: SubagentRef {
                path,
                session_id: Uuid::now_v7().to_string(),
                parent: request.caller.turn_ref(),
            },
            model_selection: Some(model_selection),
            created_at,
            last_activity: created_at,
        };
        execution
            .import_subagents(root.clone(), vec![child.clone()], true)
            .await?;
        let turn = match self
            .submit_child_turn(&request.caller, &child, request.prompt)
            .await
        {
            Ok(turn) => turn,
            Err(error) => {
                execution
                    .discard_subagent(root, child.subagent.clone())
                    .await?;
                return Err(error);
            }
        };
        Ok(SubagentSpawnResult {
            subagent: child.subagent,
            provider_kind: child.provider_kind,
            bound_agent_id: child.bound_agent_id,
            turn,
        })
    }

    async fn child_model(
        execution: &crate::turns::ExecutionCore,
        parent: &AgentContext,
        selection: Option<ModelSelection>,
    ) -> TalosResult<ModelSelection> {
        let explicit = selection.is_some();
        let selection = selection.unwrap_or_else(|| parent.model_selection.clone());
        SessionConfigOverridePolicy::validate_conf(&SessionConf {
            model_selection: Some(selection.clone()),
            user_permission_mode: parent.permission_mode,
        })?;
        let key = crate::turns::session_instance_key(&parent.session);
        let Some(catalog) = execution
            .harness(&key)?
            .model_catalog(parent.session.workspace.clone(), false)
            .await?
        else {
            if selection != parent.model_selection {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "The Agent does not expose model overrides.",
                ));
            }
            return Ok(selection);
        };
        Self::resolve_child_model(parent.session.provider_kind, catalog, selection, explicit)
    }

    fn resolve_child_model(
        provider_kind: talos_types::AgentProviderKind,
        catalog: ModelListResponse,
        mut selection: ModelSelection,
        explicit: bool,
    ) -> TalosResult<ModelSelection> {
        let model =
            ModelListResponse::resolve_catalog_selection(provider_kind, catalog, &selection)?;
        // Explicit Kernel selection inherits the selected model's default effort.
        if explicit && selection.reasoning_effort.is_none() {
            if let Some(model) = model {
                selection.reasoning_effort = model.selection_capabilities.default_reasoning_effort;
                selection.resolve_reasoning(&model)?;
            }
        }
        Ok(selection)
    }

    pub(super) async fn follow_up(
        &self,
        request: FollowUpSubagentRequest,
    ) -> TalosResult<SubagentSnapshot> {
        if request.prompt.trim().is_empty() || request.prompt.len() > MAX_FOLLOW_UP_PROMPT_BYTES {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                format!("follow-up prompt must contain 1 to {MAX_FOLLOW_UP_PROMPT_BYTES} bytes"),
            ));
        }
        let caller = self.authorize_caller(&request.caller).await?;
        let child = self.resolve_target(&caller, &request.target).await?;
        if self
            .store
            .active_turn_state(&child.subagent.session_id)
            .await?
            .is_some()
        {
            return Err(TalosError::new(
                ErrorCode::ActiveTurnRunning,
                format!(
                    "subagent '{}' already has an active turn",
                    child.subagent.session_id
                ),
            ));
        }
        let service = self.clone();
        tokio::spawn(async move {
            let identity = service
                .submit_child_turn(&request.caller, &child, request.prompt)
                .await?;
            service.snapshot_exact(&child, &identity.turn_id).await
        })
        .await
        .map_err(|err| TalosError::internal_with_source("Child admission failed", err))?
    }

    async fn submit_child_turn(
        &self,
        caller: &AgentCaller,
        child: &ChildSession,
        prompt: String,
    ) -> TalosResult<talos_types::AgentTurnRef> {
        let authorized = self.authorize_caller(caller).await?;
        let (host, peer) = self.execution(caller)?;
        let execution = host.driver()?;
        let parent = execution.core.child_parent(&self.session, &peer)?;
        let mut context = parent.context().clone();
        context.session.session_id = child.subagent.session_id.clone();
        context.session.provider_kind = child.provider_kind;
        context.session.bound_agent_id = child.bound_agent_id.clone();
        context.model_selection = child
            .model_selection
            .clone()
            .ok_or_else(|| TalosError::internal("Missing child model selection."))?;
        context.tree_identity = SessionTreeIdentity::Subagent {
            parent: child.subagent.parent.clone(),
            path: child.subagent.path.clone(),
            tree_root_session_id: authorized.tree_root_session_id,
        };
        let binding = execution.core.bind_session(context.clone(), &peer)?;
        context.turn_id = format!("turn_{}", Uuid::new_v4().simple());
        let identity = context.identity();
        let input = AgentUserInput {
            content: vec![AgentUserContent::Text { text: prompt }],
        };
        agent_protocol::validate_user_input(&input)?;
        let input = agent_protocol::completed_agent_user_input(
            &context.turn_id,
            &format!("msg_{}", Uuid::new_v4().simple()),
            input,
            chrono::Utc::now().timestamp(),
        )?;
        let binder = host.child_resources(self.session.clone());
        let service = self.clone();
        let caller_ref = caller.clone();
        let before_commit: crate::turns::TurnBeforeCommit = Box::new(move |_, _| {
            Box::pin(async move {
                service
                    .authorize_caller(&caller_ref)
                    .await
                    .map(|_| Box::new(()) as Box<dyn Send>)
            })
        });
        let completion = execution
            .start_bound(
                &binding,
                AgentRunParams {
                    session_input: None,
                    subagent_limit: execution.core.subagent_limit(&context),
                    context,
                    input,
                    intent: AgentRunIntent::Start,
                    command: None,
                    automation_origin: None,
                },
                binder,
                Some(before_commit),
            )
            .await?;
        drop(completion);
        // The journal remains authoritative after the Tool releases its receivers.
        Ok(identity)
    }

    fn validate_request(request: &SpawnSubagentRequest) -> TalosResult<()> {
        if request.caller.session_id.trim().is_empty()
            || request.caller.turn_id.trim().is_empty()
            || request.task_name.trim().is_empty()
            || request.prompt.trim().is_empty()
            || request.prompt.len() > MAX_SUBAGENT_PROMPT_BYTES
        {
            return Err(TalosError::new(talos_error::ErrorCode::InvalidRequest,
                format!(
                    "caller session, caller turn, task_name, and a 1 to {MAX_SUBAGENT_PROMPT_BYTES} byte prompt are required"
                ),
            ));
        }
        Ok(())
    }
}

#[test]
fn child_spawn_selects_model_defaults_without_falling_back() {
    use talos_types::{ModelRef, ReasoningEffort};
    let mut config = talos_config::Config::default();
    config.llm.model = "test-model".into();
    let mut model = talos_config::ProviderModelConfig::new("test-model");
    model.context_window = 32768;
    let mut alternate = model.clone();
    alternate.id = "alternate-model".into();
    alternate.reasoning = true;
    alternate.reasoning_effort = ReasoningEffort::Medium;
    alternate.reasoning_efforts = Some(vec![ReasoningEffort::Medium, ReasoningEffort::High]);
    config.llm.anthropic.models = vec![model, alternate];
    let catalog = ModelListResponse::configured(&config, None).unwrap();
    let mut selection = ModelSelection::without_reasoning(ModelRef {
        provider: "anthropic".into(),
        id: "alternate-model".into(),
    });
    let selected = SubagentService::resolve_child_model(
        talos_types::AgentProviderKind::Kernel,
        catalog.clone(),
        selection.clone(),
        true,
    )
    .unwrap();
    assert_eq!(selected.reasoning_effort, Some(ReasoningEffort::Medium));
    assert_eq!(selected.model_ref, selection.model_ref);
    selection.model_ref.id = "unknown".into();
    assert!(SubagentService::resolve_child_model(
        talos_types::AgentProviderKind::Kernel,
        catalog,
        selection,
        true
    )
    .is_err());
}
