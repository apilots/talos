use super::*;

#[tokio::test]
async fn unconfirmed_maintenance_cleanup_marks_session_gate_and_persists_across_restart() {
    let h = build_contention_harness(None).await;
    h.execution.unconfirmed_clear.store(true, Ordering::SeqCst);
    h.clear_err(ErrorCode::RunCleanupUnconfirmed).await;
    h.start_err("blocked", ErrorCode::RunCleanupUnconfirmed)
        .await;
    assert_eq!(h.execution.stream_requests.lock().unwrap().len(), 0);
    h.clear_err(ErrorCode::RunCleanupUnconfirmed).await;

    let session = h
        .service
        .sessions()
        .load_record("s1")
        .await
        .unwrap()
        .unwrap();
    let scope = h
        .service
        .sessions()
        .build_agent_session_context(&session.binding())
        .await
        .unwrap();
    assert!(h
        .service
        .form_dream_memory(agent_protocol::DreamMemoryParams {
            session: scope.clone(),
            after_cursor: None,
            managed: false,
            acknowledge: false
        })
        .await
        .unwrap_err()
        .is_code(ErrorCode::RunCleanupUnconfirmed));

    let restarted_gate = SessionGate::new(h.gate_dir.clone());
    let new_turn = crate::turns::session_gate::RunAdmission::NewTurn;
    assert!(restarted_gate
        .reserve_turn_ingress(&AgentTurnRef::new("s1", "after-restart"), new_turn)
        .unwrap_err()
        .is_code(ErrorCode::RunCleanupUnconfirmed));
    assert!(restarted_gate
        .reserve_maintenance_ingress("s1")
        .unwrap_err()
        .is_code(ErrorCode::RunCleanupUnconfirmed));

    h.service.drain_execution_delivery().await;
}

// Replace all volatile Provider state and the OS owner. The Store, directory
// and Session ID stay fixed, and every idle gate read reloads the durable marker.
fn restart_maintenance_provider(h: &ContentionHarness) {
    restart_provider_with_kind(h, talos_types::AgentProviderKind::Kernel);
}

fn restart_provider_with_kind(h: &ContentionHarness, kind: talos_types::AgentProviderKind) {
    let harness = crate::turns::create_agent_harness(
        kind,
        None,
        RecordingProvider::new(h.execution.clone()),
        h.journal.clone(),
        Default::default(),
    );
    h.service
        .turns()
        .core
        .harnesses
        .as_ref()
        .unwrap()
        .replace([(talos_agent::ProviderInstanceKey::Shared(kind), harness)]);
    h.service.set_session_owner(SessionOwner::new(
        h.locks_dir.path(),
        SessionOwnerKind::Server,
    ));
    h.service
        .set_coordinator_id(uuid::Uuid::new_v4().to_string());
}

#[tokio::test]
async fn only_matching_clear_can_recover_after_restart_and_confirmed_provider_cleanup() {
    let h = build_contention_harness(None).await;
    h.execution.unconfirmed_clear.store(true, Ordering::SeqCst);
    h.clear_err(ErrorCode::RunCleanupUnconfirmed).await;
    restart_maintenance_provider(&h);
    let peer = SessionOwner::new(h.locks_dir.path(), SessionOwnerKind::Tui);
    let lease = peer.pin("s1").unwrap();
    h.clear_err(ErrorCode::SessionHeld).await;
    drop(lease);
    assert!(h
        .service
        .delete_session(&h.actor, "s1")
        .await
        .unwrap_err()
        .is_code(ErrorCode::RunCleanupUnconfirmed));
    h.clear_err(ErrorCode::RunCleanupUnconfirmed).await;
    h.start_err("failed retry", ErrorCode::RunCleanupUnconfirmed)
        .await;

    restart_maintenance_provider(&h);
    h.execution.unconfirmed_clear.store(false, Ordering::SeqCst);
    h.service.clear_session(&h.actor, "s1").await.unwrap();
    let scope = h.journal.session_scope("s1").await.unwrap().unwrap();
    let gate = SessionGate::new(h.gate_dir.clone());
    let state = gate.read(&scope).unwrap();
    assert!(state.handoff_ready);
    assert!(state.history_cursor.is_cleared_successor_of(0));
    let turn = h.start("recovered").await;
    h.wait_settled(&turn.turn_id).await;
    h.service.drain_execution_delivery().await;
}

