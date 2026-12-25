use chrono::{TimeZone, Utc};

use super::*;
use talos_agent_kernel::{
    EventAuthor, ExecutionBranch, KernelArtifactHeader, KernelSessionArtifactStore,
    KernelSessionSummary, KernelTranscriptAuthPayload, KernelTranscriptEvent,
    KernelTranscriptPayload, KernelWorkingMemory, SessionCompactionState, SessionStateUpdate,
};

fn transcript(timestamp: chrono::DateTime<Utc>) -> KernelTranscriptEvent {
    let mut event = KernelTranscriptEvent::new(
        "session-1",
        "turn-1",
        ExecutionBranch::ModelThinking,
        EventAuthor::Agent,
        KernelTranscriptPayload::SessionState {
            update: SessionStateUpdate::Compaction(SessionCompactionState::normal()),
        },
    );
    event.id = "transcript-1".to_string();
    event.timestamp = timestamp;
    event
}

fn summary(timestamp: chrono::DateTime<Utc>, id: &str) -> KernelSessionSummary {
    KernelSessionSummary {
        version: 2,
        header: KernelArtifactHeader {
            id: id.to_string(),
            session_id: "session-1".to_string(),
            turn_id: None,
            timestamp,
        },
        covers_until_seq: 7,
        source_turn_count: 1,
        content: "Stable session summary".to_string(),
        working_memory: None,
    }
}

#[tokio::test]
async fn transcript_summary_and_reset_follow_provider_session_lifecycle() {
    let workspace = tempfile::tempdir().expect("temp workspace");
    let store = FileKernelSessionArtifactStore;
    let timestamp = Utc.with_ymd_and_hms(2026, 7, 17, 10, 0, 0).unwrap();
    let transcript = transcript(timestamp);
    let summary = summary(timestamp, "summary-1");

    store
        .append_transcript_event(workspace.path(), &transcript)
        .await
        .expect("append transcript");
    let stored: serde_json::Value = serde_json::from_str(
        std::fs::read_to_string(day_file(workspace.path(), "session-1", timestamp))
            .expect("read artifact")
            .lines()
            .next()
            .expect("artifact line"),
    )
    .expect("parse artifact envelope");
    assert_eq!(stored["schema_version"], ARTIFACT_SCHEMA_VERSION);
    store
        .save_summary(workspace.path(), &summary)
        .await
        .expect("save summary");

    assert_eq!(
        store
            .load_transcript_events(
                workspace.path(),
                "session-1",
                Some("turn-1"),
                Some(ExecutionBranch::ModelThinking),
            )
            .await
            .expect("load transcript"),
        vec![transcript]
    );
    assert_eq!(
        store
            .load_summaries(workspace.path(), "session-1", 1)
            .await
            .expect("load summary"),
        vec![summary]
    );

    store
        .reset_session(workspace.path(), "session-1")
        .await
        .expect("reset session");

    assert!(store
        .load_transcript_events(workspace.path(), "session-1", None, None)
        .await
        .expect("load transcript after reset")
        .is_empty());
    assert!(store
        .load_summaries(workspace.path(), "session-1", 1)
        .await
        .expect("load summaries after reset")
        .is_empty());
}

