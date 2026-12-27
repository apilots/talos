use super::*;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use talos_config::ReasoningEffort;
use talos_types::{ModelInputKind, ModelRef, ReasoningReset};

fn selection(model: &str) -> ModelSelection {
    ModelSelection {
        model_ref: ModelRef {
            provider: "fixture".into(),
            id: model.into(),
        },
        reasoning_effort: None,
        agent_options: Some(Default::default()),
    }
}

fn model_option() -> schema::SessionConfigOption {
    schema::SessionConfigOption::select(
        "native-model",
        "Model",
        "opaque-small",
        vec![schema::SessionConfigSelectGroup::new(
            "fixture",
            "Models",
            vec![
                schema::SessionConfigSelectOption::new("opaque-small", "Small"),
                schema::SessionConfigSelectOption::new("opaque-large", "Large")
                    .description("Larger context".to_owned()),
            ],
        )],
    )
    .category(Category::Model)
    .description("Active model".to_owned())
}

struct DummyMemory;

impl talos_memory::UserWorkspaceMemoryReader for DummyMemory {
    fn read<'a>(
        &'a self,
        _scope: &'a talos_memory::MemoryScope,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = talos_error::TalosResult<talos_memory::UserWorkspaceMemorySnapshot>,
                > + Send
                + 'a,
        >,
    > {
        Box::pin(async { unreachable!("unused in configuration tests") })
    }

    fn get_entry<'a>(
        &'a self,
        _scope: &'a talos_memory::MemoryScope,
        _key: &'a str,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = talos_error::TalosResult<
                        Option<talos_memory::UserWorkspaceMemoryEntry>,
                    >,
                > + Send
                + 'a,
        >,
    > {
        Box::pin(async { Ok(None) })
    }

    fn list_entries<'a>(
        &'a self,
        _scope: &'a talos_memory::MemoryScope,
        _query: talos_memory::UserWorkspaceMemoryEntryQuery,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = talos_error::TalosResult<Vec<talos_memory::UserWorkspaceMemoryEntry>>,
                > + Send
                + 'a,
        >,
    > {
        Box::pin(async { Ok(Vec::new()) })
    }
}

fn test_provider(provider_id: &str, command: &str, args: Vec<String>) -> crate::AcpProvider {
    crate::AcpProvider::new(
        crate::AcpProviderParams {
            host: None,
            session_artifacts: false,
            provider_id: provider_id.into(),
            command: PathBuf::from(command),
            args,
            env: BTreeMap::new(),
            state_root: PathBuf::from("/tmp/talos-acp-config-test"),
            binding_store: Arc::new(crate::InMemoryAcpBindingStore::new()),
            attachment_reader: Arc::new(|_| Err(invalid("unused"))),
            save_file: Arc::new(|_, _, _| Box::pin(async { Err(invalid("unused")) })),
            file_limits: Default::default(),
            memory_reader: Arc::new(DummyMemory),
        },
        crate::PermissionMapping::FixedFullAccess,
    )
    .unwrap()
}

fn test_workspace(id: &str) -> talos_config::EffectiveWorkspace {
    talos_config::EffectiveWorkspace {
        workspace_id: id.into(),
        user_id: "user-1".into(),
        root: PathBuf::from(format!("/tmp/talos-ws-{id}")),
    }
}

