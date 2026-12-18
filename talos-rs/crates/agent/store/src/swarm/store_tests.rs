use std::collections::BTreeSet;
use std::str::FromStr;
use std::sync::Arc;

use talos_error::ErrorCode;
use talos_storage::SqliteStorage;
use talos_types::{
    AgentPath, SwarmBoardPostKind, SwarmBoardPostOutcome, SwarmBudget, SwarmMemberActivityState,
    SwarmMemberRole, SwarmPlanMemberSpec, SwarmPlanPreview, SwarmStatus, SwarmWorkspaceMode,
};

use super::*;

pub(super) async fn setup_store() -> (Arc<SqliteStorage>, SwarmStore) {
    SwarmStore::isolated_test_store().await
}

pub(super) fn swarm_params(swarm_id: &str, session_id: &str, req_id: &str) -> CreateSwarmParams {
    CreateSwarmParams {
        coordinator_token_baseline: 0,
        swarm_id: swarm_id.into(),
        user_id: "user-1".into(),
        coordinator_session_id: session_id.into(),
        client_request_id: req_id.into(),
        title: "Build Swarm".into(),
        objective: "Implement Wave 1A".into(),
        max_concurrency: 4,
        budget: Some(SwarmBudget {
            max_total_tokens: Some(50_000),
            max_duration_seconds: Some(600),
        }),
        created_at: 1_700_000_000,
    }
}

fn sample_preview() -> SwarmPlanPreview {
    SwarmPlanPreview {
        objective: "Implement Wave 1A".into(),
        success_criteria: vec!["Tests pass".into()],
        members: vec![SwarmPlanMemberSpec {
            name: "parser".into(),
            role: SwarmMemberRole::Worker,
            workspace_mode: SwarmWorkspaceMode::Worktree,
            model_selection: None,
            owned_paths: vec!["src/parser.rs".into()],
            exclusions: vec!["src/store.rs".into()],
            responsibility: "Parse".into(),
        }],
        max_concurrency: 4,
        budget: None,
        cost_warning: Some("Up to 4 workers".into()),
        rationale: None,
    }
}

pub(super) fn member_params(swarm_id: &str, name: &str, session_id: &str) -> AddMemberParams {
    let clean = name.replace('-', "_");
    AddMemberParams {
        swarm_id: swarm_id.into(),
        member_name: name.into(),
        session_id: session_id.into(),
        agent_path: AgentPath::from_str(&format!("/root/swarm_1_{clean}")).unwrap(),
        role: SwarmMemberRole::Worker,
        workspace_mode: SwarmWorkspaceMode::Worktree,
        worktree_checkout_root: Some(format!("/tmp/wt/{name}")),
        worktree_base_rev: Some("abc123".into()),
        owned_paths: vec![format!("src/{clean}.rs")],
        exclusions: vec!["Cargo.lock".into()],
        activity_state: SwarmMemberActivityState::Working,
        created_at: 1_700_000_010,
    }
}

fn state_update(
    state: SwarmMemberActivityState,
    reason: Option<&str>,
    turn: Option<&str>,
    action: Option<&str>,
    removed_at: Option<i64>,
) -> MemberStateUpdate {
    MemberStateUpdate {
        swarm_id: "swarm-1".into(),
        member_name: "api-tests".into(),
        activity_state: state,
        pause_reason: reason.map(str::to_string),
        pending_turn_id: turn.map(str::to_string),
        pending_action_id: action.map(str::to_string),
        removed_at,
    }
}

#[tokio::test]
async fn worker_migrations_do_not_create_product_sessions() {
    let (empty, _) = setup_store().await;
    let session_table: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'sessions')",
    )
    .fetch_one(empty.pool())
    .await
    .unwrap();
    assert!(!session_table);
    let tables: BTreeSet<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name LIKE 'swarm%'",
    )
    .fetch_all(empty.pool())
    .await
    .unwrap()
    .into_iter()
    .collect();
    assert_eq!(
        tables,
        BTreeSet::from([
            "swarms".into(),
            "swarm_members".into(),
            "swarm_board_posts".into(),
        ])
    );

    // Verify SQL CHECK (status != 'active' OR plan_confirmed = 1).
    let invalid_active = sqlx::query(
        "INSERT INTO swarms (swarm_id, user_id, coordinator_session_id, client_request_id, title, objective, plan_confirmed, status, created_at) VALUES ('s1', 'u1', 'c1', 'r1', 't', 'o', 0, 'active', 1)",
    )
    .execute(empty.pool())
    .await;
    assert!(invalid_active.is_err());
}

