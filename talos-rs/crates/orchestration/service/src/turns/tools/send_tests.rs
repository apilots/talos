use super::*;
use crate::test_support::service_fixture::{
    configured_test_config, create_session_params, request_source, test_application_with_execution,
    Actor, SessionStore, TestAgentExecution, TestAgentExecutionMode,
};
use crate::test_support::turn::TestExecutionPort;
use crate::turns::{ExecutionAttachment, LocalExecutionPort};
use talos_types::AgentCaller;

#[tokio::test]
async fn kernel_send_resolves_claimed_target_settings_and_rejects_foreign_sessions() {
    for namespace in ["alice", "anonymous"] {
        check_kernel_send(namespace).await;
    }
}

async fn check_kernel_send(namespace: &str) {
    let (service, product, journal) = test_application_with_execution(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        configured_test_config(),
    )
    .await;
    let alice = Actor::regular("alice");
    let template = service
        .create_session_record(
            &alice,
            create_session_params("template", request_source(), None),
        )
        .await
        .unwrap();
    let mut caller = None;
    for (id, owner, namespace) in [
        ("target", "alice", namespace),
        ("foreign", "bob", namespace),
        ("other-namespace", "alice", "other"),
        ("caller", "alice", namespace),
    ] {
        let mut record = template.clone();
        record.id = id.into();
        record.user_id = owner.into();
        product
            .insert_session_in_workspace(&record, namespace)
            .await
            .unwrap();
        let actor = Actor::regular(owner);
        let sent = service
            .send_session_message(
                &actor,
                SessionSendRequest {
                    client_request_id: format!("seed-{id}"),
                    session_id: id.into(),
                    input: SessionSendInput::Text {
                        text: "initial".into(),
                    },
                },
            )
            .await
            .unwrap();
        if id == "caller" {
            caller = Some(AgentCaller {
                session_id: id.into(),
                turn_id: sent.turn.turn_id,
                provider_kind: record.provider_kind,
                bound_agent_id: record.bound_agent_id,
            });
        } else {
            service
                .cancel_active_turn(&actor, id, &sent.turn.turn_id)
                .await
                .unwrap();
        }
    }
    let caller = caller.unwrap();
    let home = tempfile::tempdir().unwrap();
    let host: Arc<dyn LocalExecutionPort> = Arc::new(TestExecutionPort::new(home.path()));
    let attachment = ExecutionAttachment::default();
    attachment.attach_host(&host).unwrap();
    attachment.attach_turns(service.turns()).unwrap();
    let control = super::super::SessionToolControl {
        store: journal.clone(),
        attachment,
    };
    let request = |id: &str| SessionToolSendRequest {
        caller: caller.clone(),
        user_id: namespace.into(),
        call_id: format!("relay-{id}"),
        session_id: id.into(),
        input: SessionSendInput::Text {
            text: "follow up".into(),
        },
        policy: SessionToolSendPolicy::Allow,
        approval: None,
    };
    for id in ["foreign", "other-namespace"] {
        let denied = control.send_local(request(id)).await.unwrap_err();
        assert!(denied.is_code(ErrorCode::PermissionDenied), "{denied}");
        assert!(journal.active_turn_state(id).await.unwrap().is_none());
    }
    let result = control.send_local(request("target")).await.unwrap();
    assert_eq!(control.send_local(request("target")).await.unwrap(), result);
    let SessionToolSendResult::Sent(sent) = result else {
        panic!("expected direct admission")
    };
    let state = journal
        .primary_session_state("target", namespace)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(state.active_turn_id.as_ref(), Some(&sent.turn.turn_id));
    assert!(!state.binding.workspace.root.as_os_str().is_empty());
    let context = journal
        .session_send_context("target", state.generation)
        .await
        .unwrap();
    assert_eq!(context.session.workspace, state.binding.workspace);
    assert_eq!(Some(context.model_selection), template.conf.model_selection);
    service
        .cancel_active_turn(&alice, "target", &sent.turn.turn_id)
        .await
        .unwrap();
    service
        .cancel_active_turn(&alice, "caller", &caller.turn_id)
        .await
        .unwrap();
}
