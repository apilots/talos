use super::*;
use crate::server::automation::*;
use talos_types::{AutomationAction, AutomationRequest, GoalAction, LoopAction, LoopWakeDecision};

#[tokio::test]
async fn automation_http_uses_shared_commands_and_original_error_contract() {
    let state = test_state(false).await;
    let resolved = resolve_automation_command_handler(
        State(state.clone()),
        test_actor(),
        Json(talos_types::AutomationCommandResolveRequest {
            text: "/loop 5m check CI".into(),
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        expect_success(resolved.0).command,
        talos_types::resolve_automation_command("/loop 5m check CI").unwrap()
    );
    let raw_prompt = resolve_automation_command_handler(
        State(state.clone()),
        test_actor(),
        Json(talos_types::AutomationCommandResolveRequest {
            text: "/loop 0m check CI".into(),
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        expect_success(raw_prompt.0).command,
        Some(talos_types::AutomationCommand::Activate {
            mode: talos_types::AutomationMode::Loop,
            prompt: "0m check CI".into(),
        })
    );
    let invalid = resolve_automation_command_handler(
        State(state),
        test_actor(),
        Json(talos_types::AutomationCommandResolveRequest {
            text: "/loop stop".into(),
        }),
    )
    .await
    .unwrap_err()
    .into_response();
    let value: Value = response_json(invalid).await;
    assert_eq!(value["status"], "error");
    assert_eq!(value["error"]["code"], "invalidRequest");
}

#[tokio::test]
async fn automation_http_cannot_supply_model_completion_or_wake_decisions() {
    let (state, store) = state_with_store(Default::default()).await;
    state
        .app
        .install_session_automation(store.automation_store())
        .unwrap();
    for action in [
        AutomationAction::Goal {
            action: GoalAction::Complete {
                goal_id: "g1".into(),
                objective_revision: 1,
                evidence: "forged".into(),
            },
        },
        AutomationAction::Loop {
            action: LoopAction::Decide {
                loop_id: "l1".into(),
                config_revision: 1,
                decision: LoopWakeDecision::Continue {
                    delay_minutes: 1,
                    reason: "forged".into(),
                },
            },
        },
    ] {
        let response = execute_automation_handler(
            State(state.clone()),
            test_actor(),
            Json(AutomationRequest {
                session_id: "mock-session".into(),
                action,
            }),
        )
        .await
        .unwrap_err()
        .into_response();
        let value: Value = response_json(response).await;
        assert_eq!(value["error"]["code"], "invalidRequest");
    }
    let snapshot = session_automation_handler(
        State(state.clone()),
        test_actor(),
        Json(talos_types::SessionAutomationReadRequest {
            session_id: "mock-session".into(),
        }),
    )
    .await
    .unwrap();
    assert!(expect_success(snapshot.0).goal.is_none());
    let missing = session_automation_handler(
        State(state),
        test_actor(),
        Json(talos_types::SessionAutomationReadRequest {
            session_id: "not-owned".into(),
        }),
    )
    .await
    .unwrap_err()
    .into_response();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn automation_rest_app_request_and_watch_respect_the_routed_computer() {
    let (state, store) = state_with_store(Default::default()).await;
    state
        .app
        .install_session_automation(store.automation_store())
        .unwrap();
    let router = test_router(state).layer(axum::Extension(crate::SelectedComputer {
        computer_id: "unrelated".into(),
        requested_alias: None,
    }));
    let params = serde_json::json!({"sessionId": "mock-session"});
    for (path, body) in [
        ("/v1/automation/read", params.clone()),
        (
            "/v1/app/request",
            serde_json::json!({"method":"automation/read","params":params}),
        ),
    ] {
        let response = router
            .clone()
            .oneshot(
                Request::post(path)
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
    let watch = get_response(router, "/v1/sessions/mock-session/events").await;
    assert_eq!(watch.status(), StatusCode::NOT_FOUND);
}
