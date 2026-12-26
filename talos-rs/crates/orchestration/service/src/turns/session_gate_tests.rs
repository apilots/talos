use super::*;
use std::sync::Arc;
use talos_error::SessionOwnerKind;
use talos_run_control::SessionOwner;
use tokio::sync::Notify;

fn context() -> AgentSessionContext {
    AgentSessionContext {
        definition: None,
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: None,
        session_id: "session".into(),
        workspace: talos_config::EffectiveWorkspace {
            workspace_id: "pc".into(),
            user_id: "user".into(),
            root: "/execution/files".into(),
        },
    }
}

fn terminal(identity: &AgentTurnRef) -> SessionHistoryCursor {
    SessionHistoryCursor {
        history_generation: 0,
        completed_turn_id: Some(identity.turn_id.clone()),
        completed_event_sequence: 5,
    }
}

#[test]
fn every_ingress_shares_the_same_session_reservation() {
    let home = tempfile::tempdir().unwrap();
    let gate = SessionGate::new(home.path().join("gate"));
    let manager = uuid::Uuid::new_v4().to_string();
    let scope = context();
    let identity = AgentTurnRef::new("session", "turn");
    let fork = gate.fork_target(&scope, &manager).unwrap();
    assert!(gate
        .reserve(
            &scope,
            &identity,
            &manager,
            &Default::default(),
            RunAdmission::NewTurn
        )
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    drop(fork);
    assert!(gate.read(&scope).unwrap().coordinator_id.is_none());
    let _reserved = gate
        .reserve(
            &scope,
            &identity,
            &manager,
            &Default::default(),
            RunAdmission::NewTurn,
        )
        .unwrap();
    assert!(gate
        .reserve(
            &scope,
            &identity,
            &manager,
            &Default::default(),
            RunAdmission::NewTurn
        )
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
}

#[test]
fn manager_transfer_requires_execution_terminal_settlement_and_idle_marker() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("gate");
    let gate = SessionGate::new(root.clone());
    let a = uuid::Uuid::new_v4().to_string();
    let b = uuid::Uuid::new_v4().to_string();
    let scope = context();
    let identity = AgentTurnRef::new("session", "first");
    let mut reservation = gate
        .reserve(
            &scope,
            &identity,
            &a,
            &Default::default(),
            RunAdmission::NewTurn,
        )
        .unwrap();
    reservation.consuming(&identity).unwrap();
    gate.cleaned(&identity).unwrap();
    drop(reservation);
    let restarted = SessionGate::new(root.clone());
    let active = restarted.active_sessions().unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].session_id, scope.session_id);
    assert_eq!(Binding::from(&active[0]), Binding::from(&scope));
    assert!(restarted
        .reserve_configuration()
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    let next = AgentTurnRef::new("session", "next");
    assert!(gate
        .reserve(
            &scope,
            &next,
            &b,
            &Default::default(),
            RunAdmission::NewTurn
        )
        .is_err());
    gate.settled(&scope, &identity, terminal(&identity))
        .unwrap();
    let reopened = SessionGate::new(root);
    assert!(reopened.read(&scope).unwrap().handoff_ready);
    assert!(reopened.active_sessions().unwrap().is_empty());
    assert!(reopened
        .reserve(
            &scope,
            &next,
            &b,
            &terminal(&identity),
            RunAdmission::NewTurn
        )
        .is_ok());
}

#[test]
fn rejected_admission_restores_idle_without_releasing_another_reservation() {
    let home = tempfile::tempdir().unwrap();
    let gate = SessionGate::new(home.path().join("gate"));
    let manager = uuid::Uuid::new_v4().to_string();
    let scope = context();
    let identity = AgentTurnRef::new("session", "turn");
    let reserve = || {
        gate.reserve(
            &scope,
            &identity,
            &manager,
            &Default::default(),
            RunAdmission::NewTurn,
        )
        .unwrap()
    };
    drop(reserve());
    assert!(gate.read(&scope).unwrap().active_turn.is_none());

    let mut reservation = reserve();
    reservation.consuming(&identity).unwrap();
    reservation.rollback();
    assert!(gate.reserve_configuration().is_ok());
    assert!(gate.read(&scope).unwrap().active_turn.is_none());
}

#[test]
fn generation_reset_is_idempotent_and_rejects_old_terminal_facts() {
    let home = tempfile::tempdir().unwrap();
    let gate = SessionGate::new(home.path().join("gate"));
    let manager = uuid::Uuid::new_v4().to_string();
    let scope = context();
    let identity = AgentTurnRef::new("session", "turn");
    let mut reservation = gate
        .reserve(
            &scope,
            &identity,
            &manager,
            &Default::default(),
            RunAdmission::NewTurn,
        )
        .unwrap();
    reservation.consuming(&identity).unwrap();
    gate.cleaned(&identity).unwrap();
    drop(reservation);
    gate.settled(&scope, &identity, terminal(&identity))
        .unwrap();
    let cleared = SessionHistoryCursor {
        history_generation: 1,
        ..Default::default()
    };
    gate.reset_cursor(&scope, cleared.clone(), None).unwrap();
    gate.reset_cursor(&scope, cleared, None).unwrap();
    assert!(gate
        .settled(&scope, &identity, terminal(&identity))
        .is_err());
}

