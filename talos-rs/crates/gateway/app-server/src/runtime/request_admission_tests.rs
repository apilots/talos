use super::*;

#[tokio::test]
async fn local_requests_and_desktop_input_remain_authenticated_and_responsive_during_remote_wait() {
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let app = Arc::new(MockApp {
        blocked_remote: Some((entered.clone(), release.clone())),
        ..Default::default()
    });
    let (client, server) = duplex(128 * 1024);
    let (client_read, mut client_write) = split(client);
    let (server_read, server_write) = split(server);
    let runtime = tokio::spawn(run_jsonl(
        server_read,
        server_write,
        app.clone(),
        Arc::new(ExistingTokenValidator),
        AppServerConfig {
            auth_enabled: true,
            desktop_host: Some(crate::DesktopHostBridge::new()),
            ..Default::default()
        },
    ));
    let mut output = BufReader::new(client_read).lines();
    client_write
        .write_all(initialize_request_for_kind("desktop").as_bytes())
        .await
        .unwrap();
    read_output_line(&mut output).await;
    let credentials = json!({"credential":{"type":"existing_session_token","token":"user-token"}});
    let remote = json!({"jsonrpc":"2.0","id":10,"method":"user/current","params":{},"actor_credentials":credentials});
    client_write
        .write_all(format!("{remote}\n").as_bytes())
        .await
        .unwrap();
    entered.notified().await;
    for (index, (method, params)) in [
        (
            "desktop/streamSend",
            json!({"streamId":"fixture-stream","dataBase64":"UkZC"}),
        ),
        ("computer/local", json!(null)),
        ("session/list", json!({})),
        ("session/get", json!({"sessionId":"s1"})),
        (
            "session/history",
            json!({"sessionId":"s1","cursor":null,"limit":null}),
        ),
        ("session/active_turn", json!({"sessionId":"s1"})),
        ("project/list", json!({})),
        ("project/read", json!({"project_id":"p1"})),
        ("session/delete", json!({"sessionId":"s1"})),
        ("project/delete", json!({"project_id":"p1"})),
    ]
    .into_iter()
    .enumerate()
    {
        let id = index + 20;
        let request = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params,"actor_credentials":credentials});
        client_write
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            read_output_line(&mut output),
        )
        .await
        .unwrap_or_else(|_| panic!("{method} must finish before remote release"));
        assert_eq!(response["id"], id);
        assert_eq!(result_data(&response), &json!({"ok":true}));
    }
    // These trusted-host bootstrap reads preserve the initialized actor and
    // their original credential exemption; account data still requires a token.
    for (id, method, params) in [
        (40, "desktop/workerIdentity", json!(null)),
        (41, "auth/session/read", json!({})),
    ] {
        let request = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        client_write
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            read_output_line(&mut output),
        )
        .await
        .expect("local Desktop bootstrap must not wait for the Worker");
        assert_eq!(response["id"], id);
        assert_eq!(result_data(&response), &json!({"ok":true}));
    }
    client_write
        .write_all(session_read_request_with_actor_token("bad").as_bytes())
        .await
        .unwrap();
    let denied = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        read_output_line(&mut output),
    )
    .await
    .unwrap();
    assert_eq!(result_error(&denied)["code"], "unauthenticated");
    let expected_actors = ["user-1"; 10]
        .into_iter()
        .chain(["anonymous"; 2])
        .collect::<Vec<_>>();
    assert_eq!(
        app.dispatched_actors.lock().unwrap().as_slice(),
        expected_actors
    );
    release.notify_one();
    assert_eq!(read_output_line(&mut output).await["id"], 10);
    client_write.shutdown().await.unwrap();
    runtime.await.unwrap().unwrap();
}

