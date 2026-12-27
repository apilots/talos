use super::*;
use crate::execution::test_fixtures::*;
use agent_protocol::{AgentExecutionCommand, AgentExecutionSettlement};
use talos_agent_api::{AgentEventPayload, AgentTurnRef};
use talos_types::swarm::{OwnerAction, PlanDecision, SwarmOwner, TaskSnapshot, TaskStatus};
use talos_types::AgentProviderKind;

async fn admitted_store() -> (tempfile::TempDir, SqliteExecutionStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteExecutionStore::open(&dir.path().join("execution.sqlite"))
        .await
        .unwrap();
    start(&store, "session", None, 1).await;
    (dir, store)
}

fn owner() -> SwarmOwner {
    SwarmOwner {
        account_id: "alice".into(),
        computer_id: "computer".into(),
        session_id: "session".into(),
    }
}

fn decision(task: &TaskSnapshot, id: &str, action: OwnerAction) -> PlanDecision {
    PlanDecision {
        task_id: task.task_id.clone(),
        expected_revision: task.revision.clone(),
        client_request_id: id.into(),
        action,
    }
}

async fn pending(store: &SqliteExecutionStore) -> TaskSnapshot {
    store
        .start_swarm(&owner(), "start", "review", &swarm_plan())
        .await
        .unwrap()
}

#[tokio::test]
async fn open_mode_owners_cannot_create_a_task() {
    let (_dir, store) = admitted_store().await;
    for account in ["anonymous", talos_types::LOCAL_COMPUTER_ID] {
        let owner = SwarmOwner {
            account_id: account.into(),
            ..owner()
        };
        assert!(store
            .start_swarm(&owner, "start", "review", &swarm_plan())
            .await
            .is_err());
    }
}

