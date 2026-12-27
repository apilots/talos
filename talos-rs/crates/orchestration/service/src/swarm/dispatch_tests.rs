use super::*;
use crate::test_support::service_fixture::{
    configured_test_config, test_application_with_storage, TestAgentExecution,
    TestAgentExecutionMode,
};
use crate::Actor;
use std::sync::{Mutex, RwLock};
use talos_agent_api::{AgentMessageBlockContent, AgentUserContent};
use talos_types::swarm::{SwarmStartRequest, TaskStatus};

async fn fixture(mode: TestAgentExecutionMode) -> (tempfile::TempDir, crate::TalosService, Actor) {
    let dir = tempfile::tempdir().unwrap();
    let config = configured_test_config()
        .with_runtime_paths(talos_config::TalosPaths::from_home(dir.path().to_owned()));
    let storage = Arc::new(
        talos_storage::SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    let worktrees = Arc::new(crate::workspace::WorktreeService::new(
        Arc::new(talos_store::test_fixtures::store_from_pool(
            &dir.path().join("test.db"),
            storage.pool().clone(),
        )),
        dir.path().to_owned(),
    ));
    let state = talos_plugin::PluginStateStore::new(dir.path().join("plugin-state"));
    let skill = state.skill_installs_dir().join(".system/swarm/SKILL.md");
    std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
    std::fs::write(
        skill,
        include_str!("../../../../action/skills/builtins/swarm/SKILL.md"),
    )
    .unwrap();
    let plugins = crate::plugins::PluginManagerService::with_manager(
        talos_plugin::PluginManager::with_state_store(config.agent.kernel.plugins.clone(), state),
    );
    let env = crate::computer::Manager::new(
        Arc::new(RwLock::new(config.clone())),
        Some(dir.path().to_owned()),
    )
    .with_plugin_manager(plugins)
    .with_worktrees(worktrees);
    let (service, _) = test_application_with_storage(
        TestAgentExecution::fixture(mode),
        config,
        Some(Arc::new(env)),
        storage,
    )
    .await;
    let actor = Actor::regular("alice");
    service.create_http_session(&actor, "source").await.unwrap();
    (dir, service, actor)
}

fn start() -> SwarmStartRequest {
    SwarmStartRequest {
        session_id: "source".into(),
        objective: "Verify the implementation and preserve $HOME and $loop literally".into(),
        client_request_id: "once".into(),
    }
}

fn confirm(snapshot: &TaskSnapshot) -> PlanDecision {
    PlanDecision {
        task_id: snapshot.task_id.clone(),
        expected_revision: snapshot.revision.clone(),
        action: OwnerAction::Confirm,
        client_request_id: "reviewed".into(),
    }
}

#[tokio::test]
async fn confirmed_swarm_uses_real_harness_and_delivers_each_result_once() {
    let inputs = Arc::new(Mutex::new(vec![]));
    let (_dir, service, actor) =
        fixture(TestAgentExecutionMode::CompleteWithEvidence(inputs.clone())).await;
    let list = service.list_swarms(&actor, "source").await.unwrap();
    assert!(list.enabled && list.tasks.is_empty());
    let preview = service.start_swarm(&actor, start()).await.unwrap();
    assert_eq!(preview.status, TaskStatus::PendingConfirmation);
    assert_eq!(service.start_swarm(&actor, start()).await.unwrap(), preview);
    assert!(inputs.lock().unwrap().is_empty());
    let command = confirm(&preview);
    let decide = || service.decide_swarm_plan(&actor, "source", &command);
    let (first, second) = tokio::join!(decide(), decide());
    assert_eq!(first.unwrap(), second.unwrap());
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            let task = service
                .swarm_task(&actor, "source", &preview.task_id)
                .await
                .unwrap();
            assert_ne!(task.status, TaskStatus::Failed);
            if task.status == TaskStatus::Completed {
                assert_eq!(task.latest_seq, 3);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap();
    service.reconcile_interrupted_deliveries().await.unwrap();
    service.drain_execution_delivery().await;
    let board = service
        .swarm_board_page(&actor, "source", &preview.task_id, Default::default())
        .await
        .unwrap();
    assert_eq!(
        board
            .posts
            .iter()
            .map(|p| p.body.as_str())
            .collect::<Vec<_>>(),
        ["Evidence 1", "Evidence 2", "Evidence 3"]
    );
    let inputs = inputs.lock().unwrap();
    assert_eq!(inputs.len(), 3);
    for (index, message) in inputs.iter().enumerate() {
        let mut selected = Vec::new();
        let mut brief = None;
        for block in &message.blocks {
            match &block.content {
                AgentMessageBlockContent::UserContent(AgentUserContent::SkillSelection {
                    name,
                    ..
                }) => {
                    selected.push(name.as_str());
                }
                AgentMessageBlockContent::UserContent(AgentUserContent::Text { text }) => {
                    brief = Some(text);
                }
                _ => {}
            }
        }
        assert_eq!(selected, ["swarm"]);
        let brief = brief.unwrap();
        assert!(!brief.contains('$'));
        let payload: serde_json::Value =
            serde_json::from_str(brief.lines().last().unwrap()).unwrap();
        assert_eq!(payload["objective"], start().objective);
        assert_eq!(payload["priorResults"].as_array().unwrap().len(), index);
        if index > 0 {
            assert_eq!(
                payload["priorResults"][index - 1]["body"],
                format!("Evidence {index}")
            );
        }
    }
}

#[tokio::test]
async fn recovery_dispatches_missing_wake_and_failure_blocks_downstream_members() {
    let (_dir, service, actor) = fixture(TestAgentExecutionMode::ExecutionFailed).await;
    let preview = service.start_swarm(&actor, start()).await.unwrap();
    let owner = service.swarm_owner(&actor, "source").await.unwrap();
    let host = service.swarm().unwrap();
    host.store
        .decide_swarm_plan(&owner, &confirm(&preview))
        .await
        .unwrap();
    service.reconcile_interrupted_deliveries().await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let task = host
                .store
                .swarm_snapshot(&owner, &preview.task_id)
                .await
                .unwrap();
            if task.status == TaskStatus::Failed {
                assert_eq!(task.latest_seq, 1);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    service.drain_execution_delivery().await;
}

#[tokio::test]
async fn confirmation_serializes_mutating_plans_for_the_same_source() {
    let (_dir, service, actor) = fixture(TestAgentExecutionMode::ExecutionFailed).await;
    let first = service.start_swarm(&actor, start()).await.unwrap();
    let second = service
        .start_swarm(
            &actor,
            SwarmStartRequest {
                client_request_id: "another".into(),
                ..start()
            },
        )
        .await
        .unwrap();
    let owner = service.swarm_owner(&actor, "source").await.unwrap();
    let host = service.swarm().unwrap();
    host.store
        .decide_swarm_plan(&owner, &confirm(&first))
        .await
        .unwrap();
    assert!(host
        .store
        .decide_swarm_plan(&owner, &confirm(&second))
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    let cancel = PlanDecision {
        action: OwnerAction::Cancel,
        client_request_id: "cancel".into(),
        ..confirm(&first)
    };
    host.store.decide_swarm_plan(&owner, &cancel).await.unwrap();
    host.store
        .decide_swarm_plan(&owner, &confirm(&second))
        .await
        .unwrap();
}

#[tokio::test]
async fn draining_host_leaves_unadmitted_reservations_for_recovery() {
    let (_dir, service, actor) = fixture(TestAgentExecutionMode::ExecutionFailed).await;
    let preview = service.start_swarm(&actor, start()).await.unwrap();
    let owner = service.swarm_owner(&actor, "source").await.unwrap();
    let host = service.swarm().unwrap();
    host.store
        .decide_swarm_plan(&owner, &confirm(&preview))
        .await
        .unwrap();
    service.begin_execution_drain();
    service.recover_swarms().await.unwrap();
    service.drain_execution_delivery().await;
    assert_eq!(
        host.store
            .pending_swarm_reservations(&owner, &preview.task_id)
            .await
            .unwrap()
            .len(),
        1
    );
}
