use super::*;

#[tokio::test]
async fn timeline_recovery_does_not_settle_this_process_admission() {
    let reached = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let (service, _) = test_application_mode(TestAgentExecutionMode::AdmissionBlocked {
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

    let active_before = service
        .get_active_turn(&actor, session_id)
        .await
        .unwrap()
        .active_turn
        .expect("the Worker admission remains active while delivery is blocked");
    assert_eq!(recovered.active_turn, Some(active_before.active_turn));
    assert!(recovered.replay.events.iter().all(|event| !matches!(
        event.event.agent_event().unwrap().payload,
        CanonicalAgentEventPayload::TurnFailed(_)
    )));

    release.notify_one();
    start.await.unwrap().unwrap();
}

#[tokio::test]
async fn unavailable_worker_cannot_serve_projected_timeline_or_active_turn() {
    // Make the actual timeline API unavailable as well as the execution state RPC.
    let config = configured_test_config();
    let worker = crate::worker::manager::Manager::new(
        Arc::new(std::sync::RwLock::new(config.clone())),
        None,
    );
    let (service, store) = test_application_with_environment(
        TestAgentExecution::fixture(TestAgentExecutionMode::WorkerStateUnavailable),
        Arc::new(TestAgentCoordinator {}),
        config,
        Some(Arc::new(worker)),
    )
    .await;
    let id = "offline-history";
    let binding = crate::test_support::test_session_record(id);
    let actor = Actor::regular(&binding.user_id);
    store.insert_session_record(&binding).await.unwrap();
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

#[tokio::test]
async fn concurrent_snapshots_do_not_wait_for_execution_reconciliation() {
    let (service, _) = test_application_mode(TestAgentExecutionMode::WorkerStateBlocked).await;
    let actor = Actor::regular("member-user");
    let id = "concurrent-snapshots";
    service.create_http_session(&actor, id).await.unwrap();
    let (info, active, history) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::try_join!(
            service.get_session(&actor, id),
            service.get_active_turn(&actor, id),
            service.get_session_history(
                &actor,
                talos_types::SessionHistoryRequest {
                    passive: false,
                    session_id: id.into(),
                    cursor: None,
                    limit: None,
                    sort: None,
                }
            ),
        )
    })
    .await
    .expect("snapshot reads must not start delivery")
    .unwrap();
    assert_eq!(info.id, id);
    assert!(active.active_turn.is_none());
    assert!(history.data.is_empty());
}