#[tokio::test]
async fn remote_read_saturation_does_not_block_viewer_admission_or_interrupt() {
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let app = Arc::new(MockApp {
        blocked_remote: Some((entered.clone(), release.clone())),
        ..Default::default()
    });
    let (client, server) = duplex(128 * 1024);
    let (client_read, mut client_write) = split(client);
    let (server_read, server_write) = split(server);
    let runtime = tokio::spawn(run_jsonl(
        server_read,
        server_write,
        app.clone(),
        Arc::new(ExistingTokenValidator),
        AppServerConfig {
            auth_enabled: true,
            desktop_host: Some(crate::DesktopHostBridge::new()),
            ..Default::default()
        },
    ));
    let mut output = BufReader::new(client_read).lines();
    client_write
        .write_all(initialize_request_for_kind("desktop").as_bytes())
        .await
        .unwrap();
    read_output_line(&mut output).await;

    let credentials = json!({"credential":{"type":"existing_session_token","token":"user-token"}});
    for id in 10..15 {
        let list = json!({"jsonrpc":"2.0","id":id,"method":"computer/list","params":{},"actor_credentials":credentials});
        client_write
            .write_all(format!("{list}\n").as_bytes())
            .await
            .unwrap();
        if id < 14 {
            tokio::time::timeout(std::time::Duration::from_secs(1), entered.notified())
                .await
                .expect("remote read entered its wait");
        }
    }
    let rejected = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        read_output_line(&mut output),
    )
    .await
    .expect("remote reads have a four-request limit");
    assert_eq!(rejected["id"], 14);
    assert_eq!(result_error(&rejected)["code"], "conflict");

    let open = json!({"jsonrpc":"2.0","id":15,"method":"desktop/streamOpen","params":{
        "streamId":"71f38d28-9990-4674-a4ce-b8c42e3c65c7",
        "ticket":"119dcd45-351f-4a7c-a27b-9be30b46ced3"
    },"actor_credentials":credentials});
    client_write
        .write_all(format!("{open}\n").as_bytes())
        .await
        .unwrap();
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        read_output_line(&mut output),
    )
    .await
    .expect("viewer admission must complete before the computer list is released");
    assert_eq!(response["id"], 15);
    assert_eq!(result_data(&response), &json!({"ok":true}));
    let interrupt = json!({"jsonrpc":"2.0","id":16,"method":"turn/interrupt","params":{"identity":{"sessionId":"s1","turnId":"turn-1"}},"actor_credentials":credentials});
    client_write
        .write_all(format!("{interrupt}\n").as_bytes())
        .await
        .unwrap();
    let interrupted = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        read_output_line(&mut output),
    )
    .await
    .expect("an interrupt must complete before releasing the remote reads");
    assert_eq!(interrupted["id"], 16);
    assert_eq!(result_data(&interrupted), &json!({"ok":true}));
    assert_eq!(
        app.dispatched_actors.lock().unwrap().as_slice(),
        ["user-1", "user-1"]
    );

    release.notify_waiters();
    let mut replies = Vec::new();
    for _ in 10..14 {
        replies.push(read_output_line(&mut output).await["id"].as_u64().unwrap());
    }
    replies.sort_unstable();
    assert_eq!(replies, [10, 11, 12, 13]);
    client_write.shutdown().await.unwrap();
    runtime.await.unwrap().unwrap();
}

#[tokio::test]
async fn pending_deletion_capacity_cannot_starve_local_queries() {
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let app = Arc::new(MockApp {
        blocked_deletion: Some((entered.clone(), release.clone())),
        ..Default::default()
    });
    let (client, server) = duplex(128 * 1024);
    let (client_read, mut client_write) = split(client);
    let (server_read, server_write) = split(server);
    let runtime = tokio::spawn(run_jsonl(
        server_read,
        server_write,
        app,
        Arc::new(ExistingTokenValidator),
        AppServerConfig::default(),
    ));
    let mut output = BufReader::new(client_read).lines();
    client_write
        .write_all(initialize_request("unused").as_bytes())
        .await
        .unwrap();
    read_output_line(&mut output).await;
    for id in 10..14 {
        let request =
            json!({"jsonrpc":"2.0","id":id,"method":"session/delete","params":{"sessionId":"s1"}});
        client_write
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        entered.notified().await;
    }
    let query = json!({"jsonrpc":"2.0","id":20,"method":"session/list","params":{}});
    client_write
        .write_all(format!("{query}\n").as_bytes())
        .await
        .unwrap();
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        read_output_line(&mut output),
    )
    .await
    .expect("queries have independent capacity");
    assert_eq!(response["id"], 20);
    assert_eq!(result_data(&response), &json!({"ok":true}));
    let excess =
        json!({"jsonrpc":"2.0","id":21,"method":"session/delete","params":{"sessionId":"s1"}});
    client_write
        .write_all(format!("{excess}\n").as_bytes())
        .await
        .unwrap();
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        read_output_line(&mut output),
    )
    .await
    .unwrap();
    assert_eq!(response["id"], 21);
    assert_eq!(result_error(&response)["code"], "conflict");
    release.notify_waiters();
    let mut completed = Vec::new();
    for _ in 0..4 {
        completed.push(read_output_line(&mut output).await["id"].as_i64().unwrap());
    }
    completed.sort_unstable();
    assert_eq!(completed, vec![10, 11, 12, 13]);
    client_write.shutdown().await.unwrap();
    runtime.await.unwrap().unwrap();
}

