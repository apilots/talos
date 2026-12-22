use super::*;

#[test]
fn retry_replaces_the_unpublished_tail() {
    let directory = tempfile::tempdir().unwrap();
    let log = TurnLog::new(&directory.path().join("execution.sqlite"));
    let first = serde_json::json!({"text": "first\n一"});
    let unpublished = serde_json::json!({"text": "unpublished"});
    let replacement = serde_json::json!({"text": "next"});
    let initial = log
        .append("session", 0, 0, &[serde_json::to_vec(&first).unwrap()])
        .unwrap();
    let committed_end = initial[0].offset + initial[0].bytes + 1;
    log.append(
        "session",
        0,
        committed_end,
        &[serde_json::to_vec(&unpublished).unwrap()],
    )
    .unwrap();
    let committed = log
        .append(
            "session",
            0,
            committed_end,
            &[serde_json::to_vec(&replacement).unwrap()],
        )
        .unwrap();

    assert_eq!(
        log.read::<serde_json::Value>("session", 0, &[initial[0], committed[0]])
            .unwrap(),
        vec![first, replacement]
    );
    let body = std::fs::read(log.path("session", 0)).unwrap();
    assert_eq!(body.len() as i64, committed_end + committed[0].bytes + 1);
}

#[test]
fn removing_old_generation_keeps_current_log() {
    let directory = tempfile::tempdir().unwrap();
    let log = TurnLog::new(&directory.path().join("execution.sqlite"));
    log.append("session", 0, 0, &[b"0".to_vec()]).unwrap();
    let ranges = log.append("session", 1, 0, &[b"1".to_vec()]).unwrap();
    log.remove("session", 0).unwrap();
    assert!(!log.path("session", 0).exists());
    assert_eq!(log.read::<u32>("session", 1, &ranges).unwrap(), vec![1]);
}

#[test]
fn restart_recovers_only_the_indexed_prefix() {
    let directory = tempfile::tempdir().unwrap();
    let log = TurnLog::new(&directory.path().join("execution.sqlite"));
    let initial = log.append("session", 0, 0, &[b"1".to_vec()]).unwrap();
    let end = initial[0].end();
    log.append("session", 0, end, &[b"2".to_vec()]).unwrap();
    log.append("unpublished-child", 0, 0, &[b"3".to_vec()])
        .unwrap();
    let staged = log.path("another-child", 0).with_extension("forking");
    std::fs::write(&staged, b"unfinished").unwrap();

    log.recover(vec![("session".into(), 0, end)]).unwrap();

    assert_eq!(std::fs::read(log.path("session", 0)).unwrap(), b"1\n");
    assert!(!log.path("unpublished-child", 0).exists());
    assert!(!staged.exists());
}

#[test]
fn invalid_fork_source_removes_the_incomplete_copy() {
    use talos_agent_api::{AgentEvent, AgentEventPayload, AgentTurnRef, AgentTurnStarted};

    let directory = tempfile::tempdir().unwrap();
    let log = TurnLog::new(&directory.path().join("execution.sqlite"));
    let event = AgentEvent {
        identity: AgentTurnRef::new("parent", "turn"),
        sequence: 1,
        occurred_at: 1,
        payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
    };
    let ranges = log
        .append(
            "parent",
            0,
            0,
            &[serde_json::to_vec(&event).unwrap(), b"invalid".to_vec()],
        )
        .unwrap();

    assert!(log.copy_prefix("parent", 0, &ranges, &[], "child").is_err());
    assert!(!log.path("child", 0).with_extension("forking").exists());
}

#[test]
fn talos_db_stores_turn_logs_under_sibling_history_directory() {
    assert_eq!(
        TurnLog::new(Path::new("/tmp/data/talos.db")).path("session", 0),
        TurnLog {
            root: PathBuf::from("/tmp/data/history"),
        }
        .path("session", 0)
    );
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path().join("data");
    let log = TurnLog::new(&data_dir.join("talos.db"));
    log.append("session", 0, 0, &[b"1".to_vec()]).unwrap();
    assert!(data_dir.join("history").is_dir());
    assert!(log.path("session", 0).starts_with(data_dir.join("history")));
    assert!(log.path("session", 0).exists());
    assert!(!data_dir.join("worker").exists());
}
