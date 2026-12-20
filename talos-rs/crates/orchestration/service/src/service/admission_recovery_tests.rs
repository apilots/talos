use super::*;

#[tokio::test]
async fn timeline_recovery_does_not_settle_this_process_admission() {
    let reached = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let (service, store) = test_application_mode(TestAgentExecutionMode::AdmissionBlocked {
        reached: reached.clone(),
        release: release.clone(),
    })
    .await;
    let service = Arc::new(service);
    let actor = Actor::regular("member-user");
    let session_id = "session-admission-recovery";
    let start_service = service.clone();
    let start_actor = actor.clone();
    let start = tokio::spawn(async move {
        start_service
            .start_turn(
                &start_actor,
                request_source(),
                start_turn_request(session_id, "hello"),
                None,
            )
            .await
    });
    reached.notified().await;

    let recovered = service
        .recover_timeline(
            &actor,
            talos_types::RecoverTimelineRequest {
                session_id: session_id.to_string(),
                after_event_id: None,
                replay_limit: Some(32),
            },
        )
        .await
        .expect("recovery should reuse the live admission owner");

    let active_before = store
        .get_agent_active_turn(session_id)
        .await
        .unwrap()
        .expect("recovery must project the Worker admission while delivery remains blocked");
    assert_eq!(
        recovered.active_turn,
        Some(crate::timeline::mapping::map_timeline_active_turn(
            active_before
        ))
    );
    assert!(recovered.replay.events.iter().all(|event| !matches!(
        event.event.agent_event().unwrap().payload,
        CanonicalAgentEventPayload::TurnFailed(_)
    )));

    release.notify_one();
    start.await.unwrap().unwrap();
}

#[tokio::test]
async fn unavailable_worker_cannot_serve_projected_timeline_or_active_turn() {
    let (service, _) = test_application_mode(TestAgentExecutionMode::WorkerStateUnavailable).await;
    let actor = Actor::regular("member-user");
    let id = "offline-history";
    service.create_http_session(&actor, id).await.unwrap();
    let error = service.get_active_turn(&actor, id).await.unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::ServiceUnavailable));
    let error = service
        .recover_timeline(
            &actor,
            talos_types::RecoverTimelineRequest {
                session_id: id.into(),
                after_event_id: None,
                replay_limit: Some(32),
            },
        )
        .await
        .unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::ServiceUnavailable));
}