#[tokio::test]
async fn local_live_subscription_and_unsubscription_progress_during_remote_wait() {
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let app = Arc::new(MockApp {
        blocked_remote: Some((entered.clone(), release.clone())),
        ..Default::default()
    });
    let (live_tx, _live_rx) = broadcast::channel(16);
    *app.live_tx.lock().unwrap() = Some(live_tx);
    let (client, server) = duplex(128 * 1024);
    let (client_read, mut client_write) = split(client);
    let (server_read, server_write) = split(server);
    let runtime = tokio::spawn(run_jsonl(
        server_read,
        server_write,
        app.clone(),
        Arc::new(ExistingTokenValidator),
        AppServerConfig {
            auth_enabled: true,
            ..Default::default()
        },
    ));
    let mut output = BufReader::new(client_read).lines();
    client_write
        .write_all(initialize_request("unused").as_bytes())
        .await
        .unwrap();
    read_output_line(&mut output).await;
    client_write
        .write_all(initialized_notification().as_bytes())
        .await
        .unwrap();
    let credentials = json!({"credential":{"type":"existing_session_token","token":"user-token"}});
    let remote = json!({"jsonrpc":"2.0","id":10,"method":"model/list","params":{"nodeId":"remote"},"actor_credentials":credentials});
    client_write
        .write_all(format!("{remote}\n").as_bytes())
        .await
        .unwrap();
    entered.notified().await;
    let mut request: serde_json::Value = serde_json::from_str(&event_subscribe_request()).unwrap();
    request["actor_credentials"] = credentials.clone();
    client_write
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        read_output_line(&mut output),
    )
    .await
    .expect("local Live subscription must not wait for remote RPC");
    assert_eq!(response["id"], 2);
    let subscription = result_data(&response)["subscriptionId"].as_str().unwrap();
    let sender = app.stream_txs.lock().unwrap()[0].clone();
    sender
        .send(TimelineSubscriptionMessage::Event(Box::new(
            timeline_event("ev_1", 1),
        )))
        .await
        .unwrap();
    let event = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        read_output_line(&mut output),
    )
    .await
    .expect("local Live events must continue during the remote wait");
    assert_eq!(event["params"]["event"]["eventId"], "ev_1");
    let mut unsubscribe: serde_json::Value =
        serde_json::from_str(&event_unsubscribe_request(3, subscription)).unwrap();
    unsubscribe["actor_credentials"] = credentials;
    client_write
        .write_all(format!("{unsubscribe}\n").as_bytes())
        .await
        .unwrap();
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        read_output_line(&mut output),
    )
    .await
    .expect("local Live cancellation must not wait for remote RPC");
    assert_eq!(response["id"], 3);
    assert_eq!(result_data(&response)["unsubscribed"], true);
    assert!(sender
        .send(TimelineSubscriptionMessage::Event(Box::new(
            timeline_event("ev_2", 2)
        )))
        .await
        .is_err());
    release.notify_one();
    assert_eq!(read_output_line(&mut output).await["id"], 10);
    client_write.shutdown().await.unwrap();
    runtime.await.unwrap().unwrap();
}

#[tokio::test]
async fn stdin_eof_cancels_stalled_deletions_before_draining_the_application() {
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let app = Arc::new(MockApp {
        blocked_deletion: Some((entered.clone(), release.clone())),
        ..Default::default()
    });
    let (client, server) = duplex(128 * 1024);
    let (client_read, mut client_write) = split(client);
    let (server_read, server_write) = split(server);
    let mut runtime = tokio::spawn(run_jsonl(
        server_read,
        server_write,
        app.clone(),
        Arc::new(ExistingTokenValidator),
        AppServerConfig::default(),
    ));
    let mut output = BufReader::new(client_read).lines();
    client_write
        .write_all(initialize_request("unused").as_bytes())
        .await
        .unwrap();
    read_output_line(&mut output).await;
    client_write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":10,\"method\":\"session/delete\",\"params\":{\"sessionId\":\"stalled\"}}\n").await.unwrap();
    entered.notified().await;
    client_write.shutdown().await.unwrap();
    let result = tokio::time::timeout(std::time::Duration::from_secs(1), &mut runtime).await;
    if result.is_err() {
        // Release the fixture even on the regression path, without hiding the failure.
        release.notify_waiters();
        runtime.await.unwrap().unwrap();
        panic!("EOF must cancel deletion without waiting for remote release");
    }
    result.unwrap().unwrap().unwrap();
    assert!(
        app.dispatched.lock().unwrap().is_empty(),
        "the stalled request must be cancelled"
    );
    assert_eq!(*app.drained.lock().unwrap(), 1);
}

#[tokio::test]
async fn local_session_request_never_calls_remote_admission() {
    struct HeldAdmission;
    #[async_trait]
    impl ActorCredentialValidator for HeldAdmission {
        async fn validate(&self, _credentials: &ActorCredentials) -> ApplicationResult<Actor> {
            std::future::pending().await
        }
        fn validate_local(&self, credentials: &ActorCredentials) -> ApplicationResult<Actor> {
            ExistingTokenValidator.validate_local(credentials)
        }
    }
    let app = Arc::new(MockApp::default());
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        run_with_app_validator_and_config(
            format!(
                "{}{}",
                initialize_request("secret"),
                session_read_request_with_actor_token("user-token")
            ),
            app.clone(),
            Arc::new(HeldAdmission),
            AppServerConfig {
                auth_enabled: true,
                ..Default::default()
            },
        ),
    )
    .await
    .expect("local stdio requests must not await remote admission");
    assert_eq!(result_data(&parse_output(&output)[1])["ok"], true);
    assert_eq!(*app.dispatched_actors.lock().unwrap(), ["user-1"]);
}