#[test]
fn legacy_session_state_is_migrated_into_the_typed_payload() {
    let timestamp = Utc.with_ymd_and_hms(2026, 7, 17, 10, 0, 0).unwrap();
    let legacy = serde_json::json!({
        "kind": "transcript",
        "record": {
            "id": "transcript-1",
            "session_id": "session-1",
            "invocation_id": "turn-1",
            "branch": "model_thinking",
            "author": "system",
            "payload": { "type": "state_only" },
            "actions": {
                "state_delta": [{
                    "namespace": "session",
                    "key": "session_compaction_state",
                    "value": SessionCompactionState::recovery(),
                }],
                "end_turn": false,
                "transfer_to": null,
                "branch_override": null,
                "rewind_before_invocation_id": null,
                "compaction": null,
            },
            "partial": false,
            "timestamp": timestamp,
        },
    });

    let record = parse_artifact_bytes(
        std::path::Path::new("legacy.jsonl"),
        "line 1",
        legacy.to_string().as_bytes(),
        "session-1",
        false,
        true,
    )
    .expect("migrate legacy transcript")
    .expect("legacy transcript should decode");

    let SessionArtifactRecord::Transcript { record } = record else {
        panic!("expected transcript record");
    };
    assert_eq!(
        record.payload,
        KernelTranscriptPayload::SessionState {
            update: SessionStateUpdate::Compaction(SessionCompactionState::recovery()),
        }
    );
}

#[test]
fn legacy_default_actions_are_removed_from_regular_transcript_events() {
    let timestamp = Utc.with_ymd_and_hms(2026, 7, 17, 10, 0, 0).unwrap();
    let legacy = serde_json::json!({
        "kind": "transcript",
        "record": {
            "id": "transcript-1",
            "session_id": "session-1",
            "invocation_id": "turn-1",
            "branch": "model_thinking",
            "author": "system",
            "payload": {
                "type": "auth",
                "payload": { "provider": "example", "prompt": "Sign in" },
            },
            "actions": {
                "state_delta": [],
                "end_turn": false,
                "transfer_to": null,
                "branch_override": null,
                "rewind_before_invocation_id": null,
                "compaction": null,
            },
            "partial": false,
            "timestamp": timestamp,
        },
    });

    let record = parse_artifact_bytes(
        std::path::Path::new("legacy.jsonl"),
        "line 1",
        legacy.to_string().as_bytes(),
        "session-1",
        false,
        true,
    )
    .expect("migrate legacy transcript")
    .expect("legacy transcript should decode");

    let SessionArtifactRecord::Transcript { record } = record else {
        panic!("expected transcript record");
    };
    assert_eq!(
        record.payload,
        KernelTranscriptPayload::Auth {
            payload: KernelTranscriptAuthPayload {
                provider: "example".to_string(),
                prompt: "Sign in".to_string(),
            },
        }
    );
}

#[tokio::test]
async fn summary_tail_read_is_bounded_to_the_requested_window() {
    let workspace = tempfile::tempdir().expect("temp workspace");
    let store = FileKernelSessionArtifactStore;
    let first = summary(
        Utc.with_ymd_and_hms(2026, 7, 17, 10, 0, 0).unwrap(),
        "summary-1",
    );
    let second = summary(
        Utc.with_ymd_and_hms(2026, 7, 18, 10, 0, 0).unwrap(),
        "summary-2",
    );
    store
        .save_summary(workspace.path(), &first)
        .await
        .expect("save first summary");
    store
        .save_summary(workspace.path(), &second)
        .await
        .expect("save second summary");

    assert_eq!(
        store
            .load_summaries(workspace.path(), "session-1", 1)
            .await
            .expect("load latest summary"),
        vec![second]
    );
}

#[tokio::test]
async fn invalid_transcript_identity_fails_before_writing_state() {
    let workspace = tempfile::tempdir().expect("temp workspace");
    let store = FileKernelSessionArtifactStore;
    let mut invalid = transcript(Utc.with_ymd_and_hms(2026, 7, 17, 10, 0, 0).unwrap());
    invalid.invocation_id.clear();

    store
        .append_transcript_event(workspace.path(), &invalid)
        .await
        .expect_err("invalid transcript identity should fail");
    assert_eq!(
        store
            .session_size_bytes(workspace.path(), "session-1")
            .await
            .expect("read session artifact size"),
        0
    );
}