#[tokio::test]
async fn edit_and_confirmation_serialize_without_stale_reservations() {
    let (_dir, store) = admitted_store().await;
    let task = pending(&store).await;
    let owner = owner();
    let mut plan = swarm_plan();
    plan.members[0].name = "Renamed".into();
    let edit = decision(&task, "edit", OwnerAction::Edit(plan.clone()));
    let confirm = decision(&task, "confirm", OwnerAction::Confirm);
    let (edited, confirmed) = tokio::join!(
        store.decide_swarm_plan(&owner, &edit),
        store.decide_swarm_plan(&owner, &confirm)
    );
    let updated = edited.unwrap();
    assert_eq!(updated.status, TaskStatus::PendingConfirmation);
    assert_eq!(updated.plan, plan);
    assert_eq!(
        updated.revision.plan_revision,
        task.revision.plan_revision + 1
    );
    let current = store.swarm_snapshot(&owner, &task.task_id).await.unwrap();
    assert_eq!(current, updated);
    assert!(current.reservations.is_empty());
    if let Ok(previous) = confirmed {
        for reservation in previous.reservations {
            assert!(store
                .provision_swarm_member(
                    &owner,
                    &task.task_id,
                    &task.revision,
                    &reservation,
                    AgentProviderKind::Kernel
                )
                .await
                .is_err());
        }
    }
    let stale = decision(&task, "late", OwnerAction::Confirm);
    assert!(store
        .decide_swarm_plan(&owner, &stale)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    let reject = decision(&current, "reject", OwnerAction::Reject);
    let cancelled = store.decide_swarm_plan(&owner, &reject).await.unwrap();
    assert_eq!(cancelled.status, TaskStatus::Cancelled);
    assert!(store
        .decide_swarm_plan(&owner, &decision(&current, "retry", OwnerAction::Confirm))
        .await
        .is_err());
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM swarm_private_roots")
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn confirmation_replay_and_private_allocation_survive_restart_and_source_retirement() {
    let (dir, store) = admitted_store().await;
    let task = pending(&store).await;
    let owner = owner();
    let confirm = decision(&task, "confirm", OwnerAction::Confirm);
    assert!(store
        .recover_interrupted_turn(&session(), &AgentTurnRef::new("session", "turn"), 0)
        .await
        .unwrap());
    let (a, b) = tokio::join!(
        store.decide_swarm_plan(&owner, &confirm),
        store.decide_swarm_plan(&owner, &confirm)
    );
    let active = a.unwrap();
    assert_eq!(b.unwrap(), active);
    assert_eq!(active.reservations.len(), 3);
    assert_eq!(active.status, TaskStatus::Active);
    let mut wrong = confirm.clone();
    wrong.expected_revision.plan_revision += 1;
    assert!(store
        .decide_swarm_plan(&owner, &wrong)
        .await
        .unwrap_err()
        .is_code(ErrorCode::IdempotencyConflict));
    let reservation = &active.reservations[0];
    let allocate = || {
        store.provision_swarm_member(
            &owner,
            &task.task_id,
            &task.revision,
            reservation,
            AgentProviderKind::Kernel,
        )
    };
    let (first, second) = tokio::join!(allocate(), allocate());
    let id = first.unwrap();
    assert_eq!(id, second.unwrap());
    assert!(store.is_swarm_private_session(&id).await.unwrap());
    assert!(store
        .provision_swarm_member(
            &owner,
            &task.task_id,
            &task.revision,
            reservation,
            AgentProviderKind::Pi
        )
        .await
        .is_err());
    drop(store);
    let store = SqliteExecutionStore::open_current(&dir.path().join("execution.sqlite"))
        .await
        .unwrap();
    assert_eq!(
        store.decide_swarm_plan(&owner, &confirm).await.unwrap(),
        active
    );
    assert_eq!(
        store
            .provision_swarm_member(
                &owner,
                &task.task_id,
                &task.revision,
                reservation,
                AgentProviderKind::Kernel
            )
            .await
            .unwrap(),
        id
    );
    for foreign in [
        SwarmOwner {
            account_id: "bob".into(),
            ..owner.clone()
        },
        SwarmOwner {
            session_id: id.clone(),
            ..owner.clone()
        },
        SwarmOwner {
            computer_id: "other".into(),
            ..owner.clone()
        },
    ] {
        assert!(store.decide_swarm_plan(&foreign, &confirm).await.is_err());
        assert!(store
            .swarm_owner_board(&foreign, &task.task_id, Default::default())
            .await
            .is_err());
    }
    store.retire(&session()).await.unwrap();
    assert!(store.decide_swarm_plan(&owner, &confirm).await.is_err());
    assert!(store.is_swarm_private_session(&id).await.unwrap());
}

#[tokio::test]
async fn private_admission_requires_the_reserved_workspace_and_generation() {
    let (_dir, store) = admitted_store().await;
    let task = pending(&store).await;
    let owner = owner();
    let confirmed = store
        .decide_swarm_plan(&owner, &decision(&task, "confirm", OwnerAction::Confirm))
        .await
        .unwrap();
    let target = confirmed
        .reservations
        .iter()
        .find(|r| r.member_id == "research")
        .unwrap();
    let id = store
        .provision_swarm_member(
            &owner,
            &task.task_id,
            &task.revision,
            target,
            AgentProviderKind::Kernel,
        )
        .await
        .unwrap();
    let mut binding = session();
    binding.session_id = id.clone();
    binding.workspace.workspace_id = "other".into();
    assert!(
        admit_named_turn(&store, &binding, None, 1, &target.assignment_id)
            .await
            .is_err()
    );
    assert!(store.session_scope(&id).await.unwrap().is_none());
    binding.workspace.workspace_id = "workspace".into();
    admit_named_turn(&store, &binding, None, 1, &target.assignment_id)
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET generation=generation+1 WHERE session_key=?")
        .bind(&id)
        .execute(&store.pool)
        .await
        .unwrap();
    let mut tx = store.pool.begin().await.unwrap();
    assert!(SqliteExecutionStore::check_swarm_admission(&mut tx, &id)
        .await
        .is_err());
}

#[path = "swarm/dispatch_tests.rs"]
mod dispatch;
