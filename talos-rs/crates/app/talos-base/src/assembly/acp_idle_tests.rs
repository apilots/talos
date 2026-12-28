use super::*;

async fn fixture(script: &str, idle_timeout_secs: u64, max_idle_processes: usize) -> Fixture {
    Fixture::with_provider(|home, log, journal| {
        make_provider(home, log, journal, script).with_idle_limits(talos_config::AcpConfig {
            idle_timeout_secs,
            max_idle_processes,
        })
    })
    .await
}

async fn wait_for_exit(fixture: &Fixture, count: usize) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while fixture
            .requests()
            .iter()
            .filter(|c| c["event"] == "stdin_eof")
            .count()
            < count
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn capacity_releases_the_oldest_idle_session_and_resumes_its_binding() {
    let fixture = fixture("agent.py", 60, 1).await;
    fixture.run_ok("session-1", "first", "fast").await;
    fixture.run_ok("session-2", "second", "fast").await;
    fixture
        .activity(talos_types::SessionActivityAction::BackgroundWork)
        .await;
    wait_for_exit(&fixture, 1).await;
    let calls = fixture.requests();
    let first = calls
        .iter()
        .find(|call| call["method"] == "session/prompt")
        .unwrap();
    assert_eq!(
        calls.iter().find(|c| c["event"] == "stdin_eof").unwrap()["pid"],
        first["pid"]
    );
    fixture.run_ok("session-2", "still-hot", "fast").await;
    assert_eq!(fixture.method_count("initialize"), 2);
    fixture.run_ok("session-1", "back", "fast").await;
    assert_eq!(fixture.method_count("initialize"), 3);
    assert_eq!(fixture.method_count("session/new"), 2);
    let calls = fixture.requests();
    let resume = calls
        .iter()
        .find(|c| c["method"] == "session/resume")
        .unwrap();
    assert_eq!(resume["params"]["sessionId"], first["params"]["sessionId"]);
    assert_ne!(resume["pid"], first["pid"]);
    fixture.shutdown().await;
}

#[tokio::test]
async fn timeout_preserves_approval_background_work_and_unknown_state() {
    let fixture = fixture("agent.py", 0, 100).await;
    fixture.run_ok("session-1", "watch", "watch").await;
    fixture
        .run_ok("session-2", "no-snapshot", "unknown-work")
        .await;
    let waiting = invoke(
        fixture.harness.as_ref(),
        fixture.params("session-3", "approval", "permissions"),
    )
    .await
    .1;
    assert!(matches!(
        waiting,
        AgentRunSettlement::WaitingForInput { .. }
    ));
    fixture.run_ok("session-4", "idle", "fast").await;
    wait_for_exit(&fixture, 1).await;
    let calls = fixture.requests();
    let idle = calls
        .iter()
        .rev()
        .find(|c| c["method"] == "session/prompt")
        .unwrap();
    let closed: Vec<_> = calls
        .iter()
        .filter(|c| c["method"] == "session/close")
        .map(|c| &c["pid"])
        .collect();
    assert_eq!(closed, vec![&idle["pid"]]);
    assert_eq!(fixture.method_count("session/cancel"), 0);
    fixture
        .activity(talos_types::SessionActivityAction::CancelWork {
            kind: talos_types::AgentWorkKind::Tool,
            id: "job-1".into(),
        })
        .await;
    wait_for_exit(&fixture, 2).await;
    assert_eq!(fixture.method_count("session/close"), 2);
    fixture.shutdown().await;
}

#[tokio::test]
async fn v1_without_background_snapshots_stays_attached() {
    let fixture = fixture("agy.py", 0, 0).await;
    fixture.run_ok("session-1", "first", "fast").await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    fixture.run_ok("session-1", "second", "fast").await;
    assert_eq!(fixture.method_count("session/load"), 0);
    assert_eq!(fixture.method_count("session/new"), 1);
    fixture.shutdown().await;
}

#[tokio::test]
async fn failed_resume_after_reclamation_never_creates_a_replacement() {
    let fixture = fixture("agent.py", 0, 0).await;
    fixture.run_ok("session-1", "first", "fast").await;
    wait_for_exit(&fixture, 1).await;
    std::fs::remove_file(fixture.log.with_extension("native-1.json")).unwrap();
    let result = invoke(
        fixture.harness.as_ref(),
        fixture.params("session-1", "lost", "fast"),
    )
    .await
    .1;
    assert!(matches!(
        result,
        AgentRunSettlement::Finished { result: Err(_), .. }
    ));
    wait_for_exit(&fixture, 2).await;
    assert_eq!(fixture.method_count("session/resume"), 1);
    assert_eq!(fixture.method_count("session/new"), 1);
    fixture.shutdown().await;
}

#[tokio::test]
async fn concurrent_cold_account_reads_share_one_temporary_connection() {
    let fixture = fixture("agent.py", 0, 0).await;
    fixture.run_ok("session-1", "first", "fast").await;
    fixture
        .harness
        .close_session(
            fixture.session.clone(),
            fixture.cursor(&fixture.session).await,
        )
        .await
        .unwrap();
    let read = || fixture.activity(talos_types::SessionActivityAction::AccountStatus);
    tokio::join!(read(), read());
    wait_for_exit(&fixture, 2).await;
    assert_eq!(fixture.method_count("initialize"), 2);
    assert_eq!(fixture.method_count("auth/status"), 2);
    assert_eq!(fixture.method_count("session/new"), 1);
    fixture.shutdown().await;
}

