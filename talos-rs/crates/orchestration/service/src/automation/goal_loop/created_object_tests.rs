use super::*;

#[tokio::test]
async fn concurrent_same_prompt_model_creations_return_exact_loop_references() {
    let (service, store) = fixture().await;
    let input =
        crate::test_support::test_user_input("Set up repeated follow-ups for both deployments");
    let (identity, _) = admitted(&service, &store, None, input).await;
    let request = AutomationModelRequest {
        caller: caller(&store, &identity).await,
        call_id: "first-creation".into(),
        action: AutomationAction::Loop {
            action: LoopAction::Create {
                prompt: "The same prompt cannot identify a Loop".into(),
                schedule: LoopSchedule::FixedInterval { minutes: 5 },
            },
        },
    };
    let (first, second) = tokio::join!(
        service.automation_harness().model(request.clone()),
        service.automation_harness().model(AutomationModelRequest {
            call_id: "second-creation".into(),
            ..request
        }),
    );
    let first = first.unwrap();
    let second = second.unwrap();
    let Some(AutomationObjectRef::Loop { loop_id: first_id }) = first.created_object else {
        panic!("missing exact first Loop reference")
    };
    let Some(AutomationObjectRef::Loop { loop_id: second_id }) = second.created_object else {
        panic!("missing exact second Loop reference")
    };
    assert_ne!(first_id, second_id);
    assert!(first.snapshot.loops.iter().any(|task| task.id == first_id));
    assert!(second
        .snapshot
        .loops
        .iter()
        .any(|task| task.id == second_id));
    let listed = execute_as_alice(
        &service,
        AutomationAction::Loop {
            action: LoopAction::List {},
        },
    )
    .await;
    assert!(listed.created_object.is_none());
    assert_eq!(listed.snapshot.loops.len(), 2);
}

#[tokio::test]
async fn user_goal_creation_returns_exact_reference_even_when_progress_refreshes_snapshot() {
    let (service, _) = fixture().await;
    let result = execute_as_alice(
        &service,
        AutomationAction::Goal {
            action: GoalAction::Create {
                objective: "Complete the requested work".into(),
                token_budget: None,
            },
        },
    )
    .await;
    assert_eq!(
        result.created_object,
        Some(AutomationObjectRef::Goal {
            goal_id: result.snapshot.goal.unwrap().id
        })
    );
}

#[tokio::test]
async fn retried_model_creation_returns_original_object_not_a_new_same_prompt_loop() {
    let (service, store) = fixture().await;
    let input = service
        .automation_harness()
        .skill_input(
            "alice",
            AutomationMode::Loop,
            "Explicitly create a Loop".into(),
        )
        .await
        .unwrap();
    let (identity, _) = admitted(&service, &store, None, input).await;
    let request = AutomationModelRequest {
        caller: caller(&store, &identity).await,
        call_id: "one-creation-call".into(),
        action: AutomationAction::Loop {
            action: LoopAction::Create {
                prompt: "same prompt".into(),
                schedule: LoopSchedule::FixedInterval { minutes: 5 },
            },
        },
    };
    let first = service
        .automation_harness()
        .model(request.clone())
        .await
        .unwrap();
    let repeated = service
        .automation_harness()
        .model(request.clone())
        .await
        .unwrap();
    assert!(matches!(
        first.created_object,
        Some(AutomationObjectRef::Loop { .. })
    ));
    assert_eq!(repeated.created_object, first.created_object);
    assert_eq!(repeated.snapshot.loops.len(), 1);
    let second = service
        .automation_harness()
        .model(AutomationModelRequest {
            call_id: "another-creation-call".into(),
            ..request
        })
        .await
        .unwrap();
    assert_ne!(second.created_object, first.created_object);
    assert_eq!(second.snapshot.loops.len(), 2);
}
