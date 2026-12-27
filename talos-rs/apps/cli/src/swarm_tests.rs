use super::*;
use crate::{select_mode, Cli, Commands, Mode};
use clap::Parser;
use serde_json::json;

fn mode(args: &[&str], has_system_token: bool) -> Result<Mode, clap::Error> {
    select_mode(
        Cli::try_parse_from(std::iter::once("talos").chain(args.iter().copied()))?,
        has_system_token,
    )
}

#[test]
fn board_requires_a_user_and_an_explicit_task() {
    let args = ["swarm", "board", "--session", "source", "--task", "task"];
    assert!(mode(&args, true).is_err());
    assert!(mode(&args[..4], false).is_err());
    for extra in [&["post"][..], &["--after-seq", "1", "--before-seq", "9"]] {
        assert!(mode(&[&args[..], extra].concat(), false).is_err());
    }
    let paged = [&args[..], &["--after-seq", "7", "--limit", "12"]].concat();
    let Mode::Gateway(api) = mode(&paged, false).unwrap() else {
        panic!()
    };
    assert!(matches!(
        api.command,
        Commands::Swarm(SwarmCommand::Board {
            target: Target { session, task },
            after_seq: Some(7),
            before_seq: None,
            limit: Some(12)
        }) if session == "source" && task == "task"
    ));
}

#[test]
fn owner_decisions_have_exact_targets_and_reject_system_credentials() {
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
