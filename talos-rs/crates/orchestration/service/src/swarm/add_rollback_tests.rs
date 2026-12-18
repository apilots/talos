//! All-or-nothing `Add` batches: a mid-batch failure leaves no sessions, worktrees, or members.

use talos_error::ErrorCode;
use talos_storage::Storage;
use talos_types::{
    SwarmBoardListRequest, SwarmControlResult, SwarmGetRequest, SwarmManagementAction,
    SwarmStartRequest, SwarmWorkspaceMode,
};

use super::test_fixture::{git, sample_plan_action, tool_req, SwarmTestFixture};
use crate::Actor;

const COORD: &str = "coord-rollback";

fn add_two_worktree_shards() -> SwarmManagementAction {
    SwarmManagementAction::Add {
        name: "shard".into(),
        count: Some(2),
        role: None,
        model_selection: None,
        workspace_mode: Some(SwarmWorkspaceMode::Worktree),
        owned_paths: vec![],
        exclusions: vec![],
        dependencies: vec![],
        dod: vec![],
        checks: vec![],
        brief: "Shard the work".into(),
    }
}

async fn session_count(f: &SwarmTestFixture) -> i64 {
    sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sessions")
        .fetch_one(f.storage.pool())
        .await
        .unwrap()
}

fn linked_worktree_count(f: &SwarmTestFixture) -> usize {
    git(&f.repo_dir, &["worktree", "list", "--porcelain"])
        .lines()
        .filter(|line| line.starts_with("worktree "))
        .count()
        - 1
}

#[tokio::test]
async fn add_count_two_rolls_back_first_member_when_second_fails() {
    let f = SwarmTestFixture::new().await;
    let alice = Actor::regular("alice");
    f.create_primary_session(&alice, COORD).await;
    let started = f
        .service
        .start_swarm(
            &alice,
            SwarmStartRequest {
                coordinator_session_id: COORD.into(),
                client_request_id: "req-rollback".into(),
                title: None,
                objective: "Exercise add rollback".into(),
                max_concurrency: Some(4),
                budget: None,
            },
        )
        .await
        .unwrap();
    let swarm_id = started.swarm.swarm_id.clone();
    let plan_turn = f.begin_held_turn(&alice, COORD, "plan").await;
    f.service
        .execute_swarm_tool(tool_req(&plan_turn.caller(), "plan", sample_plan_action()))
        .await
        .unwrap();
    plan_turn.release();
    f.service
        .confirm_swarm(
            &alice,
            talos_types::SwarmConfirmRequest {
                coordinator_session_id: COORD.into(),
                swarm_id: swarm_id.clone(),
            },
        )
        .await
        .unwrap();

    let sessions_before = session_count(&f).await;
    let board_before = f
        .service
        .get_swarm(
            &alice,
            SwarmGetRequest {
                coordinator_session_id: COORD.into(),
                swarm_id: swarm_id.clone(),
            },
        )
        .await
        .unwrap()
        .swarm
        .latest_seq;
    assert_eq!(linked_worktree_count(&f), 0);

    // Inject a deterministic failure on the second member row only: by then member 1 already
    // owns a subagent session, a real Git worktree, and a `waiting` member row.
    f.swarm_storage
        .execute(
            "CREATE TRIGGER fail_second_shard BEFORE INSERT ON swarm_members \
             WHEN NEW.member_name = 'shard-2' \
             BEGIN SELECT RAISE(ABORT, 'injected shard-2 failure'); END",
            &[],
        )
        .await
        .unwrap();

    let turn = f.begin_held_turn(&alice, COORD, "add shards").await;
    let err = f
        .service
        .execute_swarm_tool(tool_req(
            &turn.caller(),
            "add-fail",
            add_two_worktree_shards(),
        ))
        .await
        .unwrap_err();
    assert_ne!(err.error_code(), ErrorCode::Conflict, "{err:?}");

    assert!(f
        .swarm_store
        .list_members(&swarm_id)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(session_count(&f).await, sessions_before);
    assert_eq!(linked_worktree_count(&f), 0);
    let board = f
        .service
        .list_swarm_board(
            &alice,
            SwarmBoardListRequest {
                coordinator_session_id: COORD.into(),
                swarm_id: swarm_id.clone(),
                after_seq: None,
                before_seq: None,
                limit: None,
                sender: None,
                recipient: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(board.latest_seq, board_before, "no brief post on failure");

    // The same batch succeeds once the fault is gone: names, paths, and tree slots were freed.
    f.swarm_storage
        .execute("DROP TRIGGER fail_second_shard", &[])
        .await
        .unwrap();
    let added = f
        .service
        .execute_swarm_tool(tool_req(
            &turn.caller(),
            "add-ok",
            add_two_worktree_shards(),
        ))
        .await
        .unwrap();
    let SwarmControlResult::Add { added_members, .. } = added else {
        panic!("expected Add result, got {added:?}");
    };
    let names: Vec<_> = added_members
        .iter()
        .map(|m| m.member_name.as_str())
        .collect();
    assert_eq!(names, vec!["shard-1", "shard-2"]);
    assert_eq!(session_count(&f).await, sessions_before + 2);
    assert_eq!(linked_worktree_count(&f), 2);
    turn.release();
}