#[tokio::test]
async fn temporary_options_are_lazy_and_refresh_replaces_the_cached_result() {
    let provider = test_provider("probe-cache", "fixture", vec![]);
    let workspace = test_workspace("probe-cache");
    let cached = |refresh, items: Option<Vec<schema::SessionConfigOption>>| {
        cached_probe(&workspace, &provider, refresh, async move {
            Ok(items.expect("cache hits must not run a probe"))
        })
    };
    assert_eq!(
        cached(false, Some(vec![model_option()]))
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(cached(false, None).await.unwrap().len(), 1);
    assert!(cached(true, Some(vec![])).await.unwrap().is_empty());
    assert!(cached(false, None).await.unwrap().is_empty());
}

#[tokio::test]
async fn live_writes_follow_wire_order_even_when_cancelled_and_probes_do_not_publish() {
    use agent_client_protocol::AcpAgentConfig;
    use talos_run_control::{ActiveRunControl, RunControlScope};
    use talos_types::AgentAuthenticationState;

    // Hold writes until the next status request so the test controls exactly
    // when the response and subsequent notification reach the SDK.
    let script = r#"
import json, sys
def send(**msg):
    print(json.dumps({'jsonrpc':'2.0', **msg}), flush=True)
def options(name):
    return [{'id':name, 'name':name, 'type':'boolean', 'currentValue':True}]
pending = None
for line in sys.stdin:
    req = json.loads(line)
    method, rid = req.get('method'), req.get('id')
    if method == 'initialize':
        send(id=rid, result={'protocolVersion':1,'agentCapabilities':{'auth':{'status':{}}}})
    elif method == 'session/new':
        send(id=rid, result={'sessionId':'s'})
    elif method == 'session/set_config_option':
        name = req['params']['configId']
        if name == 'probe':
            send(id=rid, result={'configOptions':options(name)})
        else:
            pending = (rid, name)
    elif method == 'auth/status':
        if pending:
            write, name = pending
            pending = None
            send(id=write, result={'configOptions':options(name)})
            if name == 'ordered':
                send(method='session/update', params={'sessionId':'s','update':{
                    'sessionUpdate':'config_option_update','configOptions':options('notification')}})
        send(id=rid, result={'state':'authenticated'})
"#;
    let control = ActiveRunControl::new(RunControlScope::SessionOperation {
        session_id: "config".into(),
        operation_id: "write".into(),
    });
    let launch = AcpAgentConfig::new("python3").args(["-c", script]);
    let connection = crate::connection::Connection::start_for_test(launch, true, false, &control)
        .await
        .unwrap();
    let handle = connection.handle().unwrap();
    let native = handle
        .create(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")),
            Default::default(),
            None,
        )
        .await
        .unwrap();
    let request = |id: &'static str| {
        schema::SetSessionConfigOptionRequest::new(native.session.session_id().clone(), id, true)
    };
    let current = || {
        native.config_options.lock().unwrap()[0]
            .config_id
            .to_string()
    };
    let barrier = || crate::account::status(&handle, &crate::DefaultAcpInspector, false);
    tokio::select! {
        biased;
        _ = native.update_config_option(request("late")) => panic!("reply was not held"),
        _ = std::future::ready(()) => {}
    }
    let status = barrier().await.unwrap();
    assert_eq!(
        status.authentication,
        Some(AgentAuthenticationState::Authenticated)
    );
    assert!(status.quota.is_none());
    assert_eq!(current(), "late");

    let mut write = Box::pin(native.update_config_option(request("ordered")));
    tokio::select! {
        biased;
        _ = &mut write => panic!("reply was not held"),
        _ = std::future::ready(()) => {}
    }
    barrier().await.unwrap();
    assert_eq!(current(), "notification");
    write.await.unwrap();
    assert_eq!(current(), "notification");
    let result = native
        .session
        .set_config_option(request("probe"))
        .await
        .unwrap();
    assert_eq!(result[0].config_id.to_string(), "probe");
    assert_eq!(current(), "notification");
    connection.shutdown().await.unwrap();
}

fn multi_model_native_options(
    active_model: &str,
    thought: Option<(&str, &[&str])>,
) -> Vec<schema::SessionConfigOption> {
    let mut options = vec![schema::SessionConfigOption::select(
        "model",
        "Model",
        active_model,
        vec![
            schema::SessionConfigSelectOption::new("model-a", "Model A"),
            schema::SessionConfigSelectOption::new("model-b", "Model B"),
            schema::SessionConfigSelectOption::new("model-c", "Model C"),
        ],
    )
    .category(Category::Model)];
    if let Some((current, choices)) = thought {
        options.push(
            schema::SessionConfigOption::select(
                "thought_level",
                "Thinking",
                current,
                choices
                    .iter()
                    .map(|value| schema::SessionConfigSelectOption::new(*value, *value))
                    .collect::<Vec<_>>(),
            )
            .category(Category::ThoughtLevel),
        );
    }
    options
}