#[tokio::test]
async fn reopening_worker_store_keeps_state_local_to_the_owning_worker() {
    let workers = tempfile::tempdir().unwrap();
    let owner_path = workers.path().join("owner/swarm.sqlite");
    let other_path = workers.path().join("other/swarm.sqlite");
    let owner = SwarmStore::open_worker_store(&owner_path).await.unwrap();
    owner
        .create_swarm(swarm_params("swarm-1", "coord-1", "req-1"))
        .await
        .unwrap();
    drop(owner);
    let owner = SwarmStore::open_worker_store(&owner_path).await.unwrap();
    let other = SwarmStore::open_worker_store(&other_path).await.unwrap();
    assert!(owner.get_swarm("swarm-1").await.unwrap().is_some());
    assert!(other.get_swarm("swarm-1").await.unwrap().is_none());
}

#[tokio::test]
async fn create_swarm_is_idempotent_on_session_and_client_request_id() {
    let (_, store) = setup_store().await;
    let first = store
        .create_swarm(swarm_params("swarm-1", "coord-1", "req-1"))
        .await
        .unwrap();
    assert!(first.created);
    assert_eq!(first.swarm.status, SwarmStatus::PendingConfirmation);
    assert!(!first.swarm.plan_confirmed);

    let replay = store
        .create_swarm(swarm_params("swarm-2", "coord-1", "req-1"))
        .await
        .unwrap();
    assert!(!replay.created);
    assert_eq!(replay.swarm, first.swarm);

    store
        .update_swarm_status("swarm-1", SwarmStatus::Completed, Some(1_700_000_001))
        .await
        .unwrap();
    let distinct = store
        .create_swarm(swarm_params("swarm-3", "coord-1", "req-2"))
        .await
        .unwrap();
    assert!(distinct.created);
    assert_eq!(distinct.swarm.swarm_id, "swarm-3");

    let replay = store
        .create_swarm(swarm_params("swarm-unused", "coord-1", "req-1"))
        .await
        .unwrap();
    assert!(!replay.created);
    assert_eq!(replay.swarm.swarm_id, "swarm-1");
    assert_eq!(replay.swarm.status, SwarmStatus::Completed);
}

#[tokio::test]
async fn two_worker_store_handles_cannot_start_different_swarms_for_one_session() {
    let worker = tempfile::tempdir().unwrap();
    let path = worker.path().join("swarm.sqlite");
    let first = SwarmStore::open_worker_store(&path).await.unwrap();
    let second = SwarmStore::open_worker_store(&path).await.unwrap();
    let (a, b) = tokio::join!(
        first.create_swarm(swarm_params("swarm-a", "coord-1", "req-a")),
        second.create_swarm(swarm_params("swarm-b", "coord-1", "req-b")),
    );
    let (winner, loser) = match (a, b) {
        (Ok(winner), Err(loser)) | (Err(loser), Ok(winner)) => (winner, loser),
        (a, b) => panic!("expected one winner and one conflict: {a:?}, {b:?}"),
    };
    assert!(winner.created);
    assert_eq!(loser.error_code(), ErrorCode::Conflict);
    let rows = first.list_swarms_for_session("coord-1").await.unwrap();
    assert_eq!(rows, vec![winner.swarm]);
}

