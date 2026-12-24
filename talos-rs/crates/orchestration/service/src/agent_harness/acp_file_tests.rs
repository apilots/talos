use super::*;

#[tokio::test]
async fn completed_workspace_additions_publish_only_the_artifact_once() {
    let fixture = Fixture::new().await;
    let params = fixture.params("session-1", "write", "workspace-files");
    let (events, result) = invoke(fixture.harness.as_ref(), params).await;
    finished(result);
    let saved = fixture._home.path().join("saved");
    assert_eq!(std::fs::read_dir(&saved).unwrap().count(), 1);
    assert_eq!(std::fs::read(saved.join("notes.txt")).unwrap(), b"ready");
    assert!(serde_json::to_string(&events)
        .unwrap()
        .contains(r#""fileId":"saved-notes.txt""#));
    fixture
        .harness
        .shutdown(Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn inline_tool_files_use_saved_library_ids_without_persisting_native_bytes() {
    use talos_types::TalosContentItem;
    let fixture = Fixture::with_fixture("agy.py").await;
    let params = fixture.params("session-1", "render", "files");
    let identity = params.context.identity();
    let (events, settlement) = invoke(fixture.harness.as_ref(), params).await;
    finished(settlement);
    assert_eq!(
        events,
        fixture.journal.turn_events(&identity).await.unwrap()
    );
    let wire = serde_json::to_string(&events).unwrap();
    for private in [
        "iVBORw0KGgoBAgM=",
        "JVBERi0xLjQK",
        "not-a-grant.png",
        "untrusted.invalid",
    ] {
        assert!(!wire.contains(private));
    }
    let history = fixture
        .journal
        .history_messages(&identity, None, 20, 1_000_000)
        .await
        .unwrap();
    let output = history
        .messages
        .iter()
        .flat_map(|message| &message.blocks)
        .find_map(|block| match &block.content {
            AgentMessageBlockContent::ToolResult(result) => Some(&result.content),
            _ => None,
        })
        .expect("completed Tool files");
    assert!(
        matches!(&output[0], TalosContentItem::Text { text } if text == "URL (file:///secret)")
    );
    let TalosContentItem::Json { value } = &output[1] else {
        panic!("expected a file reference")
    };
    assert_eq!(
        serde_json::to_value(value).unwrap()["files"][0]["fileId"],
        "saved-agent-output.pdf"
    );
    assert!(
        matches!(&output[2], TalosContentItem::Image { file_id, mime_type, .. } if file_id == "saved-agent-output.png" && mime_type == "image/png")
    );
    assert_eq!(
        std::fs::read(fixture._home.path().join("saved/agent-output.pdf")).unwrap(),
        b"%PDF-1.4\n"
    );
    fixture
        .harness
        .shutdown(Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn failed_file_import_cannot_settle_or_write_into_the_next_v1_turn() {
    check_failed_file_import(Fixture::with_fixture("agy.py").await, /* v1 */ true).await;
}

#[tokio::test]
async fn failed_file_import_cannot_settle_or_write_into_the_next_v2_turn() {
    let fixture = Fixture::new().await;
    // A rejected prompt never ran, so no idle update will follow it.
    let (_, settlement) = invoke(
        fixture.harness.as_ref(),
        fixture.params("session-1", "rejected", "reject"),
    )
    .await;
    assert!(
        matches!(settlement, AgentRunSettlement::Finished { result: Err(error), .. }
        if error.is_code(ErrorCode::InvalidRequest))
    );
    check_failed_file_import(fixture, /* v1 */ false).await;
}

async fn check_failed_file_import(fixture: Fixture, v1: bool) {
    let harness = fixture.harness.as_ref();
    for (turn, code) in [
        ("bad-mime", ErrorCode::UnsupportedMediaType),
        ("too-early", ErrorCode::Conflict),
    ] {
        let (_, settlement) = invoke(harness, fixture.params("session-1", turn, turn)).await;
        let AgentRunSettlement::Finished { result, .. } = settlement else {
            panic!("expected failure")
        };
        assert!(result.unwrap_err().is_code(code));
        if turn == "bad-mime" {
            // Fill the abandoned queue while cancellation is still unacknowledged.
            let flood = fixture.params("session-2", "flood", "flood");
            finished(invoke(harness, flood).await.1);
        }
    }
    let close = async || {
        let state = fixture
            .journal
            .execution_state(&fixture.session)
            .await
            .unwrap()
            .unwrap();
        harness
            .close_session(fixture.session.clone(), state.history_cursor)
            .await
    };
    if v1 {
        // No native close support. Dropping the route would lose the prompt barrier.
        assert!(close().await.unwrap_err().is_code(ErrorCode::Conflict));
    }
    // A round trip on a different Session orders the late updates and native completion.
    finished(
        invoke(harness, fixture.params("session-2", "barrier", "release"))
            .await
            .1,
    );
    if v1 {
        close().await.unwrap();
    }
    finished(
        invoke(harness, fixture.params("session-1", "next", "next"))
            .await
            .1,
    );
    assert!(!fixture._home.path().join("saved").exists());
    harness.shutdown(Duration::from_secs(5)).await.unwrap();
}
