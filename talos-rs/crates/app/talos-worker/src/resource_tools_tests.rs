use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use agent_protocol::NodeAuth;
use serde_json::json;
use talos_error::ErrorCode;
use talos_tools::{
    register_core_local_tools, register_subagent_tools, register_swarm_tools, SwarmControl,
    SwarmControlFuture, SwarmToolRole, ToolDefinitionProvider, ToolDispatchOutcome,
    ToolExecutorPort, ToolInvocation, ToolRegistry, ToolSelectionRequest,
};
use talos_types::tool_prompt::ToolPromptProvider;
use talos_types::{SwarmBoardListResponse, SwarmControlResult, SwarmToolRequest};

use super::ResourceTools;
use crate::execution_history::tests::scope;
use crate::resource_binding::ResourceBindings;
use crate::rpc_host::tests::UnusedFiles;

struct RoleScopedSwarmControl {
    roles: HashMap<String, SwarmToolRole>,
    requests: Mutex<Vec<SwarmToolRequest>>,
}

impl RoleScopedSwarmControl {
    fn new(roles: impl IntoIterator<Item = (&'static str, SwarmToolRole)>) -> Arc<Self> {
        Arc::new(Self {
            roles: roles
                .into_iter()
                .map(|(session_id, role)| (session_id.to_owned(), role))
                .collect(),
            requests: Mutex::new(Vec::new()),
        })
    }
}

impl SwarmControl for RoleScopedSwarmControl {
    fn execute(&self, request: SwarmToolRequest) -> SwarmControlFuture<'_> {
        self.requests.lock().unwrap().push(request);
        Box::pin(async {
            Ok(SwarmControlResult::BoardRead {
                page: SwarmBoardListResponse {
                    swarm_id: "swarm-1".into(),
                    latest_seq: 0,
                    posts: Vec::new(),
                    has_more: false,
                },
            })
        })
    }

    fn session_role<'a>(&'a self, session_id: &'a str) -> SwarmControlFuture<'a, SwarmToolRole> {
        let role = self
            .roles
            .get(session_id)
            .copied()
            .unwrap_or(SwarmToolRole::Hidden);
        Box::pin(async move { Ok(role) })
    }
}

fn populated_registry() -> Arc<ToolRegistry> {
    let registry = Arc::new(ToolRegistry::new());
    register_core_local_tools(&registry);
    register_subagent_tools(&registry);
    register_swarm_tools(&registry);
    registry
}

fn swarm_names_in(names: impl IntoIterator<Item = String>) -> BTreeSet<String> {
    names
        .into_iter()
        .filter(|name| SwarmToolRole::is_swarm_tool(name))
        .collect()
}

fn resource_tools(role: SwarmToolRole, swarm: Option<Arc<dyn SwarmControl>>) -> ResourceTools {
    ResourceTools {
        registry: populated_registry(),
        images: Arc::new(UnusedFiles),
        control: None,
        automation: None,
        swarm,
        swarm_role: role,
    }
}

