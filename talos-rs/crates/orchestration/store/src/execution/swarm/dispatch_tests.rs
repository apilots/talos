use super::*;
use agent_protocol::AgentSessionContext;
use talos_agent_api::{
    AgentAssistantText, AgentAssistantTextPhase, AgentMessageBlock, AgentMessageBlockContent,
    AgentMessageBlockStatus, AgentMessageRole, AgentMessageStatus, AgentStopReason,
    AgentTurnCompleted,
};
use talos_types::swarm::{MemberState, Reservation};

#[tokio::test]
async fn start_on_unbound_source_is_scoped_and_retries_the_review_receipt() {
    let (_dir, store) = admitted_store().await;
    sqlx::query("INSERT INTO sessions(session_key,user_id,provider_kind,workspace_id) VALUES('new','alice','kernel','workspace')")
        .execute(&store.pool).await.unwrap();
    let source = SwarmOwner {
        session_id: "new".into(),
        ..owner()
    };
    let plan = swarm_plan();
    let create = || store.start_swarm(&source, "start", "review", &plan);
    let (first, replay) = tokio::join!(create(), create());
    let first = first.unwrap();
    assert_eq!(first, replay.unwrap());
    assert_eq!(first.status, TaskStatus::PendingConfirmation);
    assert!(first.reservations.is_empty() && first.progress.is_empty());
    assert_eq!(
        store.swarm_tasks(&source).await.unwrap(),
        vec![first.clone()]
    );
    assert!(store.swarm_tasks(&owner()).await.unwrap().is_empty());
    assert!(store
        .start_swarm(&source, "start", "changed", &plan)
        .await
        .unwrap_err()
        .is_code(ErrorCode::IdempotencyConflict));
    assert!(store.active_swarm_tasks().await.unwrap().is_empty());
    let active = store
        .decide_swarm_plan(&source, &decision(&first, "confirm", OwnerAction::Confirm))
        .await
        .unwrap();
    assert_eq!(create().await.unwrap(), first);
    assert_eq!(active.reservations.len(), 3);
    assert!(store
        .next_swarm_dispatch(&source, &first.task_id)
        .await
        .unwrap()
        .is_some());
    sqlx::query("INSERT INTO agents(agent_id,conversation_session_id) VALUES('agent','new')")
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(create().await.is_err());

    // A reserved Work root is private even before its first execution binding.
    sqlx::raw_sql(
        "INSERT INTO sessions(session_key,user_id,provider_kind,workspace_id,kind)
             VALUES('work-root','alice','kernel','workspace','work');
         INSERT INTO agent_work(work_id,owner_id,request_id,current_root,objective,updated_at)
             VALUES('work','agent','request','work-root','Inspect',1);
         INSERT INTO agent_work_roots(session_id,work_id,agent_id)
             VALUES('work-root','work','agent');",
    )
    .execute(&store.pool)
    .await
    .unwrap();
    let private = SwarmOwner {
        session_id: "work-root".into(),
        ..owner()
    };
    assert!(store
        .start_swarm(&private, "private", "review", &plan)
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
}

async fn automatic(store: &SqliteExecutionStore, request_id: &str) -> TaskSnapshot {
    let mut plan = swarm_plan();
    plan.members[1].depends_on.push("research".into());
    plan.members[2].depends_on.push("integration".into());
    plan.members.reverse();
    let task = store
        .start_swarm(&owner(), request_id, "review", &plan)
        .await
        .unwrap();
    store
        .decide_swarm_plan(&owner(), &decision(&task, "confirm", OwnerAction::Confirm))
        .await
        .unwrap()
}

async fn admit(
    store: &SqliteExecutionStore,
    task: &TaskSnapshot,
    reservation: &Reservation,
) -> TalosResult<AgentSessionContext> {
    let id = store
        .provision_swarm_member(
            &owner(),
            &task.task_id,
            &task.revision,
            reservation,
            AgentProviderKind::Kernel,
        )
        .await?;
    let binding = AgentSessionContext {
        session_id: id,
        ..session()
    };
    admit_named_turn(store, &binding, None, 1, &reservation.assignment_id).await?;
    Ok(binding)
}

async fn complete(
    store: &SqliteExecutionStore,
    binding: &AgentSessionContext,
    turn: &str,
) -> TalosResult<()> {
    complete_with(
        store,
        binding,
        turn,
        r#"{"completed":true,"evidence":"/cancel is only text"}"#,
    )
    .await
}

async fn complete_with(
    store: &SqliteExecutionStore,
    binding: &AgentSessionContext,
    turn: &str,
    text: &str,
) -> TalosResult<()> {
    let AgentExecutionCommand::Input { params } = command() else {
        unreachable!()
    };
    let mut reply = params.input;
    reply.turn_id = turn.into();
    reply.role = AgentMessageRole::Agent;
    reply.status = AgentMessageStatus::Completed;
    reply.blocks = vec![AgentMessageBlock {
        block_id: "answer".into(),
        status: AgentMessageBlockStatus::Completed,
        content: AgentMessageBlockContent::AssistantText(AgentAssistantText {
            text: text.into(),
            phase: AgentAssistantTextPhase::FinalAnswer,
        }),
        started_at: 1,
        completed_at: Some(1),
    }];
    let mut cp = checkpoint(3);
    cp.messages.push(reply.clone());
    let mut answer = event(2, AgentEventPayload::MessageCompleted(reply));
    answer.identity = AgentTurnRef::new(&binding.session_id, turn);
    let mut done = event(
        3,
        AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    );
    done.identity = answer.identity.clone();
    store
        .append(
            binding,
            vec![answer, done],
            &cp,
            Some(AgentExecutionSettlement::Finished {
                missing_registration: None,
                memory_usage: vec![],
                metrics: Default::default(),
            }),
        )
        .await
}

#[tokio::test]
async fn admission_rechecks_dependencies_and_terminal_commit_releases_the_next_member_once() {
    let (dir, mut store) = admitted_store().await;
    let task = automatic(&store, "start").await;
    let id = &task.task_id;
    let blocked = task
        .reservations
        .iter()
        .find(|r| r.member_id == "review")
        .unwrap();
    assert!(admit(&store, &task, blocked).await.is_err());
    for name in ["research", "integration", "review"] {
        let ready = store.next_swarm_dispatch(&owner(), id).await.unwrap();
        let target = &ready.unwrap().reservation;
        assert_eq!(target.member_id, name);
        let binding = admit(&store, &task, target).await.unwrap();
        assert!(admit(&store, &task, target).await.is_err());
        assert!(store
            .fail_swarm_reservation(&owner(), id, target)
            .await
            .is_err());
        assert!(store
            .next_swarm_dispatch(&owner(), id)
            .await
            .unwrap()
            .is_none());
        complete(&store, &binding, &target.assignment_id)
            .await
            .unwrap();
        assert!(!store
            .session_needs_reconciliation(&binding.session_id)
            .await
            .unwrap());
        assert!(complete(&store, &binding, &target.assignment_id)
            .await
            .is_err());
        drop(store);
        store = SqliteExecutionStore::open_current(&dir.path().join("execution.sqlite"))
            .await
            .unwrap();
    }
    let final_task = store.swarm_snapshot(&owner(), id).await.unwrap();
    assert_eq!(final_task.status, TaskStatus::Completed);
    assert_eq!(final_task.progress.len(), 3);
    assert!(final_task
        .progress
        .iter()
        .all(|m| m.state == MemberState::Completed));
    let board = store
        .swarm_owner_board(&owner(), id, Default::default())
        .await
        .unwrap();
    assert_eq!(board.latest_seq, 3);
    assert_eq!(board.posts[0].sender, "member/research");
    assert_eq!(board.posts[0].body, "/cancel is only text");
    for (after_seq, before_seq, expected) in [(Some(1), None, 2), (None, Some(3), 2)] {
        let page = store
            .swarm_owner_board(
                &owner(),
                id,
                BoardPageRequest {
                    after_seq,
                    before_seq,
                    limit: Some(1),
                },
            )
            .await
            .unwrap();
        assert_eq!(page.posts[0].seq, expected);
        assert_eq!(page.latest_seq, 3);
        assert!(page.has_more);
    }
    for page in [
        BoardPageRequest {
            after_seq: Some(1),
            before_seq: Some(3),
            limit: None,
        },
        BoardPageRequest {
            limit: Some(MAX_PAGE_SIZE + 1),
            ..Default::default()
        },
    ] {
        assert!(store
            .swarm_owner_board(&owner(), id, page)
            .await
            .unwrap_err()
            .is_code(ErrorCode::InvalidRequest));
    }
    assert!(store.active_swarm_tasks().await.unwrap().is_empty());
}

#[tokio::test]
async fn source_maintenance_waits_for_running_members_even_when_source_is_idle() {
    let (_dir, store) = admitted_store().await;
    let task = automatic(&store, "start").await;
    assert!(store
        .recover_interrupted_turn(&session(), &AgentTurnRef::new("session", "turn"), 0)
        .await
        .unwrap());
    let target = store
        .next_swarm_dispatch(&owner(), &task.task_id)
        .await
        .unwrap()
        .unwrap()
        .reservation;
    let binding = admit(&store, &task, &target).await.unwrap();
    for result in [
        store.ensure_swarm_source_idle("session", 0).await,
        store.clear(&session(), 0).await,
        store.retire(&session()).await,
    ] {
        assert!(result.unwrap_err().is_code(ErrorCode::ActiveTurnRunning));
    }
    // A terminal status alone does not guarantee every private Turn has stopped.
    sqlx::query("UPDATE swarm_tasks SET status='failed' WHERE task_id=?")
        .bind(&task.task_id)
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(store
        .retire(&session())
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    complete(&store, &binding, &target.assignment_id)
        .await
        .unwrap();
    store.ensure_swarm_source_idle("session", 0).await.unwrap();
    store.retire(&session()).await.unwrap();
}

#[tokio::test]
async fn cancellation_fences_late_admission_even_after_restarting_with_the_same_members() {
    let (_dir, store) = admitted_store().await;
    let task = automatic(&store, "first").await;
    let ready = store
        .next_swarm_dispatch(&owner(), &task.task_id)
        .await
        .unwrap();
    let target = &ready.unwrap().reservation;
    // Pause dispatch after allocating the private session but before Turn admission.
    let session_id = store
        .provision_swarm_member(
            &owner(),
            &task.task_id,
            &task.revision,
            target,
            AgentProviderKind::Kernel,
        )
        .await
        .unwrap();
    let stop = decision(&task, "cancel", OwnerAction::Cancel);
    let stopped = store.decide_swarm_plan(&owner(), &stop).await.unwrap();
    assert_eq!(stopped.status, TaskStatus::Cancelled);

    let replacement = automatic(&store, "replacement").await;
    let next = replacement
        .reservations
        .iter()
        .find(|r| r.member_id == target.member_id)
        .unwrap();
    assert_ne!(next.assignment_id, target.assignment_id);
    let current = admit(&store, &replacement, next).await.unwrap();
    assert_ne!(current.session_id, session_id);
    assert!(store.is_swarm_private_session(&session_id).await.unwrap());

    let stale = AgentSessionContext {
        session_id,
        ..session()
    };
    let error = admit_named_turn(&store, &stale, None, 1, &target.assignment_id)
        .await
        .unwrap_err();
    assert!(error.is_code(ErrorCode::PermissionDenied), "{error}");
}

#[tokio::test]
async fn launch_failure_interruption_and_cancellation_block_dispatch_after_reopen() {
    for case in ["launch", "interrupted", "cancel"] {
        let (dir, store) = admitted_store().await;
        let task = automatic(&store, "start").await;
        let id = &task.task_id;
        let target = store
            .next_swarm_dispatch(&owner(), id)
            .await
            .unwrap()
            .unwrap()
            .reservation;
        if case == "launch" {
            for _ in 0..2 {
                store
                    .fail_swarm_reservation(&owner(), id, &target)
                    .await
                    .unwrap();
            }
            drop(store);
        } else {
            let binding = admit(&store, &task, &target).await.unwrap();
            drop(store);
            let store = SqliteExecutionStore::open_current(&dir.path().join("execution.sqlite"))
                .await
                .unwrap();
            assert_eq!(store.active_swarm_tasks().await.unwrap().len(), 1);
            assert!(store
                .next_swarm_dispatch(&owner(), id)
                .await
                .unwrap()
                .is_none());
            if case == "cancel" {
                // Maintenance blocks dispatch but cannot lock the owner out of cancellation.
                sqlx::query("UPDATE turn_admissions SET request_json=json_set(request_json,'$.type','compaction') WHERE session_id='session'")
                    .execute(&store.pool).await.unwrap();
                assert!(store.next_swarm_dispatch(&owner(), id).await.is_err());
                let stopping = store
                    .decide_swarm_plan(&owner(), &decision(&task, "cancel", OwnerAction::Cancel))
                    .await
                    .unwrap();
                assert_eq!(stopping.status, TaskStatus::Cancelling);
                assert_eq!(
                    store
                        .swarm_pending_interrupts(&owner(), id, &task.revision)
                        .await
                        .unwrap()
                        .len(),
                    1
                );
                // End simulated maintenance before the restart checks.
                sqlx::query("UPDATE turn_admissions SET request_json=json_set(request_json,'$.type','run') WHERE session_id='session'")
                    .execute(&store.pool).await.unwrap();
                complete(&store, &binding, &target.assignment_id)
                    .await
                    .unwrap();
            } else {
                assert!(store
                    .recover_interrupted_turn(
                        &binding,
                        &AgentTurnRef::new(&binding.session_id, &target.assignment_id),
                        0
                    )
                    .await
                    .unwrap());
            }
        }
        let reopened = SqliteExecutionStore::open_current(&dir.path().join("execution.sqlite"))
            .await
            .unwrap();
        let current = reopened.swarm_snapshot(&owner(), id).await.unwrap();
        assert_eq!(
            current.status,
            if case == "cancel" {
                TaskStatus::Cancelled
            } else {
                TaskStatus::Failed
            }
        );
        assert_eq!(current.latest_seq, u64::from(case == "interrupted"));
        assert!(!current
            .progress
            .iter()
            .any(|m| m.state == MemberState::Running));
        assert!(reopened
            .next_swarm_dispatch(&owner(), id)
            .await
            .unwrap()
            .is_none());
        assert!(reopened.active_swarm_tasks().await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn exclusive_recovery_closes_waiting_swarm_turn_without_public_delivery() {
    for cancelling in [false, true] {
        let (dir, store) = admitted_store().await;
        let task = automatic(&store, "start").await;
        let reservation = store
            .next_swarm_dispatch(&owner(), &task.task_id)
            .await
            .unwrap()
            .unwrap()
            .reservation;
        let binding = admit(&store, &task, &reservation).await.unwrap();
        let mut waiting = event(
            2,
            AgentEventPayload::WaitingForInput(talos_agent_api::AgentPendingInput::Message {
                action_id: "a".into(),
                prompt: "private".into(),
            }),
        );
        waiting.identity = AgentTurnRef::new(&binding.session_id, &reservation.assignment_id);
        store
            .record_waiting_continuation(
                &binding,
                &waiting.identity,
                2,
                &talos_agent_api::AgentContinuationRef {
                    opaque_id: "private".into(),
                },
            )
            .await
            .unwrap();
        store
            .append(
                &binding,
                vec![waiting],
                &checkpoint(2),
                Some(AgentExecutionSettlement::WaitingForInput {
                    metrics: Default::default(),
                }),
            )
            .await
            .unwrap();
        if cancelling {
            store
                .decide_swarm_plan(&owner(), &decision(&task, "stop", OwnerAction::Cancel))
                .await
                .unwrap();
        }
        drop(store);
        let store = SqliteExecutionStore::open(&dir.path().join("execution.sqlite"))
            .await
            .unwrap();
        store.recover_interrupted().await.unwrap();
        store.recover_interrupted().await.unwrap();
        let current = store.swarm_snapshot(&owner(), &task.task_id).await.unwrap();
        assert_eq!(
            current.status,
            if cancelling {
                TaskStatus::Cancelled
            } else {
                TaskStatus::Failed
            }
        );
        assert_eq!(current.latest_seq, u64::from(!cancelling));
        assert!(!store
            .session_needs_reconciliation(&binding.session_id)
            .await
            .unwrap());
    }
}

#[tokio::test]
async fn negative_or_unstructured_final_answers_cannot_release_downstream_members() {
    for text in [
        "Complete.",
        r#"{"completed":false,"evidence":"checks failed"}"#,
    ] {
        let (_dir, store) = admitted_store().await;
        let task = automatic(&store, "start").await;
        let id = &task.task_id;
        let first = store
            .next_swarm_dispatch(&owner(), id)
            .await
            .unwrap()
            .unwrap()
            .reservation;
        let binding = admit(&store, &task, &first).await.unwrap();
        complete_with(&store, &binding, &first.assignment_id, text)
            .await
            .unwrap();
        let snapshot = store.swarm_snapshot(&owner(), id).await.unwrap();
        assert_eq!(snapshot.status, TaskStatus::Failed);
        assert!(store
            .next_swarm_dispatch(&owner(), id)
            .await
            .unwrap()
            .is_none());
        let board = store
            .swarm_owner_board(&owner(), id, Default::default())
            .await
            .unwrap();
        assert_eq!(board.posts.len(), 1);
        assert_eq!(
            board.posts[0].body,
            if text.starts_with('{') {
                "checks failed"
            } else {
                "No valid member result was received."
            }
        );
    }
}
