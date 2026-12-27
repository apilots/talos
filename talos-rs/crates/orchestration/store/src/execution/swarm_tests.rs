use super::*;
use crate::execution::test_fixtures::*;
use agent_protocol::{AgentExecutionCommand, AgentExecutionSettlement};
use talos_agent_api::{AgentEventPayload, AgentTurnRef, AgentTurnStarted};

async fn admitted_store() -> (tempfile::TempDir, SqliteExecutionStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteExecutionStore::open(&dir.path().join("execution.sqlite"))
        .await
        .unwrap();
    start(&store, "session", None, 1).await;
    (dir, store)
}

async fn finish(store: &SqliteExecutionStore, scope: &RoleScope) {
    let context = store
        .session_scope(&scope.session_id)
        .await
        .unwrap()
        .unwrap();
    let identity = AgentTurnRef::new(&scope.session_id, &scope.turn_id);
    assert!(store
        .recover_interrupted_turn(&context, &identity, scope.generation)
        .await
        .unwrap());
}

async fn next_turn(store: &SqliteExecutionStore, scope: &RoleScope) {
    let request: String =
        sqlx::query_scalar("SELECT request_json FROM turn_admissions WHERE session_id=?")
            .bind(&scope.session_id)
            .fetch_one(&store.pool)
            .await
            .unwrap();
    let mut run: AgentExecutionCommand = serde_json::from_str(&request).unwrap();
    let AgentExecutionCommand::Run { params } = &mut run else {
        unreachable!()
    };
    let binding = params.context.session.clone();
    params.context.turn_id.clone_from(&scope.turn_id);
    params.input.turn_id.clone_from(&scope.turn_id);
    params.input.message_id = "next-message".into();
    let mut started = event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    started.identity = AgentTurnRef::new(&scope.session_id, &scope.turn_id);
    store
        .admit(&binding, &run, vec![started], &checkpoint(1))
        .await
        .unwrap();
}

fn coordinator() -> RoleScope {
    RoleScope {
        account_id: "alice".into(),
        computer_id: "computer".into(),
        session_id: "session".into(),
        generation: 0,
        turn_id: "turn".into(),
        task_id: "task".into(),
        revision: Revision {
            objective_revision: 1,
            plan_revision: 1,
        },
        role: Role::Coordinator,
    }
}

fn post(scope: &RoleScope, id: &str, body: &str) -> BoardRequest {
    BoardRequest::Post(BoardPostRequest {
        client_request_id: id.into(),
        expected_revision: scope.revision.clone(),
        body: body.into(),
    })
}

async fn member(store: &SqliteExecutionStore) -> RoleScope {
    let context = start_for_provider(store, "private", None, 1, AgentProviderKind::Pi).await;
    RoleScope {
        session_id: context.session_id,
        role: Role::Member {
            member_id: "review".into(),
            assignment_id: "assignment".into(),
        },
        ..coordinator()
    }
}

