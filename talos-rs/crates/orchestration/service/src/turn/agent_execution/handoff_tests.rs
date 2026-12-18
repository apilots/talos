use super::*;

#[tokio::test]
async fn matching_waiting_action_waits_for_writer_release_and_skips_later_segments() {
    let (service, ..) = crate::turn::tests::test_service(Default::default()).await;
    let driver = &service.execution;
    let identity = AgentTurnRef::new("s1", "turn");
    let stream = |admitted_through| ActiveTimelineStream {
        identity: identity.clone(),
        admitted_through,
        session: agent_protocol::AgentSessionContext::from_saved_ids(
            "agent".into(),
            "s1".into(),
            "workspace".into(),
            "alice".into(),
        ),
        input_tx: mpsc::channel(1).0,
        terminal_commit_tx: watch::channel(false).0,
    };
    driver.begin_admission(identity.clone()).await.unwrap();
    driver.promote_admission(stream(2)).unwrap();
    let handoff = driver.wait_for_action_handoff(&identity, 5);
    tokio::pin!(handoff);
    assert!(futures_util::poll!(handoff.as_mut()).is_pending());
    assert!(driver
        .begin_admission(identity.clone())
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    driver.remove_live_execution(&identity);
    assert!(futures_util::poll!(handoff.as_mut()).is_ready());

    driver.begin_admission(identity.clone()).await.unwrap();
    driver.promote_admission(stream(6)).unwrap();
    assert!(futures_util::poll!(Box::pin(driver.wait_for_action_handoff(&identity, 5))).is_ready());
    assert!(driver.has_active_turn(&identity));
}
