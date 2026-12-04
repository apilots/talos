//! Lose an outbound create frame or its Worker reply, then recover through inventory.
use super::*;
use inventory::{agent_create_request as request, next_call, worker_reply};
use std::time::Duration;
use talos_coordinator::AgentCoordinator;
use talos_types::AgentListRequest;

enum LostFrame {
    CreateRequest,
    CreateReply,
}

#[tokio::test]
async fn lost_create_request_allows_same_name_with_new_id_after_reconnect() {
    name_recovery(LostFrame::CreateRequest).await;
}

#[tokio::test]
async fn lost_create_reply_keeps_committed_name_occupied_after_reconnect_and_offline() {
    name_recovery(LostFrame::CreateReply).await;
}

async fn name_recovery(lost: LostFrame) {
    let inventory::RemoteAgentFixture {
        runtime,
        actor,
        worker,
        adapter,
        client,
        auth,
        ingress,
        sender,
        mut input,
        worker_config_path,
        _server_home,
        _worker_home,
        ..
    } = inventory::RemoteAgentFixture::connect().await;
    let yaml = talos_config::YamlConfigStore::new(worker_config_path);
    let original = request(&auth.node_id, "first-attempt", "Reviewer");
    let service = runtime.service.clone();
    let caller = actor.clone();
    let mut create = tokio::spawn(async move { service.create_agent(&caller, original).await });
    let frame = tokio::select! {
        result = &mut create => panic!("Create completed before reaching the transport: {result:?}"),
        frame = next_call(&mut input) => frame,
    };

    assert!(matches!(
        frame.request,
        Some(pb::worker_rpc_call::Request::CreateAgentDefinition(_))
    ));
    let committed = matches!(lost, LostFrame::CreateReply);
    if committed {
        assert!(matches!(
            worker_reply(&adapter, frame).await,
            pb::worker_rpc_result::Response::CreateAgentDefinition(response)
                if matches!(response.result, Some(pb::create_agent_definition_response::Result::Value(_)))
        ));
    }
    assert_eq!(
        yaml.load_agent_definitions_raw()
            .unwrap()
            .iter()
            .any(|value| value.id == "first-attempt"),
        committed
    );

    // A different Computer can finish its own write while this request has no reply.
    let saved = tokio::time::timeout(
        Duration::from_secs(2),
        runtime.service.create_agent(
            &actor,
            request("embedded", "other-agent", "Independent name"),
        ),
    )
    .await
    .expect("unrelated Computer writes must keep moving")
    .unwrap();
    assert_eq!(saved.error, None);

    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(10)).await;
    tokio::time::resume();
    let recovery = tokio::select! {
        result = &mut create => panic!("Create completed before inventory reconciliation: {result:?}"),
        frame = next_call(&mut input) => frame,
    };
    assert!(matches!(
        recovery.request,
        Some(pb::worker_rpc_call::Request::ListAgentDefinitions(_))
    ));
    drop(sender);
    drop(input);
    let error = create.await.unwrap().unwrap_err();
    assert!(error.is_code(ErrorCode::Timeout), "{error}");

    // The Server could not confirm what happened, so a different Computer must
    // still reject this name while the original Worker is offline.
    let duplicate = request("embedded", "different-computer", " reviewer ");
    let error = runtime
        .service
        .create_agent(&actor, duplicate.clone())
        .await
        .unwrap_err();
    assert!(error.is_code(ErrorCode::Conflict), "{error}");

    let stop = CancellationToken::new();
    let task = tokio::spawn({
        let auth = auth.clone();
        let stop = stop.clone();
        async move {
            // Delay automatic inventory publication to exercise a fresh editor's
            // on-demand reconciliation with the newly connected Worker.
            client
                .run_execution_connection(auth, adapter, stop, None)
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if runtime
                .coordinator
                .worker_environment(&auth.node_id, &actor.user_id)
                .await
                .is_ok()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the original Worker must reconnect");

    let retry = runtime
        .service
        .create_agent(&actor, request(&auth.node_id, "fresh-attempt", "Reviewer"))
        .await;
    let expected_id = match lost {
        LostFrame::CreateRequest => {
            let saved = retry.unwrap();
            assert_eq!(saved.error, None);
            "fresh-attempt"
        }
        LostFrame::CreateReply => {
            let error = retry.unwrap_err();
            assert!(error.is_code(ErrorCode::Conflict), "{error}");
            "first-attempt"
        }
    };
    let definitions = yaml.load_agent_definitions_raw().unwrap();
    assert_eq!(
        definitions
            .iter()
            .map(|value| value.id.as_str())
            .collect::<Vec<_>>(),
        vec![expected_id]
    );

    stop.cancel();
    task.await.unwrap().unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        let nodes = runtime.node_service.as_ref().unwrap();
        while nodes.available_node_ids().await.contains(&auth.node_id) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the Worker must be offline before the final name check");
    let error = runtime
        .service
        .create_agent(&actor, duplicate)
        .await
        .unwrap_err();
    assert!(error.is_code(ErrorCode::Conflict), "{error}");
    let directory = runtime
        .service
        .list_agents(
            &actor,
            AgentListRequest {
                node_id: Some(auth.node_id),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(directory.data.len(), 1);
    assert_eq!(directory.data[0].agent_ref.agent_id, expected_id);
    assert!(!directory.data[0].available);
    worker.shutdown().await.unwrap();
    ingress.close().await;
    runtime.shutdown().await.unwrap();
}