async fn denied(store: &SqliteExecutionStore, scope: &RoleScope) {
    assert!(store
        .verify_swarm_turn(scope)
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    for request in [
        BoardRequest::Read(Default::default()),
        post(scope, "id", "ok"),
    ] {
        assert!(store
            .swarm_board(scope, request)
            .await
            .unwrap_err()
            .is_code(ErrorCode::PermissionDenied));
    }
}

#[tokio::test]
async fn receipt_survives_concurrency_reopen_and_new_turn_but_not_revocation() {
    let (dir, store) = admitted_store().await;
    let owner = coordinator();
    let reviewer = member(&store).await;
    store.create_swarm_task(&owner, "review").await.unwrap();
    denied(&store, &reviewer).await;
    for _ in 0..2 {
        store.bind_swarm_member(&owner, &reviewer).await.unwrap();
    }
    assert_eq!(
        store.verify_swarm_turn(&reviewer).await.unwrap(),
        AgentProviderKind::Pi
    );
    assert_eq!(
        store.verify_swarm_turn(&owner).await.unwrap(),
        AgentProviderKind::Kernel
    );
    let request = post(&reviewer, "id", "ok");
    let (a, b) = tokio::join!(
        store.swarm_board(&reviewer, request.clone()),
        store.swarm_board(&reviewer, request.clone())
    );
    let receipt = a.unwrap();
    assert_eq!(receipt, b.unwrap());
    assert_eq!(receipt.posts[0].sender, "member/review");
    assert_eq!(receipt.latest_seq, 1);
    assert_eq!(
        store
            .swarm_board(&owner, post(&owner, "id", "ok"))
            .await
            .unwrap()
            .latest_seq,
        2
    );
    drop(store);
    let store = SqliteExecutionStore::open_current(&dir.path().join("execution.sqlite"))
        .await
        .unwrap();
    finish(&store, &reviewer).await;
    denied(&store, &reviewer).await;
    let next = RoleScope {
        turn_id: "next".into(),
        ..reviewer
    };
    next_turn(&store, &next).await;
    assert_eq!(store.swarm_board(&next, request).await.unwrap(), receipt);
    assert!(store
        .swarm_board(&next, post(&next, "id", "changed"))
        .await
        .unwrap_err()
        .is_code(ErrorCode::IdempotencyConflict));
    store.revoke_swarm_member(&owner, &next).await.unwrap();
    denied(&store, &next).await;
    assert!(store.bind_swarm_member(&owner, &next).await.is_err());
}

#[tokio::test]
async fn authority_requires_the_exact_execution_task_and_live_source_generation() {
    let (_dir, store) = admitted_store().await;
    let owner = coordinator();
    let reviewer = member(&store).await;
    store.create_swarm_task(&owner, "review").await.unwrap();
    let duplicate = RoleScope {
        role: reviewer.role.clone(),
        ..owner.clone()
    };
    assert!(store.bind_swarm_member(&owner, &duplicate).await.is_err());
    store.bind_swarm_member(&owner, &reviewer).await.unwrap();
    store
        .swarm_board(&reviewer, post(&reviewer, "id", "ok"))
        .await
        .unwrap();
    let changes: [fn(&mut RoleScope); 11] = [
        |s| s.account_id.push('2'),
        |s| s.computer_id.push('2'),
        |s| s.session_id.push('2'),
        |s| s.generation += 1,
        |s| s.turn_id.push('2'),
        |s| s.task_id.push('2'),
        |s| s.revision.objective_revision += 1,
        |s| s.revision.plan_revision += 1,
        |s| s.role = Role::Coordinator,
        |s| {
            if let Role::Member { member_id, .. } = &mut s.role {
                member_id.push('2')
            }
        },
        |s| {
            if let Role::Member { assignment_id, .. } = &mut s.role {
                assignment_id.push('2')
            }
        },
    ];
    for change in changes {
        let mut stale = reviewer.clone();
        change(&mut stale);
        denied(&store, &stale).await;
    }
    denied(&store, &duplicate).await;
    finish(&store, &owner).await;
    denied(&store, &owner).await;
    store
        .swarm_board(&reviewer, BoardRequest::Read(Default::default()))
        .await
        .unwrap();
    store.clear(&session(), 0).await.unwrap();
    denied(&store, &reviewer).await;
}

#[tokio::test]
async fn revision_invalidates_members_and_keeps_ordered_exclusive_pages() {
    let (_dir, store) = admitted_store().await;
    let owner = coordinator();
    let reviewer = member(&store).await;
    store.create_swarm_task(&owner, "review").await.unwrap();
    store.bind_swarm_member(&owner, &reviewer).await.unwrap();
    for id in ["a", "b", "c"] {
        store
            .swarm_board(&owner, post(&owner, id, "ok"))
            .await
            .unwrap();
    }
    let revision = store.advance_swarm_plan(&owner).await.unwrap();
    assert_eq!(revision.plan_revision, 2);
    denied(&store, &owner).await;
    denied(&store, &reviewer).await;
    denied(
        &store,
        &RoleScope {
            revision: revision.clone(),
            ..reviewer
        },
    )
    .await;
    let next = RoleScope {
        revision,
        ..owner.clone()
    };
    assert!(store
        .swarm_board(&next, post(&owner, "d", "ok"))
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    store
        .swarm_board(&next, post(&next, "d", "ok"))
        .await
        .unwrap();
    for (after_seq, before_seq, ids, more) in [
        (None, None, vec![3, 4], true),
        (None, Some(4), vec![2, 3], true),
        (Some(1), None, vec![2, 3], true),
        (Some(2), None, vec![3, 4], false),
        (None, Some(0), vec![], false),
        (Some(u64::MAX), None, vec![], false),
    ] {
        let page = store
            .swarm_board(
                &next,
                BoardRequest::Read(BoardPageRequest {
                    after_seq,
                    before_seq,
                    limit: Some(2),
                }),
            )
            .await
            .unwrap();
        assert_eq!(page.latest_seq, 4);
        assert_eq!(page.has_more, more);
        assert_eq!(
            page.posts.into_iter().map(|p| p.seq).collect::<Vec<_>>(),
            ids
        );
    }
}

#[tokio::test]
async fn cancelling_and_waiting_turns_cannot_replay() {
    let (_dir, store) = admitted_store().await;
    let owner = coordinator();
    let reviewer = member(&store).await;
    store.create_swarm_task(&owner, "review").await.unwrap();
    store.bind_swarm_member(&owner, &reviewer).await.unwrap();
    for scope in [&owner, &reviewer] {
        store
            .swarm_board(scope, post(scope, "id", "ok"))
            .await
            .unwrap();
    }
    store
        .request_cancellation(&AgentTurnRef::new(&reviewer.session_id, &reviewer.turn_id))
        .await
        .unwrap();
    denied(&store, &reviewer).await;
    let waiting = event(
        2,
        AgentEventPayload::WaitingForInput(talos_agent_api::AgentPendingInput::UserAction {
            action: talos_types::PendingUserAction {
                action_id: "action".into(),
                call_id: "call".into(),
                item_id: None,
                state: talos_types::UserActionState::Pending,
                params: talos_types::UserActionParams::SandboxApproval(
                    talos_types::SandboxApprovalParams {
                        tool_name: "bash".into(),
                        reason: talos_types::SandboxApprovalReason::RiskyCommand,
                        presentation: talos_types::SandboxApprovalPresentation::Command {
                            command: "example".into(),
                            cwd: "/workspace".into(),
                            risk_summary: None,
                        },
                        available_decisions: vec![talos_types::SandboxApprovalDecision::Deny],
                    },
                ),
            },
        }),
    );
    store
        .record_waiting_continuation(
            &session(),
            &waiting.identity,
            2,
            &talos_agent_api::AgentContinuationRef {
                opaque_id: "private".into(),
            },
        )
        .await
        .unwrap();
    denied(&store, &owner).await;
    store
        .append(
            &session(),
            vec![waiting],
            &checkpoint(2),
            Some(AgentExecutionSettlement::WaitingForInput {
                metrics: Default::default(),
            }),
        )
        .await
        .unwrap();
    denied(&store, &owner).await;
}

#[tokio::test]
async fn member_must_remain_an_eligible_root() {
    for change in [
        "UPDATE sessions SET tree_root_session_id='other' WHERE session_key=?",
        "INSERT INTO child_sessions(session_id,root_id,agent_path,provider_kind,user_id,workspace_id,parent_json,created_at,last_activity)
         VALUES(?, 'other', 'child', 'kernel', 'alice', 'workspace', '{}', 1, 1)",
        "UPDATE sessions SET binding_json=json_set(binding_json, '$.bound_agent_id', 'agent') WHERE session_key=?",
        "INSERT INTO agents(agent_id,conversation_session_id) VALUES('agent', ?)",
        "UPDATE sessions SET binding_json=json_set(binding_json, '$.session_kind', 'work') WHERE session_key=?",
        "UPDATE turn_admissions SET activated_goal_json='{}' WHERE session_id=?",
        "UPDATE turn_admissions SET request_json=json_set(request_json,'$.params.automation_origin',json('{}')) WHERE session_id=?",
        "UPDATE turn_admissions SET request_json=json_set(request_json,'$.params.session_input',json('{}')) WHERE session_id=?",
        "UPDATE turn_admissions SET request_json=json_set(request_json,'$.type','compaction') WHERE session_id=?",
        "DELETE FROM turn_checkpoints WHERE session_id=?",
        "DELETE FROM turn_admissions WHERE session_id=?",
    ] {
        let (_dir, store) = admitted_store().await;
        let owner = coordinator();
        let reviewer = member(&store).await;
        store.create_swarm_task(&owner, "review").await.unwrap();
        store.bind_swarm_member(&owner, &reviewer).await.unwrap();
        sqlx::query(change).bind(&reviewer.session_id).execute(&store.pool).await.unwrap();
        denied(&store, &reviewer).await;
        assert!(store.bind_swarm_member(&owner, &reviewer).await.is_err());
        store.verify_swarm_turn(&owner).await.unwrap();
    }
}

#[tokio::test]
async fn coordinator_and_member_lose_access_when_the_source_becomes_ineligible() {
    let (_dir, store) = admitted_store().await;
    let owner = coordinator();
    let reviewer = member(&store).await;
    store.create_swarm_task(&owner, "review").await.unwrap();
    store.bind_swarm_member(&owner, &reviewer).await.unwrap();
    sqlx::query("INSERT INTO automation_sessions(session_id,owner,context_json,coordinator_id) VALUES('session','alice','{}','computer')")
        .execute(&store.pool).await.unwrap();
    store.verify_swarm_turn(&owner).await.unwrap();
    sqlx::query("INSERT INTO automation_definitions(id,session_id,kind,body)
        VALUES('loop','session','loop',json_object('id','loop','sessionId','session','status','active'))")
        .execute(&store.pool).await.unwrap();
    denied(&store, &owner).await;
    denied(&store, &reviewer).await;
    assert!(store.create_swarm_task(&owner, "review").await.is_err());
}

#[tokio::test]
async fn open_mode_owners_cannot_create_a_task() {
    for account in ["anonymous", talos_types::LOCAL_COMPUTER_ID] {
        let (_dir, store) = admitted_store().await;
        let owner = RoleScope {
            account_id: account.into(),
            ..coordinator()
        };
        sqlx::query("UPDATE sessions SET user_id=?, binding_json=json_set(binding_json,'$.workspace.user_id',?) WHERE session_key=?")
            .bind(account).bind(account).bind(&owner.session_id).execute(&store.pool).await.unwrap();
        assert!(store
            .create_swarm_task(&owner, "review")
            .await
            .unwrap_err()
            .is_code(ErrorCode::PermissionDenied));
    }
}