#[tokio::test]
async fn legacy_v2_summary_without_working_memory_deserializes_as_none() {
    let workspace = tempfile::tempdir().expect("temp workspace");
    let store = FileKernelSessionArtifactStore;
    let timestamp = Utc.with_ymd_and_hms(2026, 7, 17, 10, 0, 0).unwrap();
    let path = day_file(workspace.path(), "session-1", timestamp);
    std::fs::create_dir_all(path.parent().expect("day file parent")).expect("create session dir");
    let legacy_line = serde_json::json!({
        "schema_version": ARTIFACT_SCHEMA_VERSION,
        "kind": "summary",
        "record": {
            "version": 2,
            "header": {
                "id": "legacy-summary-1",
                "session_id": "session-1",
                "turn_id": null,
                "timestamp": timestamp,
            },
            "covers_until_seq": 9,
            "source_turn_count": 3,
            "content": "Legacy summary without working memory",
        }
    });
    std::fs::write(&path, format!("{legacy_line}\n")).expect("write legacy summary");

    let loaded = store
        .load_summaries(workspace.path(), "session-1", 1)
        .await
        .expect("load legacy v2 summary");
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].header.id, "legacy-summary-1");
    assert_eq!(loaded[0].covers_until_seq, 9);
    assert_eq!(loaded[0].working_memory, None);
}

#[tokio::test]
async fn summary_with_working_memory_round_trips_and_clears_on_reset_session() {
    let workspace = tempfile::tempdir().expect("temp workspace");
    let store = FileKernelSessionArtifactStore;
    let timestamp = Utc.with_ymd_and_hms(2026, 7, 17, 10, 0, 0).unwrap();
    let mut record = summary(timestamp, "summary-wm-1");
    record.working_memory = Some(KernelWorkingMemory {
        original_request: Some("Refactor compaction persistence".to_string()),
        done: vec!["Added schema field".to_string()],
        in_progress: vec!["Testing crash recovery".to_string()],
        not_done: vec!["Open PR".to_string()],
        promised: vec!["Report test results".to_string()],
        waiting_on: vec![],
        first_next_action: Some("Run cargo test".to_string()),
        hard_facts: vec!["covers_until_seq=7".to_string()],
    });

    store
        .save_summary(workspace.path(), &record)
        .await
        .expect("save summary with working memory");
    let loaded = store
        .load_summaries(workspace.path(), "session-1", 1)
        .await
        .expect("load summary with working memory");
    assert_eq!(loaded, vec![record]);

    store
        .reset_session(workspace.path(), "session-1")
        .await
        .expect("reset session");
    assert!(store
        .load_summaries(workspace.path(), "session-1", 4)
        .await
        .expect("load summaries after reset")
        .is_empty());
}

#[tokio::test]
async fn partial_trailing_record_without_newline_recovers_last_complete_summary_and_allows_safe_retry(
) {
    let workspace = tempfile::tempdir().expect("temp workspace");
    let store = FileKernelSessionArtifactStore;
    let t1 = Utc.with_ymd_and_hms(2026, 7, 17, 10, 0, 0).unwrap();
    let t2 = Utc.with_ymd_and_hms(2026, 7, 17, 10, 5, 0).unwrap();
    let mut first = summary(t1, "summary-1");
    first.covers_until_seq = 5;
    first.working_memory = Some(KernelWorkingMemory {
        original_request: Some("Complete migration".to_string()),
        not_done: vec!["Step 2".to_string()],
        ..Default::default()
    });
    let mut second = summary(t2, "summary-2");
    second.covers_until_seq = 12;
    second.working_memory = Some(KernelWorkingMemory {
        original_request: Some("Complete migration".to_string()),
        done: vec!["Step 2".to_string()],
        ..Default::default()
    });

    store
        .append_transcript_event(workspace.path(), &transcript(t1))
        .await
        .expect("append transcript");
    store
        .save_summary(workspace.path(), &first)
        .await
        .expect("save first summary");

    // Simulate a crash mid-append leaving a partial JSONL tail without newline.
    let path = day_file(workspace.path(), "session-1", t1);
    let mut raw = std::fs::read(&path).expect("read artifact file");
    raw.extend_from_slice(
        br#"{"schema_version":2,"kind":"summary","record":{"version":2,"header":{"id":"partial"#,
    );
    std::fs::write(&path, raw).expect("write partial tail");

    // Restart recovery must return the last complete summary and transcript.
    let recovered = store
        .load_summaries(workspace.path(), "session-1", 2)
        .await
        .expect("recover last complete summary");
    assert_eq!(recovered, vec![first.clone()]);
    assert_eq!(
        store
            .load_transcript_events(workspace.path(), "session-1", None, None)
            .await
            .expect("recover transcript events")
            .len(),
        1
    );

    // Retrying save_summary must truncate the partial tail and persist cleanly.
    store
        .save_summary(workspace.path(), &second)
        .await
        .expect("retry save_summary after partial tail");
    let after_retry = store
        .load_summaries(workspace.path(), "session-1", 4)
        .await
        .expect("load summaries after retry");
    assert_eq!(after_retry, vec![first, second]);
}

