use super::*;

#[tokio::test]
async fn native_conversation_receives_only_changed_memory() {
    let fixture = Fixture::new().await;
    let memory = fixture.session.workspace.root.join("MEMORY.md");
    let run = async |turn: &str, text: &str| {
        invoke(
            fixture.harness.as_ref(),
            fixture.params("session-1", turn, text),
        )
        .await
        .1
    };
    std::fs::write(&memory, "first note").unwrap();
    assert!(matches!(
        run("rejected", "reject").await,
        AgentRunSettlement::Finished { result: Err(_), .. }
    ));
    finished(run("retry", "fast").await);
    finished(run("unchanged", "fast").await);
    std::fs::write(&memory, "updated note").unwrap();
    finished(run("updated", "fast").await);
    std::fs::remove_file(&memory).unwrap();
    finished(run("removed", "fast").await);
    finished(run("missing", "fast").await);
    let calls = fixture.requests();
    let prompts = prompt_blocks(&calls);
    assert_eq!(
        prompts.iter().map(|p| p.len()).collect::<Vec<_>>(),
        [2, 2, 1, 2, 2, 1]
    );
    assert_eq!(prompts[0][1], prompts[1][1]);
    assert!(prompts[3][1]["resource"]["text"]
        .as_str()
        .unwrap()
        .contains("updated note"));
}

#[tokio::test]
async fn abandoned_v1_load_releases_on_response_without_native_close() {
    check_abandoned_replay("agy.py", "cancel").await;
}

#[tokio::test]
async fn abandoned_v2_replay_awaits_setup_and_close_even_after_overflow() {
    check_abandoned_replay("agent.py", "overflow").await;
}

#[tokio::test]
async fn cancelled_v2_replay_keeps_a_failed_close_isolated() {
    check_abandoned_replay("agent.py", "cancel").await;
}

async fn check_abandoned_replay(script: &str, cause: &str) {
    let fixture = Fixture::with_fixture(script).await;
    let harness = fixture.harness.as_ref();
    let run = async |session: &str, turn: &str| {
        invoke(harness, fixture.params(session, turn, turn)).await.1
    };
    let blocked = async |turn: &str| {
        assert!(matches!(run("session-1", turn).await,
            AgentRunSettlement::Finished { result: Err(error), .. }
                if error.is_code(ErrorCode::InvalidRequest)));
    };
    let count = |method: &str| fixture.methods().iter().filter(|m| *m == method).count();
    let wait_for = async |method: &str, n| {
        tokio::time::timeout(Duration::from_secs(5), async {
            while count(method) < n {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    };
    finished(run("session-1", "hold-replay").await);
    let mut replay = harness.session_activity(
        fixture.session.clone(),
        talos_types::SessionActivityAction::NativeHistory,
    );
    let v2 = script == "agent.py";
    let setup = if v2 { "session/resume" } else { "session/load" };
    tokio::select! {
        _ = wait_for(setup, 1) => {}
        result = &mut replay => panic!("unexpected replay result: {result:?}"),
    }
    if cause == "overflow" {
        // Stop polling history while a second Session orders a full queue of updates.
        finished(run("session-2", "flood-replay").await);
        let error = tokio::time::timeout(Duration::from_secs(5), replay)
            .await
            .unwrap()
            .unwrap_err();
        assert!(
            error.to_string().contains("replay queue overflow"),
            "{error}"
        );
    } else {
        drop(replay);
    }
    blocked("before-setup").await;
    finished(run("session-2", "finish-replay").await);
    if v2 {
        // The first close detached the original live Session before replay.
        wait_for("session/close", 2).await;
        blocked("before-close").await;
        if cause == "cancel" {
            finished(run("session-2", "fail-close").await);
            blocked("after-failed-close").await;
        } else {
            finished(run("session-2", "finish-close").await);
        }
    }
    assert_eq!(count(setup), 1);
    if !v2 || cause == "overflow" {
        finished(run("session-1", "after-release").await);
    }
    harness.shutdown(Duration::from_secs(5)).await.unwrap();
}
