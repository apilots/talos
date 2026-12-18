//! Acceptance of the real Server→registered Worker Swarm path.
//! Only the model response is controlled; no Swarm or Session ports are mocked.

use super::*;
use talos_types::{
    SwarmBoardListRequest, SwarmBoardPostKind, SwarmConfirmRequest, SwarmGetRequest,
    SwarmMemberActivityState, SwarmStartRequest, SwarmStatus,
};

#[tokio::test]
#[ignore = "requires controlled model; run 24_automation/01_session_automation"]
async fn swarm_worker_business_direct() {
    exercise(AgentNodeTransport::Direct).await;
}

#[tokio::test]
#[ignore = "requires controlled model; run 24_automation/01_session_automation"]
async fn swarm_worker_business_outbound() {
    exercise(AgentNodeTransport::Outbound).await;
}

async fn exercise(transport: AgentNodeTransport) {
    let RegisteredFixture {
        _home,
        runtime,
        actor,
        node_id,
        worker,
        stop,
        serving,
        ..
    } = start_registered(transport).await;
    let dir = _home.path().join("project");
    std::fs::create_dir(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let mut last_error = None;
    let ready = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            match runtime
                .gateway
                .list_skills(
                    &actor,
                    SkillsListRequest {
                        node_id: Some(node_id.clone()),
                        include_disabled: false,
                    },
                )
                .await
            {
                Ok(_) => break,
                Err(error) => last_error = Some(error),
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(
        ready.is_ok(),
        "independently registered Worker not ready: {}",
        last_error.map_or_else(|| "no response".into(), |error| error.to_string())
    );

    let id = uuid::Uuid::new_v4().to_string();
    let case = uuid::Uuid::new_v4().simple().to_string();
    let send = |phase: &str| {
        runtime.gateway.start_turn(
            &actor,
            talos_types::talos::SessionSource::http(),
            StartTurnRequest {
                agent_id: None,
                git_placement: None,
                node_id: Some(node_id.clone()),
                session_id: id.clone(),
                input: AgentUserInput {
                    content: vec![AgentUserContent::Text {
                        text: format!("SWARM_CASE={case}:{phase}"),
                    }],
                },
                model_selection: None,
                user_permission_mode: Some(UserPermissionMode::FullAccess),
                project_id: None,
                current_directory: (phase == "seed").then(|| dir.clone()),
                client_request_id: Some(uuid::Uuid::new_v4().to_string()),
            },
            None,
        )
    };
    let idle = || async {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if runtime
                    .gateway
                    .get_active_turn(
                        &actor,
                        SessionActiveTurnRequest {
                            session_id: id.clone(),
                        },
                    )
                    .await
                    .unwrap()
                    .active_turn
                    .is_none()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("Coordinator Turn settles");
    };
    send("seed").await.unwrap();
    idle().await;
    let start = SwarmStartRequest {
        coordinator_session_id: id.clone(),
        client_request_id: format!("start-{case}"),
        title: None,
        objective: "Verify a real registered Worker runs the whole swarm".into(),
        max_concurrency: Some(2),
        budget: None,
    };
    let swarm = runtime
        .service
        .start_swarm(&actor, start.clone())
        .await
        .unwrap()
        .swarm;
    assert_eq!(swarm.status, SwarmStatus::PendingConfirmation);
    let swarm_id = swarm.swarm_id;
    assert_eq!(
        runtime
            .service
            .start_swarm(&actor, start)
            .await
            .unwrap()
            .swarm
            .swarm_id,
        swarm_id
    );

    let get = || {
        runtime.service.get_swarm(
            &actor,
            SwarmGetRequest {
                coordinator_session_id: id.clone(),
                swarm_id: swarm_id.clone(),
            },
        )
    };
    send("plan").await.unwrap();
    idle().await;
    assert!(get().await.unwrap().swarm.plan_preview.is_some());
    assert_eq!(
        runtime
            .service
            .confirm_swarm(
                &actor,
                SwarmConfirmRequest {
                    coordinator_session_id: id.clone(),
                    swarm_id: swarm_id.clone(),
                }
            )
            .await
            .unwrap()
            .swarm
            .status,
        SwarmStatus::Active
    );

    send("dispatch").await.unwrap();
    let member = tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            let got = get().await.unwrap();
            if let Some(member) = got.members.into_iter().find(|member| {
                member.member_name == "verifier"
                    && member.activity_state == SwarmMemberActivityState::Waiting
                    && member.last_post_seq > 0
            }) {
                break member;
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    })
    .await
    .expect("Worker admits, runs and settles an independent child Turn");
    let record = runtime
        .session_store
        .get_session_record(&member.session_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(record.execution_node_id, node_id);
    assert_ne!(member.session_id, id);

    idle().await;
    send("finish").await.unwrap();
    idle().await;
    assert_eq!(get().await.unwrap().swarm.status, SwarmStatus::Completed);
    let board = runtime
        .service
        .list_swarm_board(
            &actor,
            SwarmBoardListRequest {
                coordinator_session_id: id,
                swarm_id,
                after_seq: None,
                before_seq: None,
                limit: None,
                sender: None,
                recipient: None,
            },
        )
        .await
        .unwrap();
    assert!(board.posts.iter().any(|post| post.sender == "verifier"
        && post.body == "Verification ran on the registered Worker"));
    assert!(board
        .posts
        .iter()
        .any(|post| post.kind == SwarmBoardPostKind::Summary
            && post.body == "Registered Worker verified"));

    worker.shutdown().await.unwrap();
    stop.cancel();
    serving.await.unwrap().unwrap();
    runtime.shutdown_host().await.unwrap();
    runtime.shutdown().await.unwrap();
}