#[test]
fn projection_preserves_native_labels_groups_and_current_values() {
    let options = [
        model_option(),
        schema::SessionConfigOption::boolean("toggle", "Fast", true)
            .category(Category::Other("_vendor".into())),
    ];
    assert_eq!(
        project(&options).unwrap(),
        vec![
            AgentConfigOption {
                id: "native-model".into(),
                name: "Model".into(),
                description: Some("Active model".into()),
                category: Some("model".into()),
                current: AgentConfigValue::Id("opaque-small".into()),
                choices: vec![
                    AgentConfigChoice {
                        value: "opaque-small".into(),
                        name: "Small".into(),
                        description: None,
                        group: Some("Models".into()),
                        group_id: Some("fixture".into()),
                        permission_mode: None,
                    },
                    AgentConfigChoice {
                        value: "opaque-large".into(),
                        name: "Large".into(),
                        description: Some("Larger context".into()),
                        group: Some("Models".into()),
                        group_id: Some("fixture".into()),
                        permission_mode: None,
                    },
                ],
            },
            AgentConfigOption {
                id: "toggle".into(),
                name: "Fast".into(),
                description: None,
                category: Some("_vendor".into()),
                current: AgentConfigValue::Boolean(true),
                choices: vec![],
            },
        ]
    );
}

#[test]
fn explicit_model_uses_only_the_unique_advertised_model_selector() {
    let session = schema::SessionId::new("native-1");
    let options = [model_option()];
    assert_eq!(model_request(&session, &[], &selection("")).unwrap(), None);
    assert_eq!(
        model_request(&session, &options, &selection("opaque-small")).unwrap(),
        None
    );
    assert_eq!(
        model_request(&session, &options, &selection("opaque-large")).unwrap(),
        Some(schema::SetSessionConfigOptionRequest::new(
            session.clone(),
            "native-model",
            schema::SessionConfigOptionValue::Id {
                value: "opaque-large".into()
            },
        ))
    );
    let mut second = model_option();
    second.config_id = "second".into();
    for invalid in [vec![], vec![model_option(), second]] {
        assert!(
            model_request(&session, &invalid, &selection("opaque-large"))
                .unwrap_err()
                .is_code(ErrorCode::InvalidRequest)
        );
    }
    assert!(option_request(
        &session,
        &options[0],
        &AgentConfigValue::Id("opaque-large".into())
    )
    .is_err());
}

#[test]
fn native_thought_level_uses_opaque_ids_from_the_latest_snapshot() {
    let session = schema::SessionId::new("native-1");
    let option = |id: &str| {
        schema::SessionConfigOption::select(
            "effort",
            "Thinking",
            "r0",
            vec![
                schema::SessionConfigSelectOption::new("r0", "Default"),
                schema::SessionConfigSelectOption::new(id, "High"),
            ],
        )
        .category(Category::ThoughtLevel)
    };
    let value = AgentConfigValue::Id("r7".into());
    assert!(option_request(&session, &option("r4"), &value).is_err());
    assert_eq!(
        option_request(&session, &option("r7"), &value).unwrap(),
        Some(schema::SetSessionConfigOptionRequest::new(
            session,
            "effort",
            schema::SessionConfigOptionValue::Id { value: "r7".into() },
        ))
    );
}

#[test]
fn boolean_changes_require_a_unique_id_and_a_typed_value() {
    let session = schema::SessionId::new("native-1");
    let option = schema::SessionConfigOption::boolean("fast", "Fast", false);
    let enabled = AgentConfigValue::Boolean(true);
    assert_eq!(
        option_request(&session, &option, &enabled).unwrap(),
        Some(schema::SetSessionConfigOptionRequest::new(
            session.clone(),
            "fast",
            schema::SessionConfigOptionValue::Boolean { value: true },
        ))
    );
    assert_eq!(
        option_request(&session, &option, &AgentConfigValue::Boolean(false)).unwrap(),
        None
    );
    assert!(option_request(&session, &option, &AgentConfigValue::Id("true".into())).is_err());
    assert!(unique_option(&[option.clone(), option], "fast").is_err());
}

