use std::collections::BTreeSet;
use std::str::FromStr;
use std::sync::Arc;

use sqlx::Row;
use talos_error::ErrorCode;
use talos_storage::SqliteStorage;
use talos_types::{
    AgentPath, SwarmBudget, SwarmMemberActivityState, SwarmMemberRole, SwarmPlanMemberSpec,
    SwarmPlanPreview, SwarmStatus, SwarmWorkspaceMode,
};

use super::*;
use crate::migration::{run_migrations, test_migrations_dir};
use crate::sqlite_helpers::empty_in_memory_sqlite;

pub(super) async fn setup_store() -> (Arc<SqliteStorage>, SwarmStore) {
    let storage = crate::in_memory_storage().await.unwrap();
    (storage.clone(), SwarmStore::new(storage))
}

pub(super) fn swarm_params(swarm_id: &str, session_id: &str, req_id: &str) -> CreateSwarmParams {
    CreateSwarmParams {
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
            max_cost_micros: None,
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
async fn migration_creates_swarm_tables_without_modifying_sessions() {
    let before = crate::sqlite_helpers::sqlite_before_migration(202612150001).await;
    let sessions_before: BTreeSet<String> = sqlx::query("PRAGMA table_info(sessions)")
        .fetch_all(before.pool())
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.get::<String, _>("name"))
        .collect();
    run_migrations(before.pool(), &test_migrations_dir())
        .await
        .unwrap();
    let sessions_after: BTreeSet<String> = sqlx::query("PRAGMA table_info(sessions)")
        .fetch_all(before.pool())
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.get::<String, _>("name"))
        .collect();
    assert_eq!(sessions_before, sessions_after);

    let empty = empty_in_memory_sqlite().await.unwrap();
    run_migrations(empty.pool(), &test_migrations_dir())
        .await
        .unwrap();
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

    let distinct = store
        .create_swarm(swarm_params("swarm-3", "coord-1", "req-2"))
        .await
        .unwrap();
    assert!(distinct.created);
    assert_eq!(distinct.swarm.swarm_id, "swarm-3");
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
    let landed = store
        .update_member_worktree("swarm-1", "api-tests", None, None, Some("def456"))
        .await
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
