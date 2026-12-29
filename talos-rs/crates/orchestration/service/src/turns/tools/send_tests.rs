use super::*;
use crate::test_support::service_fixture::{
    configured_test_config, create_session_params, request_source, test_application_with_execution,
    Actor, SessionStore, TestAgentExecution, TestAgentExecutionMode,
};
use crate::turns::ExecutionAttachment;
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
        ("member", "alice", namespace),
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
    let attachment = ExecutionAttachment::default();
    let _lifetime = attachment.attach_host().unwrap();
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
    crate::test_support::service_fixture::mark_private_member(&journal, "member").await;
    for id in ["foreign", "other-namespace", "member"] {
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
    let report_id = "msg_subagent_report_123";
    let mut report = crate::test_support::turn::input_params(&sent.turn, report_id);
    report.bound_agent_id = state.binding.bound_agent_id.clone();
    report.input = agent_protocol::completed_agent_user_input(
        &sent.turn.turn_id,
        report_id,
        crate::test_support::test_user_input("child progress"),
        1,
    )
    .unwrap();
    service
        .turns()
        .placement_harness(&state.binding)
        .unwrap()
        .submit_input(report)
        .await
        .unwrap()
        .permit
        .consume()
        .await
        .unwrap();
    service
        .cancel_active_turn(&alice, "target", &sent.turn.turn_id)
        .await
        .unwrap();
    // The report depends on the caller's input, so forwarding it must inherit
    // the entire source turn's lineage and reject a loop back to the caller.
    let forward = |target: &str| {
        PreparedSend::prepare(
            &journal,
            namespace.into(),
            SessionSendRequest {
                client_request_id: format!("forward-{target}"),
                session_id: target.into(),
                input: SessionSendInput::Forward {
                    turn: sent.turn.clone(),
                    message_id: report_id.into(),
                },
            },
            None,
        )
    };
    let forwarded = forward("fresh").await.unwrap();
    assert_eq!(forwarded.origin.history.author, SessionMessageAuthor::Agent);
    assert_eq!(forwarded.origin.hops, 3);
    assert!(forwarded.origin.visited.contains(&"caller".to_owned()));
    assert!(
        matches!(forward("caller").await, Err(error) if error.is_code(ErrorCode::PermissionDenied))
    );
    service
        .cancel_active_turn(&alice, "caller", &caller.turn_id)
        .await
        .unwrap();
}