#[tokio::test]
async fn retire_requires_its_own_retry_after_restart_and_cannot_use_store_only_fallback() {
    let h = build_contention_harness(None).await;
    h.execution.unconfirmed_clear.store(true, Ordering::SeqCst);
    assert!(h
        .service
        .delete_session(&h.actor, "s1")
        .await
        .unwrap_err()
        .is_code(ErrorCode::RunCleanupUnconfirmed));
    h.service
        .turns()
        .core
        .harnesses
        .as_ref()
        .unwrap()
        .replace([]);
    assert!(h.service.delete_session(&h.actor, "s1").await.is_err());
    assert!(!h.journal.is_retired("s1").await.unwrap());
    restart_maintenance_provider(&h);
    h.execution.unconfirmed_clear.store(false, Ordering::SeqCst);
    h.clear_err(ErrorCode::RunCleanupUnconfirmed).await;
    h.start_err("blocked", ErrorCode::RunCleanupUnconfirmed)
        .await;
    assert!(h.service.delete_session(&h.actor, "s1").await.unwrap());
    assert!(h.journal.is_retired("s1").await.unwrap());
    h.service.drain_execution_delivery().await;
}

#[tokio::test]
async fn start_and_patch_recover_pre_admission_crashes_under_the_same_home_lease() {
    let h = build_contention_harness(None).await;
    let record = h
        .service
        .sessions()
        .load_record("s1")
        .await
        .unwrap()
        .unwrap();
    let scope = h
        .service
        .sessions()
        .build_agent_session_context(&record.binding())
        .await
        .unwrap();
    let previous_owner = SessionOwner::new(h.locks_dir.path(), SessionOwnerKind::Tui);
    let crash = async |turn: &str, cursor: &talos_types::SessionHistoryCursor| {
        let lease = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(lease) = previous_owner.try_pin("s1").unwrap() {
                    break lease;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let gate = SessionGate::new(h.gate_dir.clone());
        let identity = AgentTurnRef::new("s1", turn);
        let mut reservation = gate
            .reserve(
                &scope,
                &identity,
                &uuid::Uuid::new_v4().to_string(),
                cursor,
                crate::turns::session_gate::RunAdmission::NewTurn,
            )
            .unwrap();
        reservation.consuming(&identity, 0).unwrap();
        drop(reservation);
        assert_eq!(gate.read(&scope).unwrap().active_turn, Some(identity));
        lease
    };
    let lease = crash("first-crash", &Default::default()).await;
    h.start_err("peer must not recover", ErrorCode::SessionHeld)
        .await;
    assert!(h.journal.session_scope("s1").await.unwrap().is_none());
    drop(lease);
    let started = h.start("recovered first admission").await;
    h.wait_settled(&started.turn_id).await;
    let saved = h.journal.session_scope("s1").await.unwrap().unwrap();
    let cursor = h
        .journal
        .execution_state(&saved)
        .await
        .unwrap()
        .unwrap()
        .history_cursor;
    assert_eq!(cursor.completed_turn_id.as_ref(), Some(&started.turn_id));
    let patch = async || {
        h.service
            .patch_session(
                &h.actor,
                "s1",
                SessionPatch {
                    conf: Some(talos_types::SessionConf {
                        user_permission_mode: Some(UserPermissionMode::AskForApproval),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .await
    };

    // The journal has a completed Turn but no new admission or pending delivery.
    let lease = crash("second-crash", &cursor).await;
    assert!(patch().await.unwrap_err().is_code(ErrorCode::SessionHeld));
    drop(lease);
    patch().await.unwrap();
    let reopened = SessionGate::new(h.gate_dir.clone()).read(&scope).unwrap();
    assert!(reopened.active_turn.is_none());
    assert_eq!(reopened.history_cursor, cursor);
    assert_eq!(h.execution.stream_requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn close_releases_only_the_idle_handle_and_preserves_history_for_resume() {
    let h = build_contention_harness(None).await;
    let close = async || h.service.close_session(&h.actor, "s1").await;
    close().await.unwrap();
    assert!(h.execution.opened_sessions.lock().unwrap().is_empty());

    let first = h.start("before close").await;
    h.wait_settled(&first.turn_id).await;
    let scope = h.journal.session_scope("s1").await.unwrap().unwrap();
    let history = async || {
        h.service
            .get_session_history(
                &h.actor,
                talos_types::SessionHistoryRequest {
                    session_id: "s1".into(),
                    passive: false,
                    cursor: None,
                    sort: None,
                    limit: None,
                },
            )
            .await
            .unwrap()
    };
    let before = history().await;
    assert_eq!(before.data.len(), 1);

    *h.execution.hold_running_turn.lock().unwrap() = true;
    let other = h
        .service
        .start_turn(
            &h.actor,
            SessionSource::http(),
            start_turn_request("s2", "still running"),
            None,
        )
        .await
        .unwrap();
    wait_for_stream_requests(&h.execution, 2).await;
    assert!(h
        .service
        .close_session(&h.actor, "s2")
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    assert!(h
        .service
        .close_session(&Actor::regular("another-user"), "s1")
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    assert!(h.execution.closed_sessions.lock().unwrap().is_empty());

    close().await.unwrap();
    close().await.unwrap();
    assert_eq!(*h.execution.closed_sessions.lock().unwrap(), ["s1"]);
    assert_eq!(*h.execution.opened_sessions.lock().unwrap(), ["s1", "s2"]);
    assert_eq!(h.journal.session_scope("s1").await.unwrap(), Some(scope));
    assert_eq!(history().await, before);
    assert!(h.journal.active_turn_state("s2").await.unwrap().is_some());
    *h.execution.hold_running_turn.lock().unwrap() = false;
    h.execution.finish_turn.notify_one();
    wait_turn_settled(&h.service, "s2", &other.turn_id).await;

    let next = h.start("after close").await;
    h.wait_settled(&next.turn_id).await;
    assert_eq!(
        *h.execution.opened_sessions.lock().unwrap(),
        ["s1", "s2", "s1"]
    );
    assert_eq!(history().await.data.len(), 2);
}

#[tokio::test]
async fn close_rejects_foreign_ownership_and_waiting_for_input() {
    let h = build_contention_harness(None).await;
    let peer = SessionOwner::new(h.locks_dir.path(), SessionOwnerKind::Tui);
    let lease = peer.pin("s1").unwrap();
    assert!(h
        .service
        .close_session(&h.actor, "s1")
        .await
        .unwrap_err()
        .is_code(ErrorCode::SessionHeld));
    drop(lease);

    start_waiting_turn(&h, "question", "call", "Continue?", 1).await;
    assert!(h
        .service
        .close_session(&h.actor, "s1")
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    assert!(h.execution.closed_sessions.lock().unwrap().is_empty());
}

#[tokio::test]
async fn failed_close_propagates_provider_error_and_retries_the_same_handle() {
    let h = build_contention_harness(None).await;
    let started = h.start("keep this handle").await;
    h.wait_settled(&started.turn_id).await;
    *h.execution.close_error.lock().unwrap() = Some(TalosError::new(
        ErrorCode::Conflict,
        "Provider still owns a pending prompt",
    ));
    let error = h.service.close_session(&h.actor, "s1").await.unwrap_err();
    assert!(error.is_code(ErrorCode::Conflict));
    assert!(h.execution.closed_sessions.lock().unwrap().is_empty());
    h.service.close_session(&h.actor, "s1").await.unwrap();
    assert_eq!(*h.execution.opened_sessions.lock().unwrap(), ["s1"]);
    assert_eq!(*h.execution.closed_sessions.lock().unwrap(), ["s1"]);
}

async fn disconnect_during_clear(h: &ContentionHarness) {
    h.execution.hold_clear.store(true, Ordering::SeqCst);
    let service = h.service.clone();
    let actor = h.actor.clone();
    let clear = tokio::spawn(async move { service.clear_session(&actor, "s1").await });
    tokio::time::timeout(Duration::from_secs(5), h.execution.clear_reached.notified())
        .await
        .unwrap();
    clear.abort();
    assert!(clear.await.unwrap_err().is_cancelled());
    assert!(h
        .service
        .execution_gate
        .for_key(talos_types::LOCAL_COMPUTER_ID)
        .try_write_owned()
        .is_ok());
    let peer = SessionOwner::new(h.locks_dir.path(), SessionOwnerKind::Tui);
    assert!(peer.try_pin("s1").unwrap().is_none());
    assert!(h.service.turns().session_gate().is_reserved("s1"));
}

#[tokio::test]
async fn disconnected_clear_drains_once_before_releasing_the_session() {
    let h = build_contention_harness(None).await;
    disconnect_during_clear(&h).await;
    let mut drain = std::pin::pin!(h.service.drain_execution_delivery());
    assert!(futures_util::poll!(&mut drain).is_pending());
    h.execution.clear_release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), drain)
        .await
        .unwrap();
    let peer = SessionOwner::new(h.locks_dir.path(), SessionOwnerKind::Tui);
    let _lease = peer.pin("s1").unwrap();
    assert!(!h.service.turns().session_gate().is_reserved("s1"));
    let scope = h.journal.session_scope("s1").await.unwrap().unwrap();
    let state = SessionGate::new(h.gate_dir.clone()).read(&scope).unwrap();
    assert!(state.handoff_ready);
    assert!(state.history_cursor.is_cleared_successor_of(0));
    assert_eq!(h.journal.history_generation(&scope).await.unwrap(), Some(1));
}

async fn release_provider_and_wait_for_lease(h: &ContentionHarness, peer: &SessionOwner) {
    h.execution.hold_clear.store(false, Ordering::SeqCst);
    h.execution.clear_release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(_lease) = peer.try_pin("s1").unwrap() {
                if !h.service.turns().session_gate().is_reserved("s1") {
                    break;
                }
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn disconnected_failed_clear_persists_the_retry_fence() {
    let h = build_contention_harness(None).await;
    h.execution.unconfirmed_clear.store(true, Ordering::SeqCst);
    disconnect_during_clear(&h).await;
    let peer = SessionOwner::new(h.locks_dir.path(), SessionOwnerKind::Tui);
    release_provider_and_wait_for_lease(&h, &peer).await;
    let gate = SessionGate::new(h.gate_dir.clone());
    assert!(gate
        .reserve_maintenance_ingress("s1")
        .unwrap_err()
        .is_code(ErrorCode::RunCleanupUnconfirmed));
    restart_maintenance_provider(&h);
    h.execution.unconfirmed_clear.store(false, Ordering::SeqCst);
    h.service.clear_session(&h.actor, "s1").await.unwrap();
    let scope = h.journal.session_scope("s1").await.unwrap().unwrap();
    assert!(gate
        .read(&scope)
        .unwrap()
        .history_cursor
        .is_cleared_successor_of(0));
    h.service.drain_execution_delivery().await;
}

#[tokio::test]
async fn timed_out_retirement_finishes_without_deleting_the_product_record() {
    let h = build_contention_harness(None).await;
    h.execution.hold_clear.store(true, Ordering::SeqCst);
    let service = h.service.clone();
    let actor = h.actor.clone();
    let delete = tokio::spawn(async move { service.delete_session(&actor, "s1").await });
    tokio::time::timeout(Duration::from_secs(5), h.execution.clear_reached.notified())
        .await
        .unwrap();
    let error = delete.await.unwrap().unwrap_err();
    assert!(h
        .service
        .execution_gate
        .for_key(talos_types::LOCAL_COMPUTER_ID)
        .try_write_owned()
        .is_ok());
    assert!(error.is_code(ErrorCode::ServiceUnavailable));
    let peer = SessionOwner::new(h.locks_dir.path(), SessionOwnerKind::Tui);
    assert!(peer.try_pin("s1").unwrap().is_none());
    assert!(h.service.turns().session_gate().is_reserved("s1"));
    assert!(!h.journal.is_retired("s1").await.unwrap());
    release_provider_and_wait_for_lease(&h, &peer).await;
    assert!(h.journal.is_retired("s1").await.unwrap());
    assert!(h
        .service
        .sessions()
        .load_binding("s1")
        .await
        .unwrap()
        .is_some());
    assert!(h.service.delete_session(&h.actor, "s1").await.unwrap());
    assert_eq!(*h.execution.closed_sessions.lock().unwrap(), ["s1"]);
    h.service.drain_execution_delivery().await;
}

async fn failed_native_reset(retire: bool) -> ContentionHarness {
    let kind = talos_types::AgentProviderKind::Codex;
    let h = build_contention_harness_for(None, kind).await;
    let pool = talos_store::test_fixtures::pool(&h.journal);
    sqlx::query("CREATE TRIGGER reject_native_reset BEFORE UPDATE OF generation ON sessions WHEN OLD.session_key='s1' AND NEW.generation<>OLD.generation BEGIN SELECT RAISE(FAIL,'unavailable'); END")
            .execute(pool).await.unwrap();
    if retire {
        h.service.delete_session(&h.actor, "s1").await.unwrap_err();
    } else {
        h.service.clear_session(&h.actor, "s1").await.unwrap_err();
    }
    assert_eq!(h.execution.opened_sessions.lock().unwrap().len(), 1);
    assert_eq!(
        h.execution.closed_sessions.lock().unwrap().len(),
        usize::from(retire)
    );
    sqlx::query("DROP TRIGGER reject_native_reset")
        .execute(pool)
        .await
        .unwrap();
    restart_provider_with_kind(&h, kind);
    h
}

#[tokio::test]
async fn native_maintenance_retries_a_failed_store_commit_without_reopening_the_provider() {
    for retire in [false, true] {
        let h = failed_native_reset(retire).await;
        let peer = SessionOwner::new(h.locks_dir.path(), SessionOwnerKind::Tui);
        let lease = peer.pin("s1").unwrap();
        h.clear_err(ErrorCode::SessionHeld).await;
        drop(lease);
        if retire {
            h.clear_err(ErrorCode::RunCleanupUnconfirmed).await;
            assert!(h.service.delete_session(&h.actor, "s1").await.unwrap());
            assert!(h.journal.is_retired("s1").await.unwrap());
        } else {
            assert!(h
                .service
                .delete_session(&h.actor, "s1")
                .await
                .unwrap_err()
                .is_code(ErrorCode::RunCleanupUnconfirmed));
            h.service
                .turns()
                .core
                .harnesses
                .as_ref()
                .unwrap()
                .replace([]);
            h.clear_err(ErrorCode::ProviderUnavailable).await;
            restart_provider_with_kind(&h, talos_types::AgentProviderKind::Codex);
            h.service.clear_session(&h.actor, "s1").await.unwrap();
            let scope = h.journal.session_scope("s1").await.unwrap().unwrap();
            let gate = SessionGate::new(h.gate_dir.clone());
            let state = gate.read(&scope).unwrap();
            assert!(state.history_cursor.is_cleared_successor_of(0));
            assert!(state.handoff_ready);
        }
        assert_eq!(h.execution.opened_sessions.lock().unwrap().len(), 1);
        assert_eq!(
            h.execution.closed_sessions.lock().unwrap().len(),
            usize::from(retire)
        );
        h.service.drain_execution_delivery().await;
    }
}

#[tokio::test]
async fn native_retire_proof_allows_store_only_recovery_at_the_original_or_retired_cursor() {
    enum Journal {
        Original,
        Retired,
        Cleared,
    }
    for state in [Journal::Original, Journal::Retired, Journal::Cleared] {
        let h = failed_native_reset(true).await;
        let binding = h
            .service
            .sessions()
            .load_binding("s1")
            .await
            .unwrap()
            .unwrap();
        let session = h
            .service
            .sessions()
            .build_agent_session_context(&binding)
            .await
            .unwrap();
        let session = h
            .service
            .turns()
            .core
            .validate_local_session(session, false)
            .unwrap();
        match state {
            Journal::Original => (),
            Journal::Retired => h.journal.retire(&session).await.unwrap(),
            Journal::Cleared => h.journal.clear(&session, 0).await.unwrap(),
        }
        h.service
            .turns()
            .core
            .harnesses
            .as_ref()
            .unwrap()
            .replace([]);
        let result = h.service.delete_session(&h.actor, "s1").await;
        if matches!(state, Journal::Cleared) {
            assert!(result.is_err());
            assert!(!h.journal.is_retired("s1").await.unwrap());
            assert!(
                !SessionGate::new(h.gate_dir.clone())
                    .read(&session)
                    .unwrap()
                    .handoff_ready
            );
        } else {
            assert!(result.unwrap());
            assert!(h.journal.is_retired("s1").await.unwrap());
        }
        assert_eq!(h.execution.opened_sessions.lock().unwrap().len(), 1);
        assert_eq!(h.execution.closed_sessions.lock().unwrap().len(), 1);
        h.service.drain_execution_delivery().await;
    }
}
