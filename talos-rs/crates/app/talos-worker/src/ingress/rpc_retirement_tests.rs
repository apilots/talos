use super::*;

#[tokio::test]
async fn remote_history_and_tree_retirement_survive_agent_removal_and_lost_reply() {
    use crate::rpc_host::tests::UnusedFiles;
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let settings = config_with_workspace(home.path(), workspace.path())
        .read()
        .unwrap()
        .clone();
    let worker = crate::TalosWorker::build(
        settings,
        crate::TalosWorkerResources {
            attachment_reader: Arc::new(UnusedFiles),
            tool_image_store: Arc::new(UnusedFiles),
            session_owner: None,
        },
    )
    .await
    .unwrap();
    let store = worker.execution_store();
    let mut root = session_params();
    root.workspace = worker
        .config()
        .read()
        .unwrap()
        .resolve_workspace("workspace-1", "user-1")
        .unwrap();
    let parent = AgentTurnRef::new(&root.session_id, "turn-1");
    let mut child = run_params(AgentTurnRef::new("child", "turn-2"), "second");
    let path = "/root/child".parse::<talos_types::AgentPath>().unwrap();
    child.context.tree_identity = talos_types::SessionTreeIdentity::Subagent {
        parent: parent.clone(),
        tree_root_session_id: root.session_id.clone(),
        path: path.clone(),
    };
    let entry = agent_protocol::ChildSession {
        subagent: talos_types::SubagentRef {
            session_id: "child".into(),
            path,
            parent: parent.clone(),
        },
        agent_id: TEST_AGENT_ID.into(),
        model_selection: Some(child.context.model_selection.clone()),
        created_at: 1,
        last_activity: 1,
    };
    let child_session = child.context.session.clone();
    // Seed completed runs, then drop the provider before opening the RPC boundary.
    for mut params in [run_params(parent, "first"), child] {
        if params.context.session == child_session {
            store
                .import_subagents(&root, Some("user-1"), vec![entry.clone()], false)
                .await
                .unwrap();
        }
        params.context.session.workspace = root.workspace.clone();
        let provider = FakeProvider::new(FakeMode::Release);
        let harness = create_agent_harness(
            TEST_AGENT_ID.into(),
            provider.clone(),
            store.clone(),
            Default::default(),
        );
        let (events, settlement) = start_live(harness.as_ref(), &provider, params).await;
        provider.release.notify_one();
        drain_finished(events, settlement).await.unwrap();
    }
    let (host, _) = worker
        .execution_host("node-1", talos_error::SessionOwnerKind::Server, || {
            crate::ingress::WorkerExecution::new(auth().node_id, worker.config(), vec![])
        })
        .unwrap();
    assert!(worker.router.harness(TEST_AGENT_ID).is_err());
    let adapter = host.adapter();
    register_as(&adapter, 90, "another-user");
    let server = TlsServer::start(home, |builder| {
        builder.add_service(AgentHarnessRpcServer::new(adapter.clone()))
    })
    .await;
    let client = server.client(auth()).await;
    let page = talos_types::SessionSubagentsRequest {
        session_id: root.session_id.clone(),
        cursor: None,
        limit: None,
    };
    // Use the exact saved identity under a different lease, with no live binding.
    assert!(client
        .read_session_execution_state(root.clone())
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    assert!(client
        .retire_session(root.clone(), Default::default())
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    assert!(client
        .session_subagents(root.clone(), page.clone())
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    assert!(!store.is_retired(&root.session_id).await.unwrap());
    adapter.clear_registration();
    register(&adapter, 90);
    for namespace in ["anonymous", "embedded"] {
        let mut claimed = root.clone();
        claimed.session_id = format!("claimed-{namespace}");
        claimed.workspace.user_id = namespace.into();
        client.read_session_execution_state(claimed).await.unwrap();
    }
    let children = client
        .session_subagents(root.clone(), page)
        .await
        .unwrap()
        .children;
    assert_eq!(children[0].subagent, entry.subagent);
    for scope in [child_session, root] {
        let events = client
            .read_session_events(agent_protocol::AgentSessionEventsParams {
                session: scope.clone(),
                after_cursor: None,
                limit: 100,
            })
            .await
            .unwrap();
        assert!(!events.events.is_empty());
        for _ in 0..2 {
            let cursor = client
                .read_session_execution_state(scope.clone())
                .await
                .unwrap()
                .unwrap()
                .history_cursor;
            client.retire_session(scope.clone(), cursor).await.unwrap();
            assert!(store.is_retired(&scope.session_id).await.unwrap());
        }
    }
    server.close().await;
    worker.shutdown().await.unwrap();
}