#[tokio::test]
async fn resource_tools_hides_all_swarm_tools_in_ordinary_sessions() {
    let control = RoleScopedSwarmControl::new([]);
    let tools = resource_tools(SwarmToolRole::Hidden, Some(control.clone()));
    let request = ToolSelectionRequest::default().with_user_input("implement feature");

    let prompt_catalog = tools.prompt_tools(&request);
    assert_eq!(
        swarm_names_in(
            prompt_catalog
                .active
                .into_iter()
                .chain(prompt_catalog.deferred)
                .map(|entry| entry.name)
        ),
        BTreeSet::new()
    );
    assert_eq!(
        swarm_names_in(
            tools
                .get_tool_selection(&request)
                .model_definitions()
                .into_iter()
                .map(|definition| definition.name)
        ),
        BTreeSet::new()
    );
    assert_eq!(
        swarm_names_in(
            tools
                .get_tool_definitions()
                .into_iter()
                .map(|definition| definition.name)
        ),
        BTreeSet::new()
    );

    let context = tools
        .build_context("normal-session".into(), "user-1".into(), None)
        .with_turn_id("turn-1")
        .with_agent_id("default");
    assert_eq!(
        swarm_names_in(
            context
                .tool_catalog_state()
                .list()
                .into_iter()
                .map(|entry| entry.public_name)
        ),
        BTreeSet::new()
    );

    for hidden_tool in ["swarm", "board_post", "board_read"] {
        assert!(tools
            .build_function_invocation("call-1".into(), hidden_tool.into(), json!({}))
            .is_err());
        let err = tools
            .execute_invocation_with_context(
                ToolInvocation::function("call-1", hidden_tool, json!({})),
                context.clone(),
            )
            .await
            .unwrap_err();
        assert!(err.error().is_code(ErrorCode::PermissionDenied));
    }
    assert!(control.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn resource_tools_exposes_only_board_tools_to_swarm_member() {
    let control = RoleScopedSwarmControl::new([("member-session", SwarmToolRole::Member)]);
    let tools = resource_tools(SwarmToolRole::Member, Some(control.clone()));
    let request = ToolSelectionRequest::default().with_session_id("member-session");
    let expected = BTreeSet::from(["board_post".to_string(), "board_read".to_string()]);

    assert_eq!(
        swarm_names_in(
            tools
                .prompt_tools(&request)
                .active
                .into_iter()
                .map(|entry| entry.name)
        ),
        expected
    );
    assert_eq!(
        swarm_names_in(
            tools
                .get_tool_selection(&request)
                .model_definitions()
                .into_iter()
                .map(|definition| definition.name)
        ),
        expected
    );

    let context = tools
        .build_context("member-session".into(), "user-1".into(), None)
        .with_turn_id("member-turn")
        .with_agent_id("default");
    assert!(tools
        .build_function_invocation(
            "call-swarm".into(),
            "swarm".into(),
            json!({"type": "status"})
        )
        .is_err());

    let read_call = tools
        .build_function_invocation(
            "call-read".into(),
            "board_read".into(),
            json!({"afterSeq": 0, "limit": 10}),
        )
        .unwrap();
    let ToolDispatchOutcome::Executed { payload } = tools
        .execute_invocation_with_context(read_call, context)
        .await
        .unwrap()
    else {
        panic!("expected board_read execution");
    };
    assert_eq!(
        payload.structured_content().unwrap()["operation"],
        "boardRead"
    );
    assert_eq!(control.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn resource_tools_and_bindings_expose_all_three_tools_to_coordinator() {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(
        talos_agent_store::WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
            .await
            .unwrap(),
    );
    let bindings = ResourceBindings::new(Arc::new(
        crate::execution_history::WorkerExecutionHistory(store),
    ));
    let control = RoleScopedSwarmControl::new([
        ("coord-session", SwarmToolRole::Coordinator),
        ("member-session", SwarmToolRole::Member),
    ]);
    let registry = populated_registry();

    // Verify ResourceTools directly for Coordinator
    let coord_tools = resource_tools(SwarmToolRole::Coordinator, Some(control.clone()));
    let all_three = BTreeSet::from([
        "board_post".to_string(),
        "board_read".to_string(),
        "swarm".to_string(),
    ]);
    assert_eq!(
        swarm_names_in(
            coord_tools
                .prompt_tools(&ToolSelectionRequest::default())
                .active
                .into_iter()
                .map(|entry| entry.name)
        ),
        all_three
    );
    assert_eq!(
        swarm_names_in(
            coord_tools
                .get_tool_selection(&ToolSelectionRequest::default())
                .model_definitions()
                .into_iter()
                .map(|definition| definition.name)
        ),
        all_three
    );

    let coord_ctx = coord_tools
        .build_context("coord-session".into(), "user-1".into(), None)
        .with_turn_id("coord-turn")
        .with_agent_id("default");
    let status_call = coord_tools
        .build_function_invocation(
            "call-status".into(),
            "swarm".into(),
            json!({"type": "status"}),
        )
        .unwrap();
    coord_tools
        .execute_invocation_with_context(status_call, coord_ctx)
        .await
        .unwrap();
    assert_eq!(control.requests.lock().unwrap().len(), 1);

    // Verify ResourceBindings resolves per-session role and cleans up SessionToolState on drop
    let worker_control: Arc<dyn SwarmControl> = control;
    let resolve = bindings.resolver(registry.clone());
    let auth = NodeAuth {
        node_id: "embedded".into(),
        token: "local".into(),
    };
    bindings.set_test_local(worker_control);

    for (session_id, expected_swarm_tools) in [
        ("normal-session", BTreeSet::new()),
        (
            "member-session",
            BTreeSet::from(["board_post".to_string(), "board_read".to_string()]),
        ),
        ("coord-session", all_three),
    ] {
        let mut session = scope();
        session.session_id = session_id.into();
        let guard = bindings.bind_for_test(&auth, &session).await.unwrap();
        let resolved = resolve(&session).unwrap().unwrap();
        let req = ToolSelectionRequest::default().with_session_id(session_id);
        assert_eq!(
            swarm_names_in(
                resolved
                    .tool_executor
                    .get_tool_selection(&req)
                    .model_definitions()
                    .into_iter()
                    .map(|definition| definition.name)
            ),
            expected_swarm_tools
        );
        assert_eq!(
            swarm_names_in(
                registry
                    .prompt_tools(&req)
                    .active
                    .into_iter()
                    .map(|entry| entry.name)
            ),
            expected_swarm_tools
        );
        drop(guard);
        assert_eq!(
            talos_tools::get_session_tool_state(session_id).swarm_role(),
            None
        );
    }
}
