use super::*;
use crate::{select_mode, Cli, Mode};
use clap::Parser;
use serde_json::json;

fn mode(args: &[&str], role: bool) -> Result<Mode, clap::Error> {
    select_mode(
        Cli::try_parse_from(std::iter::once("talos").chain(args.iter().copied()))?,
        role,
    )
}

#[test]
fn role_channel_only_allows_local_board_calls() {
    for args in [
        &[][..],
        &["tui"],
        &["exec", "hello"],
        &["--browser-mcp"],
        &["status"],
        &["session", "list"],
        &["swarm", "confirm"],
        &["swarm", "board", "post", "--sender", "me"],
        &["swarm", "board", "read", "--session", "other"],
        &[
            "swarm",
            "board",
            "read",
            "--after-seq",
            "1",
            "--before-seq",
            "9",
        ],
        &[
            "--gateway",
            "https://example.org",
            "--token-stdin",
            "swarm",
            "board",
            "post",
        ],
    ] {
        assert!(mode(args, true).is_err(), "{args:?}");
    }
    for action in ["read", "post"] {
        let args = ["swarm", "board", action];
        assert!(mode(&args, false).is_err());
        assert!(matches!(mode(&args, true), Ok(Mode::Gateway(api)) if api.swarm_board().is_some()));
    }
    let Mode::Gateway(api) = mode(
        &[
            "swarm",
            "board",
            "read",
            "--after-seq",
            "7",
            "--limit",
            "12",
        ],
        true,
    )
    .unwrap() else {
        panic!()
    };
    assert!(matches!(
        api.swarm_board(),
        Some(BoardCommand::Read {
            after_seq: Some(7),
            before_seq: None,
            limit: Some(12)
        })
    ));
}

#[test]
fn post_is_typed_and_cannot_select_a_sender_or_target() {
    let value = json!({"clientRequestId":"post-1","expectedRevision":{"objectiveRevision":1,"planRevision":2},"body":"hello"});
    let BoardRequest::Post(post) = read_post(value.to_string().as_bytes()).unwrap() else {
        panic!()
    };
    assert_eq!(serde_json::to_value(post).unwrap(), value);
    for key in [
        "sender",
        "taskId",
        "sessionId",
        "memberId",
        "turnId",
        "grant",
    ] {
        let mut bad = value.clone();
        bad[key] = json!("injected");
        assert!(read_post(bad.to_string().as_bytes()).is_err());
    }
    assert!(read_post(br#"["id",[1,2],"hello"]"#.as_slice()).is_err());
    let mut positional = value.clone();
    positional["expectedRevision"] = json!([1, 2]);
    assert!(read_post(positional.to_string().as_bytes()).is_err());
    let mut nested = value.clone();
    nested["expectedRevision"]["sender"] = json!("injected");
    assert!(read_post(nested.to_string().as_bytes()).is_err());
    assert!(read_post(format!("{value}{value}").as_bytes()).is_err());
    let mut oversized = value.to_string().into_bytes();
    oversized.resize(MAX_FRAME_BYTES + 1, b' ');
    assert!(read_post(oversized.as_slice()).is_err());
}

#[test]
fn owner_decisions_have_exact_targets_and_are_unavailable_to_roles() {
    for action in ["confirm", "reject", "cancel"] {
        let args = [
            "swarm",
            action,
            "--session",
            "source",
            "--task",
            "swarm-id",
            "--request-id",
            "request",
            "--objective-revision",
            "2",
            "--plan-revision",
            "4",
        ];
        assert!(mode(&args, true).is_err());
        assert!(mode(&args[..10], false).is_err());
        let Mode::Gateway(api) = mode(&args, false).unwrap() else {
            panic!()
        };
        assert!(api.swarm_board().is_none());
        let Commands::Swarm(
            SwarmCommand::Confirm(input)
            | SwarmCommand::Reject(input)
            | SwarmCommand::Cancel(input),
        ) = api.command
        else {
            panic!()
        };
        let wire =
            serde_json::to_value(input.request(talos_types::swarm::OwnerAction::Confirm)).unwrap();
        assert_eq!(
            wire,
            json!({"sessionId":"source","decision":{"taskId":"swarm-id","expectedRevision":{"objectiveRevision":2,"planRevision":4},"clientRequestId":"request","action":"confirm"}})
        );
    }
    let status = ["swarm", "status", "--session", "s", "--task", "t"];
    assert!(mode(&status, true).is_err());
    assert!(mode(&status, false).is_ok());
}

#[test]
fn plan_input_leaves_stdin_for_authentication() {
    for path in ["-", "/dev/stdin", "/dev/fd/0", "/proc/self/fd/0", "."] {
        assert_eq!(
            read_plan(std::path::Path::new(path))
                .unwrap_err()
                .to_string(),
            "Provide a regular JSON plan file."
        );
    }
}

#[test]
fn session_start_and_list_require_owner_access_and_leave_exec_literal() {
    let start = [
        "swarm",
        "start",
        "--session",
        "s",
        "--request-id",
        "r",
        "verify",
        "release",
    ];
    let list = ["swarm", "list", "--session", "s"];
    for args in [&start[..], &list[..]] {
        assert!(mode(args, true).is_err());
        assert!(matches!(mode(args, false), Ok(Mode::Gateway(_))));
    }
    let Mode::Gateway(api) = mode(&start, false).unwrap() else {
        panic!()
    };
    let Commands::Swarm(SwarmCommand::Start {
        session,
        request_id,
        objective,
    }) = api.command
    else {
        panic!()
    };
    assert_eq!(session, "s");
    assert_eq!(request_id.as_deref(), Some("r"));
    assert_eq!(objective.join(" "), "verify release");
    assert!(mode(&start[..6], false).is_err());
    assert!(mode(&["swarm", "start", "--session", "s", "  "], false).is_err());
    assert!(mode(&list[..2], false).is_err());
    assert!(matches!(
        mode(&["exec", "/swarm verify"], false),
        Ok(Mode::Exec(_))
    ));
}