#[test]
fn context_binding_and_configuration_exclusion_are_shared() {
    let home = tempfile::tempdir().unwrap();
    let gate = SessionGate::new(home.path().join("gate"));
    let manager = uuid::Uuid::new_v4().to_string();
    let scope = context();
    let identity = AgentTurnRef::new("session", "turn");
    let reservation = gate
        .reserve(
            &scope,
            &identity,
            &manager,
            &Default::default(),
            RunAdmission::NewTurn,
        )
        .unwrap();
    assert!(gate.reserve_configuration().is_err());
    drop(reservation);
    let configuration = gate.reserve_configuration().unwrap();
    assert!(gate
        .reserve(
            &scope,
            &identity,
            &manager,
            &Default::default(),
            RunAdmission::NewTurn
        )
        .is_err());
    drop(configuration);
}

#[tokio::test]
async fn ingress_and_maintenance_share_gate_and_enforce_token_fenced_release() {
    let home = tempfile::tempdir().unwrap();
    let gate = SessionGate::new(home.path().join("gate"));
    let manager = uuid::Uuid::new_v4().to_string();
    let scope = context();
    let first = AgentTurnRef::new("session", "turn-1");
    let second = AgentTurnRef::new("session", "turn-2");

    let mut ingress = gate
        .reserve_turn_ingress(&first, RunAdmission::NewTurn)
        .unwrap();
    let first_token = ingress.token();
    assert!(!gate.read(&scope).unwrap().handoff_ready);
    assert!(gate
        .reserve_turn_ingress(&second, RunAdmission::NewTurn)
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    assert!(gate
        .reserve_maintenance_ingress("session")
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    // Direct execution reservation without matching turn token is rejected.
    assert!(gate
        .reserve(
            &scope,
            &first,
            &manager,
            &Default::default(),
            RunAdmission::NewTurn,
        )
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    assert!(!ingress.try_release_with_token(first_token + 999));
    assert!(gate.is_reserved("session"));

    // Owner token upgrades into execution reservation, then hands off cleanly.
    let mut execution = with_turn_token(first_token, async {
        gate.reserve(
            &scope,
            &first,
            &manager,
            &Default::default(),
            RunAdmission::NewTurn,
        )
    })
    .await
    .unwrap();
    execution.consuming(&first).unwrap();
    ingress.release_if_handed_off();
    assert!(gate.is_reserved("session"));

    // A stale ingress token cannot clear the newer execution reservation.
    assert!(!ingress.try_release_with_token(first_token));
    assert!(gate
        .reserve_turn_ingress(&second, RunAdmission::NewTurn)
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));

    gate.cleaned(&first).unwrap();
    gate.settled(&scope, &first, terminal(&first)).unwrap();
    drop(execution);
    assert!(gate.read(&scope).unwrap().handoff_ready);

    let mut maint = gate.reserve_maintenance_ingress("session").unwrap();
    let maint_token = maint.token();
    assert!(gate
        .reserve_turn_ingress(&second, RunAdmission::NewTurn)
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    assert!(gate
        .maintenance(&scope, &manager, &terminal(&first))
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    let maint_exec = with_maintenance_token(maint_token, async {
        gate.maintenance(&scope, &manager, &terminal(&first))
    })
    .await
    .unwrap();
    assert!(!maint.try_release_with_token(maint_token + 1));
    drop(maint_exec);
    drop(maint);
    assert!(gate.read(&scope).unwrap().handoff_ready);
}

#[tokio::test]
async fn dropped_and_uncleaned_gate_states_recover_on_restart_and_second_process_owner_excludes() {
    let home = tempfile::tempdir().unwrap();
    let gate_dir = home.path().join("gate");
    let locks_dir = home.path().join("locks");
    let gate = SessionGate::new(gate_dir.clone());
    let manager = uuid::Uuid::new_v4().to_string();
    let scope = context();
    let first = AgentTurnRef::new("session", "turn-1");
    let second = AgentTurnRef::new("session", "turn-2");

    // Dropped ingress releases immediately without touching markers.
    let dropped_ingress = gate
        .reserve_turn_ingress(&first, RunAdmission::NewTurn)
        .unwrap();
    drop(dropped_ingress);
    assert!(!gate.is_reserved("session"));
    assert!(gate.read(&scope).unwrap().handoff_ready);

    // Uncleaned execution leaves RunCleanupUnconfirmed across restart until reconciled.
    let mut execution = gate
        .reserve(
            &scope,
            &first,
            &manager,
            &Default::default(),
            RunAdmission::NewTurn,
        )
        .unwrap();
    execution.consuming(&first).unwrap();
    // Simulate process crash (drop in-memory reservation without cleaned/settled).
    drop(gate);
    std::mem::forget(execution);

    let restarted = SessionGate::new(gate_dir);
    assert!(restarted
        .reserve_turn_ingress(&second, RunAdmission::NewTurn)
        .unwrap_err()
        .is_code(ErrorCode::RunCleanupUnconfirmed));
    assert!(restarted
        .reserve_maintenance_ingress("session")
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));

    // Second-process SessionOwner exclusion coordinated with deterministic barriers.
    let process_a = SessionOwner::new(&locks_dir, SessionOwnerKind::Server);
    let process_b = SessionOwner::new(&locks_dir, SessionOwnerKind::Tui);
    let lease_a = process_a.pin("session").unwrap();
    lease_a.retain_turn(&first.turn_id);
    drop(lease_a);

    let observed = restarted.read(&scope).unwrap();
    // While process A still holds the turn, process B is excluded by OS flock.
    let barrier_entered = Arc::new(Notify::new());
    let barrier_release = Arc::new(Notify::new());
    let waiter = tokio::spawn({
        let process_b = process_b.clone();
        let entered = barrier_entered.clone();
        let release = barrier_release.clone();
        async move {
            assert!(process_b
                .pin("session")
                .err()
                .unwrap()
                .is_code(ErrorCode::SessionHeld));
            entered.notify_one();
            release.notified().await;
            process_b.pin("session").unwrap()
        }
    });
    barrier_entered.notified().await;
    process_a.release_turn(&first);
    barrier_release.notify_one();
    let _lease_b = waiter.await.unwrap();

    // Now process B reconciles the orphan marker with a committed terminal cursor.
    restarted
        .reconcile_idle_journal(&scope, &observed, &terminal(&first), &process_b)
        .unwrap();
    assert!(restarted.read(&scope).unwrap().handoff_ready);
    assert!(restarted
        .reserve_turn_ingress(&second, RunAdmission::NewTurn)
        .is_ok());
}

#[test]
fn native_and_unidentified_cleanup_stay_fenced_after_restart_and_late_callbacks() {
    for (kind, operation) in [
        (AgentProviderKind::Codex, Some(SessionMaintenance::Clear)),
        (AgentProviderKind::Claude, Some(SessionMaintenance::Retire)),
        (AgentProviderKind::Kernel, Some(SessionMaintenance::Close)),
        (AgentProviderKind::Kernel, None),
    ] {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("gate");
        let mut scope = context();
        scope.provider_kind = kind;
        let identity = AgentTurnRef::new(&scope.session_id, "prior-turn");
        let cursor = terminal(&identity);
        let manager = uuid::Uuid::new_v4().to_string();
        let gate = SessionGate::new(path.clone());
        let reservation = gate.maintenance(&scope, &manager, &cursor).unwrap();
        if let Some(operation) = operation {
            reservation.record_cleanup_failure(operation).unwrap();
        } else {
            gate.mark_maintenance_cleanup_unconfirmed(&scope.session_id)
                .unwrap();
        }
        drop(reservation);
        drop(gate);
        let peer = SessionOwner::new(home.path(), SessionOwnerKind::Tui);
        let _lease = peer.pin(&scope.session_id).unwrap();
        let gate = SessionGate::new(path);
        let observed = gate.read(&scope).unwrap();
        gate.reconcile_idle_journal(&scope, &observed, &Default::default(), &peer)
            .unwrap();
        assert!(gate.settled(&scope, &identity, cursor.clone()).is_err());
        assert!(gate.cleaned(&identity).is_err());
        for retry in [
            SessionMaintenance::Clear,
            SessionMaintenance::Retire,
            SessionMaintenance::Close,
        ] {
            assert!(gate
                .reserve_maintenance_with_token(
                    &scope.session_id,
                    gate.next_operation_token(),
                    Some(retry)
                )
                .unwrap_err()
                .is_code(ErrorCode::RunCleanupUnconfirmed));
        }
        let blocked = gate.read(&scope).unwrap();
        assert_eq!(blocked.history_cursor, cursor);
        assert!(!blocked.handoff_ready);
    }
}

#[tokio::test]
async fn native_cleanup_receipts_bind_the_exact_call_and_survive_owner_restart() {
    use crate::test_support::harness::{bind_harness_for_test, open_journal};
    use crate::test_support::recording_provider::{RecordingAgentExecution, RecordingProvider};
    use std::time::Duration;

    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("gate");
    let journal = open_journal(home.path()).await;
    let mut scope = context();
    scope.provider_kind = AgentProviderKind::Codex;
    let execution = Arc::new(RecordingAgentExecution::default());
    execution.hold_clear.store(true, Ordering::SeqCst);
    let harness = bind_harness_for_test(
        scope.provider_kind,
        None,
        RecordingProvider::new(execution.clone()),
        journal.clone(),
    );
    let owner = SessionOwner::new(home.path(), SessionOwnerKind::Server);
    let peer = SessionOwner::new(home.path(), SessionOwnerKind::Tui);
    let lease = owner.pin(&scope.session_id).unwrap();
    let gate = SessionGate::new(path.clone());
    let manager = uuid::Uuid::new_v4().to_string();
    let reservation = gate
        .maintenance(&scope, &manager, &Default::default())
        .unwrap();
    let read_marker = || -> Marker {
        let file = std::fs::read_dir(&path)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
    };
    let clear = CleanupOperation::Session(SessionMaintenance::Clear);
    // An unpolled call never starts and must not manufacture a receipt.
    drop(reservation.track_cleanup(
        clear,
        harness.clear_session(scope.clone(), Default::default()),
    ));
    assert!(read_marker().pending.is_none());
    let call = tokio::spawn({
        let harness = harness.clone();
        let scope = scope.clone();
        async move {
            reservation
                .track_cleanup(clear, harness.clear_session(scope, Default::default()))
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(5), execution.clear_reached.notified())
        .await
        .unwrap();
    let pending = read_marker().pending.unwrap();
    assert!(pending.completion.is_none());
    assert!(
        !SessionGate::new(path.clone())
            .read(&scope)
            .unwrap()
            .handoff_ready
    );
    assert!(peer.try_pin(&scope.session_id).unwrap().is_none());
    execution.clear_release.notify_one();
    call.await.unwrap().unwrap();
    let marker = read_marker();
    let receipt = marker
        .pending
        .as_ref()
        .unwrap()
        .completion
        .as_deref()
        .unwrap();
    assert_eq!(receipt.id, pending.id);
    for invalid in 0..6 {
        let mut wrong = marker.clone();
        let proof = wrong.pending.as_mut().unwrap().completion.as_mut().unwrap();
        match invalid {
            0 => proof.id.push_str("-stale"),
            1 => proof.operation = CleanupOperation::Dream,
            2 => proof.session_id.push_str("-other"),
            3 => proof.cursor.history_generation += 1,
            4 => proof.binding.provider_kind = AgentProviderKind::Claude,
            _ => proof.binding.workspace_id.push_str("-other"),
        }
        wrong.reconcile_completion(&scope.session_id);
        assert!(!wrong.cleanup_confirmed);
    }
    // A real Close must attest to its own live handle; repeating it cold cannot.
    let next = journal
        .execution_state(&scope)
        .await
        .unwrap()
        .unwrap()
        .history_cursor;
    assert!(next.is_cleared_successor_of(0));
    let observed = gate.read(&scope).unwrap();
    gate.reconcile_idle_journal(&scope, &observed, &next, &owner)
        .unwrap();
    let close = CleanupOperation::Session(SessionMaintenance::Close);
    let reservation = gate.binding_update(&scope, &manager, next.clone()).unwrap();
    reservation
        .track_cleanup(close, harness.close_session(scope.clone(), next.clone()))
        .await
        .unwrap();
    drop(reservation);
    assert_eq!(execution.closed_sessions.lock().unwrap().len(), 1);
    let closed = read_marker();
    let close_proof = closed
        .pending
        .as_ref()
        .unwrap()
        .completion
        .as_ref()
        .unwrap();
    assert_ne!(close_proof.id, receipt.id);
    assert_eq!(close_proof.operation, close);
    drop((lease, owner, gate, harness, journal));
    let _lease = peer.pin(&scope.session_id).unwrap();
    let gate = SessionGate::new(path.clone());
    let journal = open_journal(home.path()).await;
    assert!(gate.read(&scope).unwrap().handoff_ready);
    assert_eq!(journal.history_generation(&scope).await.unwrap(), Some(1));
    let reservation = gate.binding_update(&scope, &manager, next).unwrap();
    reservation
        .record_cleanup_failure(SessionMaintenance::Close)
        .unwrap();
    drop(reservation);
    // A delayed receipt from the preceding Close cannot acknowledge a new one.
    let mut newer = read_marker();
    newer.pending.as_mut().unwrap().completion = Some(close_proof.clone());
    newer.reconcile_completion(&scope.session_id);
    assert!(!newer.cleanup_confirmed);
    assert!(!gate.read(&scope).unwrap().handoff_ready);
}
