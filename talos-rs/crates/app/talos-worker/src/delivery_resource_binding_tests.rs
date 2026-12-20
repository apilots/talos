use super::*;
use crate::execution_history::tests::scope;
use crate::rpc_host::tests::UnusedFiles;
use std::sync::atomic::{AtomicUsize, Ordering};
use talos_tools::{AgentControl, AutomationControl};

struct PanicControls;
impl AgentControl for PanicControls {
    fn spawn(
        &self,
        _: talos_types::SpawnSubagentRequest,
    ) -> talos_tools::AgentControlFuture<'_, talos_types::SubagentSpawnResult> {
        panic!("global agent control must not be reachable during delivery");
    }
    fn send_message(
        &self,
        _: talos_types::SendSubagentMessageRequest,
    ) -> talos_tools::AgentControlFuture<'_, talos_types::SendMessageResult> {
        panic!("global agent control must not be reachable during delivery");
    }
    fn wait(
        &self,
        _: talos_types::WaitSubagentRequest,
    ) -> talos_tools::AgentControlFuture<'_, talos_types::SubagentSnapshot> {
        panic!("global agent control must not be reachable during delivery");
    }
    fn interrupt(
        &self,
        _: talos_types::InterruptSubagentRequest,
    ) -> talos_tools::AgentControlFuture<'_, talos_types::SubagentSnapshot> {
        panic!("global agent control must not be reachable during delivery");
    }
    fn follow_up(
        &self,
        _: talos_types::FollowUpSubagentRequest,
    ) -> talos_tools::AgentControlFuture<'_, talos_types::SubagentSnapshot> {
        panic!("global agent control must not be reachable during delivery");
    }
    fn list(
        &self,
        _: talos_types::ListSubagentsRequest,
    ) -> talos_tools::AgentControlFuture<'_, talos_types::AgentTreeSnapshot> {
        panic!("global agent control must not be reachable during delivery");
    }
}
impl AutomationControl for PanicControls {
    fn execute(
        &self,
        _: talos_types::AutomationModelRequest,
    ) -> talos_tools::AutomationControlFuture<'_> {
        panic!("global automation control must not be reachable during delivery");
    }
}

#[tokio::test]
async fn local_delivery_binding_skips_resolvers_validates_context_and_denies_product_capabilities()
{
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(
        talos_agent_store::WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
            .await
            .unwrap(),
    );
    let context = scope();
    let bindings = ResourceBindings::new(Arc::new(
        crate::execution_history::WorkerExecutionHistory(store),
    ));
    let resolver_calls = Arc::new(AtomicUsize::new(0));
    bindings.set_local_resolver_for_test(Arc::new({
        let resolver_calls = resolver_calls.clone();
        move |_| {
            resolver_calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Err(TalosError::authorization_denied()) })
        }
    }));

    let registry = Arc::new(talos_tools::ToolRegistry::default());
    registry.set_image_store(Arc::new(UnusedFiles));
    registry.set_agent_control(Arc::new(PanicControls));
    registry.set_automation_control(Arc::new(PanicControls));
    let resolve = bindings.resolver(registry);

    let auth = NodeAuth {
        node_id: "embedded".into(),
        token: "tok".into(),
    };
    let mut wrong_context = context.clone();
    wrong_context.workspace.user_id = "other-user".into();
    assert!(bindings
        .bind_local_delivery(&auth, &wrong_context, &context)
        .err()
        .unwrap()
        .is_code(ErrorCode::PermissionDenied));
    assert_eq!(resolver_calls.load(Ordering::SeqCst), 0);

    let guard = bindings
        .bind_local_delivery(&auth, &context, &context)
        .unwrap();
    assert_eq!(resolver_calls.load(Ordering::SeqCst), 0);

    // Exclusive guard prevents concurrent invocation on the same (agent_id, session_id).
    assert!(bindings
        .bind_local_delivery(&auth, &context, &context)
        .err()
        .unwrap()
        .is_code(ErrorCode::Conflict));

    let resources = resolve(&context).unwrap();
    // Empty attachment slice succeeds for text-only Kernel deliveries without product callback.
    assert!(resources
        .attachment_reader
        .read(
            &agent_protocol::TurnFileScope {
                owner_user_id: context.workspace.user_id.clone(),
                project_id: None,
            },
            &[],
        )
        .await
        .unwrap()
        .is_empty());
    // Non-empty attachment read is denied.
    assert!(resources
        .attachment_reader
        .read(
            &agent_protocol::TurnFileScope {
                owner_user_id: context.workspace.user_id.clone(),
                project_id: None,
            },
            &["file-1".into()],
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ServiceUnavailable));

    // ToolImageStore operations are denied (never falling back to global/unscoped registry).
    let images = resources.tool_executor.image_store().unwrap();
    assert!(images
        .save("alice", vec![])
        .await
        .unwrap_err()
        .is_code(ErrorCode::ServiceUnavailable));
    assert!(images
        .save_files("alice", vec![])
        .await
        .unwrap_err()
        .is_code(ErrorCode::ServiceUnavailable));
    assert!(images
        .read("alice", &["img-1".into()])
        .await
        .unwrap_err()
        .is_code(ErrorCode::ServiceUnavailable));

    // ToolContext overwrites global registry controls and denies agent/automation controls.
    let tool_ctx = resources.tool_executor.build_context(
        context.session_id.clone(),
        context.workspace.user_id.clone(),
        None,
    );
    assert!(tool_ctx
        .image_store()
        .unwrap()
        .read("alice", &[])
        .await
        .unwrap_err()
        .is_code(ErrorCode::ServiceUnavailable));
    assert!(tool_ctx
        .agent_control()
        .unwrap()
        .list(talos_types::ListSubagentsRequest {
            caller: talos_types::AgentCaller {
                session_id: context.session_id.clone(),
                turn_id: "t-1".into(),
                agent_id: context.agent_id.clone(),
            },
        })
        .await
        .unwrap_err()
        .is_code(ErrorCode::ServiceUnavailable));
    assert!(tool_ctx
        .automation_control()
        .unwrap()
        .execute(talos_types::AutomationModelRequest {
            caller: talos_types::AgentCaller {
                session_id: context.session_id.clone(),
                turn_id: "t-1".into(),
                agent_id: context.agent_id.clone(),
            },
            call_id: "call-1".into(),
            action: talos_types::AutomationAction::Goal {
                action: talos_types::GoalAction::Read {},
            },
        })
        .await
        .unwrap_err()
        .is_code(ErrorCode::ServiceUnavailable));

    drop(guard);
    assert!(matches!(resolve(&context),Err(e) if e.is_code(ErrorCode::PermissionDenied)));
    assert_eq!(resolver_calls.load(Ordering::SeqCst), 0);
}
