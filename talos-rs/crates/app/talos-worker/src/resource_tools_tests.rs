use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use agent_protocol::NodeAuth;
use serde_json::{json, Value};
use talos_error::ErrorCode;
use talos_tools::{
    register_core_local_tools, register_subagent_tools, register_swarm_tools, SwarmControl,
    SwarmControlFuture, SwarmToolRole, ToolDispatchOutcome, ToolInvocation, ToolRegistry,
    ToolSelectionRequest, BOARD_POST_TOOL_NAME, BOARD_READ_TOOL_NAME, SWARM_TOOL_NAME,
};
use talos_types::{SwarmBoardListResponse, SwarmControlResult, SwarmToolRequest};

use crate::execution_history::tests::scope;
use crate::resource_binding::ResourceBindings;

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

struct RoleCase {
    session_id: &'static str,
    expected_tools: &'static [&'static str],
    allowed_calls: Vec<(&'static str, Value)>,
    rejected_tools: &'static [&'static str],
}

#[tokio::test]
async fn resource_tools_and_bindings_enforce_swarm_roles_across_definitions_and_execution() {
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
        ("member-session", SwarmToolRole::Member),
        ("coord-session", SwarmToolRole::Coordinator),
    ]);
    bindings.set_test_local(Some(control.clone()));
    let resolve = bindings.resolver(populated_registry());
    let auth = NodeAuth {
        node_id: "embedded".into(),
        token: "local".into(),
    };

    let cases = [
        RoleCase {
            session_id: "normal-session",
            expected_tools: &[],
            allowed_calls: vec![],
            rejected_tools: &[SWARM_TOOL_NAME, BOARD_POST_TOOL_NAME, BOARD_READ_TOOL_NAME],
        },
        RoleCase {
            session_id: "member-session",
            expected_tools: &[BOARD_POST_TOOL_NAME, BOARD_READ_TOOL_NAME],
            allowed_calls: vec![(BOARD_READ_TOOL_NAME, json!({"afterSeq": 0, "limit": 10}))],
            rejected_tools: &[SWARM_TOOL_NAME],
        },
        RoleCase {
            session_id: "coord-session",
            expected_tools: &[BOARD_POST_TOOL_NAME, BOARD_READ_TOOL_NAME, SWARM_TOOL_NAME],
            allowed_calls: vec![
                (BOARD_READ_TOOL_NAME, json!({"limit": 5})),
                (SWARM_TOOL_NAME, json!({"type": "status"})),
            ],
            rejected_tools: &[],
        },
    ];

    for case in cases {
        let mut session = scope();
        session.session_id = case.session_id.into();
        let guard = bindings.bind_for_test(&auth, &session).await.unwrap();
        let tools = resolve(&session).unwrap().unwrap().tool_executor;
        let expected: BTreeSet<String> = case
            .expected_tools
            .iter()
            .map(|name| (*name).to_owned())
            .collect();
        let req = ToolSelectionRequest::default().with_session_id(case.session_id);

        let prompt_catalog = tools.prompt_tools(&req);
        assert_eq!(
            swarm_names_in(
                prompt_catalog
                    .active
                    .into_iter()
                    .chain(prompt_catalog.deferred)
                    .map(|entry| entry.name)
            ),
            expected
        );
        assert_eq!(
            swarm_names_in(
                tools
                    .get_tool_selection(&req)
                    .model_definitions()
                    .into_iter()
                    .map(|def| def.name)
            ),
            expected
        );
        assert_eq!(
            swarm_names_in(tools.get_tool_definitions().into_iter().map(|def| def.name)),
            expected
        );

        let context = tools
            .build_context(case.session_id.into(), "user-1".into(), None)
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
            expected
        );

        let before = control.requests.lock().unwrap().len();
        for (tool_name, args) in &case.allowed_calls {
            let call = tools
                .build_function_invocation("call-ok".into(), (*tool_name).into(), args.clone())
                .unwrap();
            let outcome = tools
                .execute_invocation_with_context(call, context.clone())
                .await
                .unwrap();
            assert!(matches!(outcome, ToolDispatchOutcome::Executed { .. }));
        }
        assert_eq!(
            control.requests.lock().unwrap().len(),
            before + case.allowed_calls.len()
        );

        for rejected in case.rejected_tools {
            assert!(tools
                .build_function_invocation("call-rej".into(), (*rejected).into(), json!({}))
                .is_err());
            let err = tools
                .execute_invocation_with_context(
                    ToolInvocation::function("call-rej", *rejected, json!({})),
                    context.clone(),
                )
                .await
                .unwrap_err();
            assert!(err.error().is_code(ErrorCode::PermissionDenied));
        }
        assert_eq!(
            control.requests.lock().unwrap().len(),
            before + case.allowed_calls.len()
        );
        drop(guard);
    }
}