#[tokio::test]
async fn newline_terminated_corrupt_tail_is_rejected_and_left_untouched() {
    let workspace = tempfile::tempdir().expect("temp workspace");
    let store = FileKernelSessionArtifactStore;
    let t1 = Utc.with_ymd_and_hms(2026, 7, 17, 10, 0, 0).unwrap();
    let t2 = Utc.with_ymd_and_hms(2026, 7, 17, 10, 5, 0).unwrap();
    let first = summary(t1, "summary-1");
    let mut second = summary(t2, "summary-2");
    second.covers_until_seq = 14;

    store
        .save_summary(workspace.path(), &first)
        .await
        .expect("save first summary");
    let path = day_file(workspace.path(), "session-1", t1);
    let mut raw = std::fs::read(&path).expect("read artifact file");
    raw.extend_from_slice(b"{\"schema_version\":2,\"kind\":\"summary\"\n");
    std::fs::write(&path, &raw).expect("write corrupt newline-terminated tail");

    store
        .load_summaries(workspace.path(), "session-1", 2)
        .await
        .expect_err("newline-terminated corrupt tail must fail on load");
    store
        .load_transcript_events(workspace.path(), "session-1", None, None)
        .await
        .expect_err("newline-terminated corrupt tail must fail on transcript load");
    assert_eq!(
        std::fs::read(&path).expect("read artifact file after failed load"),
        raw
    );
}

#[tokio::test]
async fn non_eof_corrupt_tail_without_newline_is_rejected_and_left_untouched() {
    let workspace = tempfile::tempdir().expect("temp workspace");
    let store = FileKernelSessionArtifactStore;
    let t1 = Utc.with_ymd_and_hms(2026, 7, 17, 10, 0, 0).unwrap();
    let t2 = Utc.with_ymd_and_hms(2026, 7, 17, 10, 5, 0).unwrap();
    let first = summary(t1, "summary-1");
    let second = summary(t2, "summary-2");

    store
        .save_summary(workspace.path(), &first)
        .await
        .expect("save first summary");
    let path = day_file(workspace.path(), "session-1", t1);
    let mut raw = std::fs::read(&path).expect("read artifact file");
    raw.extend_from_slice(b"{\"corrupt\": ]}");
    std::fs::write(&path, &raw).expect("write syntax-corrupt tail without newline");

    store
        .load_summaries(workspace.path(), "session-1", 2)
        .await
        .expect_err("syntax corruption without newline must surface error on load");
    store
        .save_summary(workspace.path(), &second)
        .await
        .expect_err("syntax corruption without newline must reject append");
    assert_eq!(
        std::fs::read(&path).expect("read artifact file after rejected append"),
        raw
    );
}

