use super::super::types::{Cli, Commands};
use super::*;
use clap::Parser;

fn request(arguments: &[&str]) -> NativeSessionRequest {
    let mut arguments = ["talos", "native-session", "--session", "anchor"]
        .into_iter()
        .chain(arguments.iter().copied());
    let cli = Cli::try_parse_from(&mut arguments).unwrap();
    let Some(Commands::NativeSession(command)) = cli.command else {
        panic!("native command");
    };
    let NativeCommands::Manage(operation) = command.command else {
        panic!("management command");
    };
    management_request(command.session, operation).unwrap()
}

#[test]
fn native_inspection_defaults_to_the_current_binding() {
    for (arguments, command) in [
        (
            vec!["capabilities"],
            AgentNativeSessionCommand::Capabilities,
        ),
        (vec!["providers"], AgentNativeSessionCommand::Providers),
        (vec!["auth-status"], AgentNativeSessionCommand::AuthStatus),
        (vec!["cursors"], AgentNativeSessionCommand::Cursors),
        (
            vec!["status"],
            AgentNativeSessionCommand::Status {
                target: AgentNativeSessionTarget::Current,
            },
        ),
        (
            vec!["options"],
            AgentNativeSessionCommand::Options {
                target: Some(AgentNativeSessionTarget::Current),
            },
        ),
        (
            vec!["options", "--defaults"],
            AgentNativeSessionCommand::Options { target: None },
        ),
    ] {
        assert_eq!(
            request(&arguments),
            NativeSessionRequest {
                session_id: "anchor".into(),
                command
            }
        );
    }
}

#[test]
fn native_list_and_target_keep_empty_cursors_and_archive_filters() {
    assert_eq!(
        request(&["list", "--cursor", "", "--archived", "include"]).command,
        AgentNativeSessionCommand::List {
            cursor: Some(String::new()),
            archived: Some(AgentNativeArchiveFilter::Include)
        }
    );
    assert_eq!(
        request(&[
            "status",
            "--target-id",
            "native",
            "--page-cursor",
            "",
            "--archived",
            "only"
        ])
        .command,
        AgentNativeSessionCommand::Status {
            target: AgentNativeSessionTarget::ListEntry {
                session_id: "native".into(),
                page_cursor: Some(String::new()),
                archived: Some(AgentNativeArchiveFilter::Only)
            }
        }
    );
}

#[test]
fn native_targets_require_explicit_page_and_filter_proof() {
    for arguments in [
        vec!["status", "--target-id", "native"],
        vec!["status", "--target-id", "native", "--first-page"],
        vec!["status", "--page-cursor", "cursor", "--archived", "exclude"],
    ] {
        assert!(Cli::try_parse_from(
            ["talos", "native-session", "--session", "anchor"]
                .into_iter()
                .chain(arguments)
        )
        .is_err());
    }
    assert_eq!(
        request(&[
            "status",
            "--target-id",
            "native",
            "--first-page",
            "--archived",
            "exclude"
        ])
        .command,
        AgentNativeSessionCommand::Status {
            target: AgentNativeSessionTarget::ListEntry {
                session_id: "native".into(),
                page_cursor: None,
                archived: Some(AgentNativeArchiveFilter::Exclude)
            }
        }
    );
}

#[test]
fn config_flags_preserve_boolean_false_and_exclude_ambiguous_input() {
    assert_eq!(
        request(&["set-config", "--config-id", "enabled", "--boolean", "false"]).command,
        AgentNativeSessionCommand::SetConfig {
            config_id: "enabled".into(),
            value: AgentNativeConfigValue::Boolean { value: false }
        }
    );
    for arguments in [
        vec!["set-config", "--config-id", "mode"],
        vec![
            "set-config",
            "--config-id",
            "mode",
            "--value-id",
            "fast",
            "--boolean",
            "true",
        ],
        vec!["new", "--config-id", "mode"],
        vec!["new", "--boolean", "false"],
    ] {
        assert!(
            Cli::try_parse_from(["talos", "native-session"].into_iter().chain(arguments)).is_err()
        );
    }
}