#[tokio::test]
async fn confirm_requires_plan_preview_and_active_lookup_tracks_lifecycle() {
    let (_, store) = setup_store().await;
    store
        .create_swarm(swarm_params("swarm-1", "coord-1", "req-1"))
        .await
        .unwrap();
    assert!(store
        .confirm_plan("swarm-1")
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));

    let previewed = store
        .set_plan_preview("swarm-1", &sample_preview(), 3, None)
        .await
        .unwrap();
    assert_eq!(previewed.max_concurrency, 3);
    assert!(previewed.plan_preview.is_some());

    let active = store.confirm_plan("swarm-1").await.unwrap();
    assert_eq!(active.status, SwarmStatus::Active);
    assert!(active.plan_confirmed);
    assert_eq!(store.confirm_plan("swarm-1").await.unwrap(), active);
    assert_eq!(
        store
            .list_swarms_by_status(SwarmStatus::Active)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store
            .get_active_or_pending_for_session("coord-1")
            .await
            .unwrap()
            .unwrap()
            .swarm_id,
        "swarm-1"
    );

    let completed = store
        .update_swarm_status("swarm-1", SwarmStatus::Completed, Some(1_700_000_999))
        .await
        .unwrap();
    assert_eq!(completed.status, SwarmStatus::Completed);
    assert_eq!(completed.closed_at, Some(1_700_000_999));
    assert!(store
        .get_active_or_pending_for_session("coord-1")
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn delayed_settlement_cannot_restore_retired_member() {
    let (_, store) = setup_store().await;
    store
        .create_swarm(swarm_params("swarm-1", "coord-1", "req-1"))
        .await
        .unwrap();
    store
        .add_member(member_params("swarm-1", "api-tests", "session-2"))
        .await
        .unwrap();
    let removed = store
        .update_member_state(state_update(
            SwarmMemberActivityState::Removed,
            None,
            None,
            None,
            Some(1_700_000_012),
        ))
        .await
        .unwrap();
    let stale = store
        .update_member_state(state_update(
            SwarmMemberActivityState::PausedQuota,
            Some("late quota"),
            Some("turn-1"),
            None,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(stale, removed);
    assert_eq!(
        store.get_member("swarm-1", "api-tests").await.unwrap(),
        Some(removed)
    );
}

#[tokio::test]
async fn member_state_transitions_and_conflicts_are_persisted() {
    let (_, store) = setup_store().await;
    store
        .create_swarm(swarm_params("swarm-1", "coord-1", "req-1"))
        .await
        .unwrap();

    let added = store
        .add_member(member_params("swarm-1", "api-tests", "sess-api"))
        .await
        .unwrap();
    assert_eq!(added.activity_state, SwarmMemberActivityState::Working);
    assert_eq!(
        store
            .get_member_by_session("sess-api")
            .await
            .unwrap()
            .unwrap(),
        added
    );

    assert!(store
        .add_member(member_params("swarm-1", "api-tests", "sess-other"))
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert!(store
        .add_member(member_params("swarm-1", "other", "sess-api"))
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));

    let paused = store
        .update_member_state(state_update(
            SwarmMemberActivityState::PausedApproval,
            Some("awaiting approval"),
            Some("turn-9"),
            Some("act-3"),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(
        paused.activity_state,
        SwarmMemberActivityState::PausedApproval
    );
    assert_eq!(paused.pending_turn_id.as_deref(), Some("turn-9"));
    assert_eq!(paused.pending_action_id.as_deref(), Some("act-3"));

    let resumed = store
        .update_member_state(state_update(
            SwarmMemberActivityState::Waiting,
            None,
            None,
            None,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resumed.activity_state, SwarmMemberActivityState::Waiting);
    assert_eq!(
        (resumed.pending_turn_id, resumed.pending_action_id),
        (None, None)
    );

    store
        .mark_member_read("swarm-1", "api-tests", 7)
        .await
        .unwrap();
    store
        .mark_member_read("swarm-1", "api-tests", 3)
        .await
        .unwrap();
    store
        .set_member_landed_rev("swarm-1", "api-tests", "def456")
        .await
        .unwrap();
    let landed = store
        .get_member("swarm-1", "api-tests")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(landed.last_read_seq, 7);
    assert_eq!(landed.landed_rev.as_deref(), Some("def456"));

    let removed = store
        .update_member_state(state_update(
            SwarmMemberActivityState::Removed,
            None,
            None,
            None,
            Some(1_700_000_500),
        ))
        .await
        .unwrap();
    assert_eq!(removed.activity_state, SwarmMemberActivityState::Removed);
    assert_eq!(removed.removed_at, Some(1_700_000_500));
    assert_eq!(store.list_members("swarm-1").await.unwrap().len(), 1);
}

#[tokio::test]
async fn list_swarms_for_session_orders_newest_first_and_scopes_to_session() {
    let (_, store) = setup_store().await;
    let mut first = swarm_params("swarm-1", "coord-a", "req-1");
    first.created_at = 1_700_000_001;
    let mut second = swarm_params("swarm-2", "coord-a", "req-2");
    second.created_at = 1_700_000_005;
    let mut other = swarm_params("swarm-3", "coord-b", "req-3");
    other.created_at = 1_700_000_010;

    store.create_swarm(first).await.unwrap();
    store
        .update_swarm_status("swarm-1", SwarmStatus::Completed, Some(1_700_000_004))
        .await
        .unwrap();
    store.create_swarm(second).await.unwrap();
    store.create_swarm(other).await.unwrap();

    let listed = store.list_swarms_for_session("coord-a").await.unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|s| s.swarm_id.as_str())
            .collect::<Vec<_>>(),
        vec!["swarm-2", "swarm-1"]
    );
    assert!(store
        .list_swarms_for_session("coord-none")
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn delete_member_removes_only_the_named_row() {
    let (_, store) = setup_store().await;
    store
        .create_swarm(swarm_params("swarm-1", "coord-a", "req-1"))
        .await
        .unwrap();
    store
        .add_member(member_params("swarm-1", "w-1", "child-1"))
        .await
        .unwrap();
    store
        .add_member(member_params("swarm-1", "w-2", "child-2"))
        .await
        .unwrap();

    assert!(store.delete_member("swarm-1", "w-2").await.unwrap());
    assert!(!store.delete_member("swarm-1", "w-2").await.unwrap());
    let names: Vec<_> = store
        .list_members("swarm-1")
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.member_name)
        .collect();
    assert_eq!(names, vec!["w-1"]);
    assert!(store
        .get_member_by_session("child-2")
        .await
        .unwrap()
        .is_none());
    store
        .add_member(member_params("swarm-1", "w-2", "child-2"))
        .await
        .unwrap();
}

#[tokio::test]
async fn reopen_swarm_atomically_transitions_status_appends_divider_and_manages_cursors() {
    let (_, store) = setup_store().await;
    let initial = swarm_params("swarm-1", "coord-a", "req-1");
    let initial_budget = initial.budget.clone();
    store.create_swarm(initial).await.unwrap();
    store
        .set_plan_preview("swarm-1", &sample_preview(), 4, initial_budget.as_ref())
        .await
        .unwrap();
    store.confirm_plan("swarm-1").await.unwrap();
    store
        .add_member(member_params("swarm-1", "standing", "sess-s"))
        .await
        .unwrap();
    store
        .add_member(member_params("swarm-1", "ahead", "sess-ahead"))
        .await
        .unwrap();
    store
        .mark_member_read("swarm-1", "ahead", 10)
        .await
        .unwrap();
    store
        .add_member(member_params("swarm-1", "retired", "sess-r"))
        .await
        .unwrap();
    store
        .update_member_state(MemberStateUpdate {
            swarm_id: "swarm-1".into(),
            member_name: "retired".into(),
            activity_state: SwarmMemberActivityState::Removed,
            pause_reason: None,
            pending_turn_id: None,
            pending_action_id: None,
            removed_at: Some(1_700_000_200),
        })
        .await
        .unwrap();

    // Closing @all Summary post at seq=1, stall notified, coordinator wakeup pending.
    let closing = store
        .append_board_post(AppendBoardPostParams {
            swarm_id: "swarm-1".into(),
            sender: "coordinator".into(),
            recipients: vec!["@all".into()],
            kind: SwarmBoardPostKind::Summary,
            outcome: Some(SwarmBoardPostOutcome::Done),
            reply_to_seq: None,
            body: "Round 1 complete".into(),
            evidence: None,
            created_at: 1_700_000_300,
            wake_coordinator: true,
        })
        .await
        .unwrap();
    assert_eq!(closing.seq, 1);
    store.mark_stall_notified("swarm-1", 1).await.unwrap();
    store
        .update_swarm_status("swarm-1", SwarmStatus::Completed, Some(1_700_000_301))
        .await
        .unwrap();

    // 1. Terminal + confirmed reopen inserts divider (seq=2), preserves defaults, and advances cursors in one tx.
    let (reopened, divider) = store
        .reopen_swarm(
            ReopenSwarmParams {
                swarm_id: "swarm-1".into(),
                title: Some("   ".into()),
                objective: "Round 2 objective".into(),
                max_concurrency: None,
                budget: None,
            },
            Some("New turn objective: Round 2 objective".into()),
        )
        .await
        .unwrap();
    let divider = divider.expect("active reopen should emit divider post");
    assert_eq!(divider.seq, 2);
    assert_eq!(divider.kind, SwarmBoardPostKind::Update);
    assert!(divider.recipients.is_empty());
    assert_eq!(reopened.status, SwarmStatus::Active);
    assert_eq!(reopened.title, "Build Swarm");
    assert_eq!(reopened.objective, "Round 2 objective");
    assert_eq!(reopened.max_concurrency, 4);
    assert_eq!(
        reopened.budget.as_ref().unwrap().max_total_tokens,
        Some(50_000)
    );
    assert_eq!(reopened.closed_at, None);
    assert_eq!(reopened.stall_notified_seq, None);
    assert_eq!(reopened.latest_seq, 2);
    assert_eq!(reopened.coordinator_last_read_seq, 2);
    assert!(!reopened.coordinator_wakeup_pending);
    assert_eq!(
        store
            .get_member("swarm-1", "standing")
            .await
            .unwrap()
            .unwrap()
            .last_read_seq,
        2
    );
    assert_eq!(
        store
            .get_member("swarm-1", "ahead")
            .await
            .unwrap()
            .unwrap()
            .last_read_seq,
        10
    );
    assert_eq!(
        store
            .get_member("swarm-1", "retired")
            .await
            .unwrap()
            .unwrap()
            .last_read_seq,
        0
    );

    // 2. Active -> reopen appends divider (seq=3) while preserving unread cursors and wakeup flag.
    let active_post = store
        .append_board_post(AppendBoardPostParams {
            swarm_id: "swarm-1".into(),
            sender: "standing".into(),
            recipients: vec!["@coordinator".into(), "@standing".into()],
            kind: SwarmBoardPostKind::Question,
            outcome: None,
            reply_to_seq: None,
            body: "Need clarification".into(),
            evidence: None,
            created_at: 1_700_000_400,
            wake_coordinator: true,
        })
        .await
        .unwrap();
    assert_eq!(active_post.seq, 3);
    let (active_reopened, active_divider) = store
        .reopen_swarm(
            ReopenSwarmParams {
                swarm_id: "swarm-1".into(),
                title: None,
                objective: "Round 2 refined".into(),
                max_concurrency: None,
                budget: None,
            },
            Some("New turn objective: Round 2 refined".into()),
        )
        .await
        .unwrap();
    assert_eq!(active_divider.unwrap().seq, 4);
    assert_eq!(active_reopened.status, SwarmStatus::Active);
    assert_eq!(active_reopened.latest_seq, 4);
    assert_eq!(active_reopened.coordinator_last_read_seq, 2);
    assert!(active_reopened.coordinator_wakeup_pending);
    assert_eq!(
        store
            .get_member("swarm-1", "standing")
            .await
            .unwrap()
            .unwrap()
            .last_read_seq,
        2
    );

    // 3. Cancelled while !plan_confirmed -> PendingConfirmation (no divider), explicit overrides, and single-live conflict.
    store
        .create_swarm(swarm_params("swarm-2", "coord-b", "req-2"))
        .await
        .unwrap();
    store
        .update_swarm_status("swarm-2", SwarmStatus::Cancelled, Some(1_700_001_000))
        .await
        .unwrap();
    let (reopened_unconfirmed, no_divider) = store
        .reopen_swarm(
            ReopenSwarmParams {
                swarm_id: "swarm-2".into(),
                title: Some("Renamed Swarm".into()),
                objective: "Try again".into(),
                max_concurrency: Some(6),
                budget: Some(SwarmBudget {
                    max_total_tokens: Some(12_000),
                    max_duration_seconds: None,
                }),
            },
            Some("ignored while unconfirmed".into()),
        )
        .await
        .unwrap();
    assert!(no_divider.is_none());
    assert_eq!(
        reopened_unconfirmed.status,
        SwarmStatus::PendingConfirmation
    );
    assert_eq!(reopened_unconfirmed.title, "Renamed Swarm");
    assert_eq!(reopened_unconfirmed.max_concurrency, 6);
    assert_eq!(
        reopened_unconfirmed
            .budget
            .as_ref()
            .unwrap()
            .max_total_tokens,
        Some(12_000)
    );

    let missing_err = store
        .reopen_swarm(
            ReopenSwarmParams {
                swarm_id: "missing-swarm".into(),
                title: None,
                objective: "Nope".into(),
                max_concurrency: None,
                budget: None,
            },
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(missing_err.error_code(), ErrorCode::ResourceNotFound);

    store
        .update_swarm_status("swarm-2", SwarmStatus::Completed, Some(1_700_001_100))
        .await
        .unwrap();
    store
        .create_swarm(swarm_params("swarm-3", "coord-b", "req-3"))
        .await
        .unwrap();
    let conflict_err = store
        .reopen_swarm(
            ReopenSwarmParams {
                swarm_id: "swarm-2".into(),
                title: None,
                objective: "Blocked by swarm-3".into(),
                max_concurrency: None,
                budget: None,
            },
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(conflict_err.error_code(), ErrorCode::Conflict);
}