#[tokio::test]
async fn incomplete_utf8_tail_without_newline_recovers_and_allows_safe_retry() {
    let workspace = tempfile::tempdir().expect("temp workspace");
    let store = FileKernelSessionArtifactStore;
    let t1 = Utc.with_ymd_and_hms(2026, 7, 17, 10, 0, 0).unwrap();
    let t2 = Utc.with_ymd_and_hms(2026, 7, 17, 10, 5, 0).unwrap();
    let first = summary(t1, "summary-1");
    let mut second = summary(t2, "summary-2");
    second.covers_until_seq = 16;

    store
        .save_summary(workspace.path(), &first)
        .await
        .expect("save first summary");
    let path = day_file(workspace.path(), "session-1", t1);
    let mut raw = std::fs::read(&path).expect("read artifact file");
    // Leading 2 bytes of a 3-byte UTF-8 character ('中' = E4 B8 AD) with no newline.
    raw.extend_from_slice(b"{\"schema_version\":2,\"kind\":\"summary\",\"record\":\"");
    raw.extend_from_slice(&[0xE4, 0xB8]);
    std::fs::write(&path, &raw).expect("write truncated utf8 tail");

    assert_eq!(
        store
            .load_summaries(workspace.path(), "session-1", 2)
            .await
            .expect("recover last complete summary"),
        vec![first.clone()]
    );
    store
        .save_summary(workspace.path(), &second)
        .await
        .expect("retry save_summary after truncated utf8 tail");
    assert_eq!(
        store
            .load_summaries(workspace.path(), "session-1", 4)
            .await
            .expect("load summaries after retry"),
        vec![first, second]
    );
}

#[tokio::test]
async fn append_write_failure_returns_error() {
    let workspace = tempfile::tempdir().expect("temp workspace");
    let store = FileKernelSessionArtifactStore;
    let t1 = Utc.with_ymd_and_hms(2026, 7, 17, 10, 0, 0).unwrap();
    let record = summary(t1, "summary-1");
    let path = day_file(workspace.path(), "session-1", t1);
    // Create a directory at the target file path so append fails deterministically.
    std::fs::create_dir_all(&path).expect("create blocking directory at day_file path");

    store
        .save_summary(workspace.path(), &record)
        .await
        .expect_err("write failure must return an error");
}

#[tokio::test]
async fn corruption_in_middle_of_file_is_surfaced_as_error() {
    let workspace = tempfile::tempdir().expect("temp workspace");
    let store = FileKernelSessionArtifactStore;
    let t1 = Utc.with_ymd_and_hms(2026, 7, 17, 10, 0, 0).unwrap();
    let t2 = Utc.with_ymd_and_hms(2026, 7, 17, 10, 5, 0).unwrap();
    let first = summary(t1, "summary-1");
    let second = summary(t2, "summary-2");

    store
        .save_summary(workspace.path(), &first)
        .await
        .expect("save first summary");
    let path = day_file(workspace.path(), "session-1", t1);
    let mut raw = std::fs::read(&path).expect("read artifact file");
    raw.extend_from_slice(b"{\"corrupt\": \n");
    std::fs::write(&path, raw).expect("inject middle corruption");
    // Append second valid record directly so the corrupt line is no longer at EOF.
    let second_line = serde_json::to_string(&VersionedSessionArtifactRecord {
        schema_version: ARTIFACT_SCHEMA_VERSION,
        record: SessionArtifactRecord::Summary {
            record: Box::new(second),
        },
    })
    .expect("serialize second summary");
    let mut raw = std::fs::read(&path).expect("read artifact file");
    raw.extend_from_slice(format!("{second_line}\n").as_bytes());
    std::fs::write(&path, raw).expect("append second summary after corruption");

    store
        .load_summaries(workspace.path(), "session-1", 2)
        .await
        .expect_err("middle corruption must surface error on summary load");
    store
        .load_transcript_events(workspace.path(), "session-1", None, None)
        .await
        .expect_err("middle corruption must surface error on transcript load");
}