#[tokio::test]
async fn rejected_or_delayed_idle_close_never_kills_new_background_work() {
    for policy in ["reject-close", "defer-close"] {
        let fixture = fixture("agent.py", 0, 0).await;
        fixture.run_ok("session-1", "first", policy).await;
        wait_for_close(&fixture).await;
        // This read is serialized behind the close attempt and must still
        // observe the original process, including after the close timeout.
        let work = fixture
            .activity(talos_types::SessionActivityAction::BackgroundWork)
            .await;
        assert!(
            matches!(work, talos_types::SessionActivityResponse::BackgroundWork { items }
            if items.iter().any(|item| item.id == "job-1"))
        );
        if policy == "defer-close" {
            fixture.signal("fail-close").await;
        }
        fixture
            .activity(talos_types::SessionActivityAction::CancelWork {
                kind: talos_types::AgentWorkKind::Tool,
                id: "job-1".into(),
            })
            .await;
        let calls = fixture.requests();
        let pid = |method| {
            calls.iter().find(|c| c["method"] == method).unwrap()["pid"]
                .as_u64()
                .unwrap()
        };
        assert_eq!(pid("session/prompt"), pid("tool_call/cancel"));
        assert_eq!(fixture.method_count("initialize"), 1);
        assert_eq!(fixture.method_count("session/resume"), 0);
        fixture.shutdown().await;
    }
}

#[tokio::test]
async fn shutdown_reaps_all_processes_even_if_one_native_close_fails() {
    let fixture = Fixture::new().await;
    fixture.run_ok("session-1", "first", "reject-close").await;
    fixture.run_ok("session-2", "second", "fast").await;
    let error = fixture
        .harness
        .shutdown(Duration::from_secs(5))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Cannot close"), "{error}");
    let calls = fixture.requests();
    assert_eq!(fixture.method_count("session/close"), 2);
    let pids = calls
        .iter()
        .filter(|c| c["method"] == "session/prompt")
        .map(|c| c["pid"].as_u64().unwrap())
        .collect::<Vec<_>>();
    assert!(calls
        .iter()
        .any(|c| c["event"] == "stdin_eof" && c["pid"] == pids[1]));
    #[cfg(unix)]
    wait_for_process_exit(pids).await;
}

#[cfg(unix)]
#[tokio::test]
async fn shutdown_reaps_processes_when_foreground_cancel_exhausts_the_deadline() {
    check_shutdown_deadline(Duration::from_secs(5)).await;
}

#[cfg(unix)]
#[tokio::test]
async fn shutdown_reaps_processes_with_no_remaining_budget() {
    check_shutdown_deadline(Duration::ZERO).await;
}

#[cfg(unix)]
async fn check_shutdown_deadline(timeout: Duration) {
    let fixture = Fixture::new().await;
    fixture.run_ok("session-1", "start", "background").await;
    fixture.run_ok("session-2", "idle", "fast").await;
    let params = fixture.params("session-1", "foreground", "cancel-with-background");
    let mut execution = fixture.harness.start(params).await.unwrap();
    execution.admission.permit.consume().await.unwrap();
    wait_block_started(&mut execution.events, "foreground prompt started").await;
    let pids = fixture
        .requests()
        .into_iter()
        .filter(|call| call["method"] == "session/new")
        .map(|call| call["pid"].as_u64().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(pids.len(), 2);
    assert_ne!(pids[0], pids[1]);

    let mut shutdown = fixture.harness.shutdown(timeout);
    if !timeout.is_zero() {
        tokio::select! {
            result = &mut shutdown => panic!("shutdown returned before native cancellation: {result:?}"),
            _ = async {
                while fixture.method_count("session/cancel") == 0 {
                    tokio::task::yield_now().await;
                }
            } => {}
        }
        tokio::time::pause();
        tokio::time::advance(timeout).await;
        tokio::time::resume();
    }
    let error = shutdown.await.unwrap_err();
    assert!(matches!(
        error.error_code(),
        ErrorCode::Timeout | ErrorCode::RunCleanupUnconfirmed
    ));
    // Losing the connection alone must not settle the Turn as a transport failure.
    drop(execution.events);
    match tokio::time::timeout(Duration::from_secs(5), execution.settlement.recv())
        .await
        .expect("shutdown must settle the active Turn")
    {
        Err(error) => assert_eq!(error.error_code(), ErrorCode::RunCleanupUnconfirmed),
        Ok(AgentRunSettlement::Finished { result, .. }) => {
            assert_eq!(result.unwrap_err().error_code(), ErrorCode::Cancelled);
        }
        Ok(_) => panic!("expected a cancelled Turn"),
    }
    wait_for_process_exit(pids).await;
}

#[cfg(unix)]
async fn wait_for_process_exit(pids: Vec<u64>) {
    for pid in pids {
        tokio::time::timeout(Duration::from_secs(5), async {
            while std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .output()
                .unwrap()
                .status
                .success()
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("ACP process still alive after shutdown");
    }
}

async fn wait_for_close(fixture: &Fixture) {
    tokio::time::timeout(Duration::from_secs(12), async {
        while fixture.method_count("session/close") == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn late_close_success_expires_the_old_work_route_before_the_next_sweep() {
    use talos_types::SessionActivityAction as Action;
    let fixture = fixture("agent.py", 0, 0).await;
    fixture.run_ok("session-1", "first", "defer-close").await;
    wait_for_close(&fixture).await;
    fixture.signal("finish-close").await;
    let error = fixture
        .harness
        .session_activity(
            fixture.session.clone(),
            Action::CancelWork {
                kind: talos_types::AgentWorkKind::Tool,
                id: "job-1".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(error.is_code(ErrorCode::ResourceExpired));
    assert_eq!(fixture.method_count("tool_call/cancel"), 0);
    fixture.activity(Action::BackgroundWork).await;
    assert_eq!(fixture.method_count("session/resume"), 1);
    fixture.shutdown().await;
}