#[test]
fn models_isolates_thought_level_to_active_model_and_inherits_unobserved_models() {
    let provider = test_provider("fixture", "/bin/fixture", vec![]);
    let ws = test_workspace("isolated");
    let projected = project(&multi_model_native_options(
        "model-a",
        Some(("high", &["low", "medium", "high"])),
    ))
    .unwrap();
    let (catalog, current) = models_for(&provider.inner, &ws, &projected, &[ModelInputKind::Text]);
    assert_eq!(current, Some(ReasoningEffort::High));
    assert_eq!(catalog.len(), 3);

    assert!(catalog[0].model.reasoning);
    assert_eq!(
        catalog[0].model.reasoning_efforts.as_deref(),
        Some(
            &[
                ReasoningEffort::Light,
                ReasoningEffort::Medium,
                ReasoningEffort::High
            ][..]
        )
    );
    assert_eq!(catalog[0].reasoning_reset, Some(ReasoningReset::Required));
    assert_eq!(
        catalog[0].selection_capabilities.default_reasoning_effort,
        Some(ReasoningEffort::High)
    );

    for unobserved in &catalog[1..] {
        assert!(!unobserved.model.reasoning);
        assert_eq!(unobserved.model.reasoning_efforts.as_deref(), Some(&[][..]));
        assert_eq!(
            unobserved.selection_capabilities.default_reasoning_effort,
            None
        );
        assert_eq!(unobserved.reasoning_reset, Some(ReasoningReset::Inherit));
    }
}

#[test]
fn models_for_caches_per_model_observations_within_scope_only() {
    let provider_a = test_provider("prov-cache-1", "/bin/agent-a", vec![]);
    let provider_b = test_provider("prov-cache-1", "/bin/agent-a", vec!["--v2".into()]);
    let ws_1 = test_workspace("cache-ws-1");
    let ws_2 = test_workspace("cache-ws-2");

    // Observe model-a with [low, high] and default reset.
    let opts_a = multi_model_native_options("model-a", Some(("high", &["default", "low", "high"])));
    record_native_options(&provider_a.inner, &ws_1, &opts_a);

    // Observe model-b with NO thought_level support.
    let opts_b = multi_model_native_options("model-b", None);
    let projected_b = project(&opts_b).unwrap();
    let (catalog, current) = models_for(
        &provider_a.inner,
        &ws_1,
        &projected_b,
        &[ModelInputKind::Text],
    );
    assert_eq!(current, None);

    // model-a recalls its cached [Light, High] with Inherit reset and None default.
    assert!(catalog[0].model.reasoning);
    assert_eq!(
        catalog[0].model.reasoning_efforts.as_deref(),
        Some(&[ReasoningEffort::Light, ReasoningEffort::High][..])
    );
    assert_eq!(catalog[0].reasoning_reset, Some(ReasoningReset::Inherit));
    assert_eq!(
        catalog[0].selection_capabilities.default_reasoning_effort,
        None
    );

    // model-b is active and observed without thought_level.
    assert!(!catalog[1].model.reasoning);
    assert_eq!(catalog[1].model.reasoning_efforts.as_deref(), Some(&[][..]));
    assert_eq!(catalog[1].reasoning_reset, None);

    // model-c has never been observed -> Inherit.
    assert!(!catalog[2].model.reasoning);
    assert_eq!(catalog[2].model.reasoning_efforts.as_deref(), Some(&[][..]));
    assert_eq!(catalog[2].reasoning_reset, Some(ReasoningReset::Inherit));

    // Different launch args or different workspace does NOT inherit ws_1's cached model-a.
    let (other_launch, _) = models_for(
        &provider_b.inner,
        &ws_1,
        &projected_b,
        &[ModelInputKind::Text],
    );
    assert!(!other_launch[0].model.reasoning);
    assert_eq!(
        other_launch[0].reasoning_reset,
        Some(ReasoningReset::Inherit)
    );

    let (other_ws, _) = models_for(
        &provider_a.inner,
        &ws_2,
        &projected_b,
        &[ModelInputKind::Text],
    );
    assert!(!other_ws[0].model.reasoning);
    assert_eq!(other_ws[0].reasoning_reset, Some(ReasoningReset::Inherit));
}