#[test]
fn new_and_fork_use_typed_setup_options_on_the_explicit_destination() {
    assert_eq!(
        request(&["new", "--config-id", "mode", "--value-id", "fast"]).command,
        AgentNativeSessionCommand::New {
            config_options: Some(vec![AgentNativeInitialConfigOption {
                config_id: "mode".into(),
                value: AgentNativeConfigValue::Id {
                    value: "fast".into()
                }
            }])
        }
    );
    let fork = request(&[
        "fork",
        "--target-id",
        "saved",
        "--first-page",
        "--archived",
        "exclude",
        "--cursor-id",
        "fork-point",
    ]);
    assert_eq!(fork.session_id, "anchor");
    assert_eq!(
        fork.command,
        AgentNativeSessionCommand::Fork {
            target: AgentNativeSessionTarget::ListEntry {
                session_id: "saved".into(),
                page_cursor: None,
                archived: Some(AgentNativeArchiveFilter::Exclude)
            },
            cursor_id: Some("fork-point".into()),
            config_options: None,
        }
    );
}

#[test]
fn native_lifecycle_commands_remain_distinct() {
    for (arguments, command) in [
        (
            vec!["open"],
            AgentNativeSessionCommand::Open {
                target: AgentNativeSessionTarget::Current,
                config_options: None,
            },
        ),
        (
            vec!["archive"],
            AgentNativeSessionCommand::Archive {
                target: AgentNativeSessionTarget::Current,
                archived: true,
            },
        ),
        (
            vec!["unarchive"],
            AgentNativeSessionCommand::Archive {
                target: AgentNativeSessionTarget::Current,
                archived: false,
            },
        ),
        (
            vec!["delete"],
            AgentNativeSessionCommand::Delete {
                target: AgentNativeSessionTarget::Current,
            },
        ),
        (
            vec!["close"],
            AgentNativeSessionCommand::Close {
                target: AgentNativeSessionTarget::Current,
            },
        ),
        (
            vec!["set-title", "--title", "Renamed"],
            AgentNativeSessionCommand::SetTitle {
                target: AgentNativeSessionTarget::Current,
                title: "Renamed".into(),
            },
        ),
    ] {
        assert_eq!(request(&arguments).command, command);
    }
}

#[test]
fn provider_configuration_uses_only_explicit_input() {
    assert_eq!(
        request(&[
            "set-provider",
            "--provider-id",
            "upstream",
            "--api-type",
            "open-ai",
            "--base-url",
            "http://127.0.0.1:1/v1",
            "--header",
            "X-Fixture",
            "explicit"
        ])
        .command,
        AgentNativeSessionCommand::SetProvider {
            provider_id: "upstream".into(),
            api_type: AgentNativeLlmProtocol::OpenAi,
            base_url: "http://127.0.0.1:1/v1".into(),
            headers: BTreeMap::from([("X-Fixture".into(), "explicit".into())])
        }
    );
    assert_eq!(
        request(&["disable-provider", "--provider-id", "upstream"]).command,
        AgentNativeSessionCommand::DisableProvider {
            provider_id: "upstream".into()
        }
    );
}

#[test]
fn native_management_rejects_missing_talos_anchor() {
    let cli = Cli::try_parse_from(["talos", "native-session", "status"]).unwrap();
    let Some(Commands::NativeSession(command)) = cli.command else {
        panic!("native command");
    };
    let NativeCommands::Manage(operation) = command.command else {
        panic!("management command");
    };
    assert!(management_request(command.session, operation)
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
}

#[test]
fn destination_creation_accepts_explicit_product_binding_without_a_prompt() {
    let cli = Cli::try_parse_from([
        "talos",
        "native-session",
        "create-destination",
        "--session-id",
        "empty",
        "--node",
        "computer",
        "--model",
        "acp:profile",
        "--project",
        "project",
        "--current-directory",
        "/workspace",
    ])
    .unwrap();
    let Some(Commands::NativeSession(command)) = cli.command else {
        panic!("native command");
    };
    let NativeCommands::CreateDestination(destination) = command.command else {
        panic!("destination creation");
    };
    assert!(command.session.is_none());
    assert_eq!(destination.session_id.as_deref(), Some("empty"));
    assert_eq!(destination.node.as_deref(), Some("computer"));
    assert_eq!(destination.model.as_deref(), Some("acp:profile"));
    assert_eq!(destination.project.as_deref(), Some("project"));
    assert_eq!(
        destination.current_directory,
        Some(std::path::PathBuf::from("/workspace"))
    );
}
