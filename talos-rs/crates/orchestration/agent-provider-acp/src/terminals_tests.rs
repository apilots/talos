use super::*;
use agent_client_protocol::v2::schema::{TerminalExitStatus, TerminalOutput};
use serde_json::json;

fn encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn update(value: serde_json::Value) -> TerminalUpdate {
    serde_json::from_value(value).unwrap()
}

#[test]
fn independently_encoded_chunks_preserve_split_utf8_scalars() {
    let mut terminals = Terminals::default();
    terminals
        .chunk(TerminalOutputChunk::new("terminal", encode(&[0xf0, 0x9f])))
        .unwrap();
    let snapshot = terminals
        .chunk(TerminalOutputChunk::new("terminal", encode(&[0x98, 0x80])))
        .unwrap();

    assert_eq!(snapshot.output, "😀".as_bytes());
}

#[test]
fn authoritative_output_replaces_chunks_and_accepts_later_chunks() {
    let mut terminals = Terminals::default();
    terminals
        .chunk(TerminalOutputChunk::new("terminal", encode(b"obsolete")))
        .unwrap();
    terminals
        .update(TerminalUpdate::new("terminal").output(TerminalOutput::new(encode(b"replacement"))))
        .unwrap();
    let snapshot = terminals
        .chunk(TerminalOutputChunk::new("terminal", encode(b" suffix")))
        .unwrap();

    assert_eq!(snapshot.output, b"replacement suffix");
}

#[test]
fn patches_preserve_omitted_fields_and_clear_explicit_nulls() {
    let mut terminals = Terminals::default();
    terminals
        .update(update(json!({
            "terminalId": "terminal",
            "command": "pwd",
            "cwd": "/workspace",
            "size": { "cols": 120, "rows": 40 },
            "capabilities": { "cancel": {} },
            "output": { "data": encode(b"output") },
            "exitStatus": { "exitCode": -2147483649_i64, "signal": "SIGTERM" }
        })))
        .unwrap();
    let retained = terminals.update(TerminalUpdate::new("terminal")).unwrap();
    assert_eq!(
        retained,
        AgentSessionTerminal {
            terminal_id: "terminal".into(),
            command: Some("pwd".into()),
            cwd: Some("/workspace".into()),
            output: b"output".to_vec(),
            output_truncated: false,
            exit_status: Some(AgentTerminalExitStatus {
                exit_code: Some(-2147483649),
                signal: Some("SIGTERM".into()),
            }),
            size: Some(AgentTerminalSize {
                columns: 120,
                rows: 40,
            }),
            cancellable: true,
        }
    );

    let cleared = terminals
        .update(update(json!({
            "terminalId": "terminal",
            "command": null,
            "cwd": null,
            "output": null,
            "exitStatus": null,
            "size": null,
            "capabilities": null
        })))
        .unwrap();
    assert_eq!(
        cleared,
        AgentSessionTerminal {
            terminal_id: "terminal".into(),
            command: None,
            cwd: None,
            output: Vec::new(),
            output_truncated: false,
            exit_status: None,
            size: None,
            cancellable: false,
        }
    );
}

#[test]
fn empty_exit_status_still_marks_terminal_exited() {
    let snapshot = Terminals::default()
        .update(TerminalUpdate::new("terminal").exit_status(TerminalExitStatus::new()))
        .unwrap();

    assert_eq!(
        snapshot.exit_status,
        Some(AgentTerminalExitStatus {
            exit_code: None,
            signal: None,
        })
    );
}

#[test]
fn terminal_metadata_uses_top_level_patch_semantics() {
    let mut terminals = Terminals::default();
    terminals
        .update(update(json!({
            "terminalId": "terminal",
            "_meta": { "keep": true, "remove": 1, "replace": { "old": 1 } }
        })))
        .unwrap();
    terminals
        .update(update(json!({
            "terminalId": "terminal",
            "_meta": { "remove": null, "replace": { "new": 2 } }
        })))
        .unwrap();

    assert_eq!(
        value(&terminals.terminals["terminal"].state.meta),
        json!({ "keep": true, "replace": { "new": 2 } }).as_object()
    );
}

#[test]
fn malformed_output_does_not_admit_a_partial_terminal_patch() {
    let mut terminals = Terminals::default();
    let result = terminals.update(
        TerminalUpdate::new("terminal")
            .command("must not be admitted".to_owned())
            .output(TerminalOutput::new("%%%")),
    );

    assert!(matches!(result, Err(error) if error.is_code(ErrorCode::ProviderUnavailable)));
    assert!(terminals.snapshots().is_empty());
}

#[test]
fn malformed_chunk_does_not_create_terminal_state() {
    let mut terminals = Terminals::default();
    let result = terminals.chunk(TerminalOutputChunk::new("terminal", "%%%"));

    assert!(matches!(result, Err(error) if error.is_code(ErrorCode::ProviderUnavailable)));
    assert!(terminals.snapshots().is_empty());
}

#[test]
fn output_limit_retains_tail_and_replacement_resets_truncation() {
    let mut terminals = Terminals::default();
    let bytes = vec![b'a'; MAX_SESSION_TERMINAL_OUTPUT_BYTES + 1];
    terminals
        .chunk(TerminalOutputChunk::new("terminal", encode(&bytes)))
        .unwrap();
    let snapshot = terminals
        .chunk(TerminalOutputChunk::new("terminal", encode(b"z")))
        .unwrap();
    let mut expected = vec![b'a'; MAX_SESSION_TERMINAL_OUTPUT_BYTES - 1];
    expected.push(b'z');
    assert_eq!(snapshot.output, expected);
    assert!(snapshot.output_truncated);

    let replacement = terminals
        .update(TerminalUpdate::new("terminal").output(TerminalOutput::new(encode(b"new"))))
        .unwrap();
    assert_eq!(replacement.output, b"new");
    assert!(!replacement.output_truncated);
}

#[test]
fn snapshots_keep_terminals_isolated_and_sorted_by_identity() {
    let mut terminals = Terminals::default();
    let z = terminals
        .chunk(TerminalOutputChunk::new("z", encode(b"second")))
        .unwrap();
    let a = terminals
        .chunk(TerminalOutputChunk::new("a", encode(b"first")))
        .unwrap();

    assert_eq!(terminals.snapshots(), vec![a, z]);
}
