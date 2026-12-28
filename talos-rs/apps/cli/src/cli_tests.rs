use super::*;

#[test]
fn parses_exec_command() {
    for (args, expected) in [
        (vec!["talos", "exec", "hello"], false),
        (
            vec!["talos", "exec", "--dangerously-skip-permissions", "hello"],
            true,
        ),
    ] {
        let cli = Cli::try_parse_from(args).unwrap();
        assert!(
            matches!(cli.command, Some(Commands::Exec(cmd)) if cmd.dangerously_skip_permissions == expected)
        );
    }
}

#[test]
fn plugin_install_keeps_target_commit_and_explicit_install_policy() {
    let cli = Cli::try_parse_from([
        "talos",
        "plugin",
        "install",
        "plugin-browser",
        "--node",
        "computer-1",
        "--commit",
        "fixed-revision",
        "--disabled",
        "--replace",
    ])
    .unwrap();
    let Some(Commands::Plugin(types::PluginCmd { node, command })) = cli.command else {
        panic!("expected Plugin command");
    };
    assert_eq!(node.as_deref(), Some("computer-1"));
    assert!(matches!(command, types::PluginCommands::Installation(
        types::PluginInstallationCommand::Install {
            plugin_id, commit: Some(commit), disabled: true, replace: true,
        }
    ) if plugin_id == "plugin-browser" && commit == "fixed-revision"));
}

#[test]
fn plugin_lifecycle_uses_install_ids_and_preserves_the_selected_computer() {
    for operation in ["enable", "disable", "update", "uninstall"] {
        let cli = Cli::try_parse_from([
            "talos",
            "plugin",
            "--node",
            "computer-2",
            operation,
            "install-existing",
        ])
        .unwrap();
        let Some(Commands::Plugin(types::PluginCmd { node, command })) = cli.command else {
            panic!("expected Plugin command");
        };
        assert_eq!(node.as_deref(), Some("computer-2"));
        use types::PluginInstallationCommand::{Disable, Enable, Uninstall, Update};
        let install_id = match command {
            types::PluginCommands::Installation(
                Enable { install_id }
                | Disable { install_id }
                | Update { install_id, .. }
                | Uninstall { install_id },
            ) => install_id,
            _ => panic!("expected existing installation command"),
        };
        assert_eq!(install_id, "install-existing");
    }
    let cli = Cli::try_parse_from(["talos", "plugin", "list"]).unwrap();
    assert!(matches!(
        cli.command,
        Some(Commands::Plugin(types::PluginCmd {
            node: None,
            command: types::PluginCommands::List,
        }))
    ));
}

#[test]
fn goal_and_loop_cli_require_an_existing_session_and_preserve_named_actions() {
    assert!(Cli::try_parse_from(["talos", "goal", "start", "objective"]).is_err());
    assert!(Cli::try_parse_from(["talos", "loop", "list"]).is_err());
    let goal = Cli::try_parse_from([
        "talos",
        "goal",
        "--session",
        "s",
        "clear",
        "--id",
        "old-goal",
    ])
    .unwrap();
    assert!(
        matches!(goal.command,Some(Commands::Goal(types::GoalCmd {session,command:Some(types::GoalCommands::Clear {id:Some(id)})})) if session=="s" && id=="old-goal")
    );
    let loop_cmd = Cli::try_parse_from([
        "talos",
        "loop",
        "--session",
        "s",
        "edit",
        "loop-1",
        "--every",
        "5",
        "new prompt",
    ])
    .unwrap();
    assert!(
        matches!(loop_cmd.command,Some(Commands::Loop(types::LoopCmd {session,command:Some(types::LoopCommands::Edit {id,every:Some(5),dynamic:false,prompt})})) if session=="s" && id=="loop-1" && prompt==vec!["new prompt"])
    );
    assert!(Cli::try_parse_from([
        "talos",
        "loop",
        "--session",
        "s",
        "start",
        "--every",
        "5",
        "--dynamic",
        "prompt"
    ])
    .is_err());
}
#[test]
fn cli_flags_build_typed_schedules_without_parsing_or_rewriting_prompt() {
    use talos_sdk::{LoopAction, LoopSchedule};
    let prompt = "5m 每 10 分钟检查 CI";
    assert_eq!(
        automation::loop_create(prompt.into(), Some(5), false).unwrap(),
        LoopAction::Create {
            prompt: prompt.into(),
            schedule: LoopSchedule::FixedInterval { minutes: 5 }
        }
    );
    assert_eq!(
        automation::loop_create(prompt.into(), None, true).unwrap(),
        LoopAction::Create {
            prompt: prompt.into(),
            schedule: LoopSchedule::ModelDecided {}
        }
    );
    assert_eq!(
        automation::loop_schedule(None, false).unwrap(),
        LoopSchedule::ModelDecided {}
    );
    assert!(automation::loop_schedule(Some(0), false).is_err());
    assert!(automation::loop_schedule(Some(5), true).is_err());
}
#[test]
fn native_jobs_cli_requires_computer_and_keeps_owner_scoped_action() {
    assert!(Cli::try_parse_from(["talos", "automation", "jobs", "list"]).is_err());
    let command = Cli::try_parse_from([
        "talos",
        "automation",
        "jobs",
        "--computer",
        "computer-1",
        "run-once",
        "profile-usage-retention",
    ])
    .unwrap();
    assert!(
        matches!(command.command,Some(Commands::Automation(types::AutomationCmd {command:types::AutomationCommands::Jobs {computer,command:Some(types::JobCommands::RunOnce {id})}})) if computer=="computer-1" && id=="profile-usage-retention")
    );
}

#[test]
fn foreground_creation_uses_owner_receipt_even_when_snapshot_is_already_empty() {
    use talos_sdk::{
        AutomationControlResult, AutomationEffect, AutomationObjectRef, SessionAutomationSnapshot,
    };
    let mut result = AutomationControlResult {
        snapshot: SessionAutomationSnapshot {
            session_id: "s".into(),
            goal: None,
            loops: vec![],
        },
        effect: AutomationEffect::Applied,
        bound_origin: None,
        created_object: Some(AutomationObjectRef::Loop {
            loop_id: "exact-created-loop".into(),
        }),
    };
    assert_eq!(
        automation::created_target(&result).unwrap(),
        AutomationObjectRef::Loop {
            loop_id: "exact-created-loop".into()
        }
    );
    result.created_object = None;
    assert!(automation::created_target(&result).is_err());
}

#[test]
fn definition_commands_do_not_start_a_second_executor() {
    for args in [
        vec!["talos", "goal", "--session", "s1", "show"],
        vec!["talos", "goal", "--session", "s1", "pause"],
        vec!["talos", "goal", "--session", "s1", "clear"],
        vec![
            "talos",
            "goal",
            "--session",
            "s1",
            "edit",
            "updated objective",
        ],
        vec!["talos", "loop", "--session", "s1", "list"],
        vec!["talos", "loop", "--session", "s1", "stop", "loop-1"],
        vec!["talos", "loop", "--session", "s1", "clear", "loop-1"],
        vec!["talos", "automation", "list"],
        vec!["talos", "session", "list"],
        vec!["talos", "session", "info", "s1"],
        vec!["talos", "session", "set-model", "s1", "provider:model"],
        vec!["talos", "models"],
        vec!["talos", "status"],
    ] {
        assert!(matches!(parse(args), Ok(Mode::Gateway(_))));
    }
    for args in [
        vec!["talos", "plugin", "list"],
        vec!["talos", "goal", "--session", "s1", "start", "task"],
        vec!["talos", "goal", "--session", "s1", "resume"],
        vec![
            "talos",
            "loop",
            "--session",
            "s1",
            "start",
            "--every",
            "1",
            "task",
        ],
    ] {
        assert!(matches!(parse(args), Ok(Mode::Gateway(_))));
    }
}

#[test]
fn only_host_modes_are_local() {
    assert!(matches!(parse(["talos"]), Ok(Mode::Tui)));
    assert!(matches!(parse(["talos", "tui"]), Ok(Mode::Tui)));
    assert!(matches!(
        parse(["talos", "exec", "task"]),
        Ok(Mode::Exec(_))
    ));
    for args in [
        vec!["--gateway", "https://example.org", "status"],
        vec!["--token-stdin", "models"],
        vec!["--gateway", "https://example.org", "--token-stdin", "tui"],
        vec![
            "--gateway",
            "https://example.org",
            "--token-stdin",
            "exec",
            "task",
        ],
    ] {
        assert!(parse(std::iter::once("talos").chain(args)).is_err());
    }
    assert!(
        matches!(parse(["talos","--gateway","https://example.org","--token-stdin","status"]),Ok(Mode::Gateway(cmd)) if cmd.gateway.as_deref()==Some("https://example.org"))
    );
}

#[test]
fn parses_artifact_and_file_commands() {
    for args in [
        vec![
            "talos",
            "artifacts",
            "publish",
            "--session",
            "s7",
            "--",
            "./chart.png",
        ],
        vec![
            "talos",
            "artifacts",
            "publish",
            "--acp-session",
            "native7",
            "--provider",
            "codex",
            "--title",
            "Quarterly report",
            "--group",
            "q4",
            "--request-id",
            "req_72",
            "--",
            "./report.pdf",
        ],
        vec![
            "talos",
            "artifacts",
            "list",
            "--session",
            "s7",
            "--project",
            "proj-1",
            "--cursor",
            "cur-1",
            "--limit",
            "20",
            "--json",
        ],
        vec!["talos", "artifacts", "list", "--without-project"],
        vec![
            "talos",
            "files",
            "download",
            "file9",
            "--output",
            "./out.pdf",
        ],
    ] {
        assert!(matches!(parse(args), Ok(Mode::Gateway(_))));
    }
}

#[test]
fn worktree_requires_a_talos_session_and_an_absolute_bind_target() {
    for args in [
        vec!["status"],
        vec!["create", "--base", "main"],
        vec!["remove", "--session", "s7", "--checkout", "/repo/B"],
        vec![
            "remove",
            "--session",
            "s7",
            "--checkout",
            "/repo/B",
            "--merged-into",
            "refs/heads/main",
            "--yes",
        ],
        vec!["respond-removal", "--session", "s7"],
        vec!["list", "--session", "  "],
        vec!["unbind", "--acp-session", "native"],
        vec!["bind", "--session", "s7"],
        vec!["bind", "--session", "s7", "--checkout", "../B"],
        vec!["unbind", "--session", "s7", "--checkout", "/repo/B"],
    ] {
        assert!(parse(["talos", "worktree"].into_iter().chain(args)).is_err());
    }
}

mod gateway_behavior {
    use super::*;
    use serde_json::{json, Value};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::thread::{self, JoinHandle};
    use std::time::Duration;
    use talos_sdk::{connect_gateway, GatewayClientConfig};

    // Serve only the expected typed Gateway reads. Any mutation or unexpected
    // request fails the test when the fixture thread is joined.
    fn gateway(responses: Vec<(&'static str, Value)>) -> (String, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            for (method, data) in responses {
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                let (mut stream, _) = loop {
                    match listener.accept() {
                        Ok(connection) => break connection,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            assert!(
                                std::time::Instant::now() < deadline,
                                "missing {method} request"
                            );
                            thread::sleep(Duration::from_millis(10));
                        }
                        Err(error) => panic!("Gateway fixture accept failed: {error}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(10)))
                    .unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with("POST /v1/app/request "));
                let mut length = None;
                loop {
                    line.clear();
                    assert!(
                        reader.read_line(&mut line).unwrap() > 0,
                        "incomplete request headers"
                    );
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':') {
                        if name.eq_ignore_ascii_case("content-length") {
                            length = Some(value.trim().parse::<usize>().unwrap());
                        }
                    }
                }
                let mut body = vec![0; length.unwrap()];
                reader.read_exact(&mut body).unwrap();
                let request: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(request["method"], method);
                if matches!(method, "session/active_turn" | "automation/read") {
                    assert_eq!(request["params"]["sessionId"], "session-1");
                }
                let response = json!({"status":"success", "data":data}).to_string();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    response.len(),
                    response
                )
                .unwrap();
            }
        });
        (origin, server)
    }

    async fn client(origin: &str) -> talos_sdk::AppServerClient {
        let config = GatewayClientConfig::explicit(origin, "fixture".to_owned().into()).unwrap();
        connect_gateway(config).await.unwrap()
    }

    #[tokio::test]
    async fn agents_send_forwards_agent_ref_text_and_request_id() {
        let cli = Cli::try_parse_from([
            "talos",
            "agents",
            "--node",
            "computer-1",
            "send",
            "linus",
            "hello primary",
            "--request-id",
            "req-42",
        ])
        .unwrap();
        let Some(Commands::Agents(types::AgentsCmd {
            node,
            command:
                types::AgentCommands::Send {
                    agent_id,
                    text,
                    request_id,
                },
        })) = cli.command
        else {
            panic!("expected Agents send command");
        };
        assert_eq!(node.as_deref(), Some("computer-1"));
        assert_eq!(agent_id, "linus");
        assert_eq!(text, "hello primary");
        assert_eq!(request_id.as_deref(), Some("req-42"));

        let (origin, server) = gateway(vec![(
            "agent/send",
            json!({
                "requestId": "req_1",
                "messageId": "msg_1",
                "sessionId": "primary-linus",
                "turnId": "turn_1",
                "status": "accepted"
            }),
        )]);
        let mut client = client(&origin).await;
        let Mode::Gateway(api) = parse([
            "talos",
            "agents",
            "send",
            "linus",
            "hello primary",
            "--request-id",
            "req-42",
        ])
        .unwrap() else {
            panic!("expected Gateway command");
        };
        let mut output = Vec::new();
        run_api(api, &mut client, &mut output).await.unwrap();
        let rendered: Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(rendered["sessionId"], "primary-linus");
        assert_eq!(rendered["turnId"], "turn_1");
        assert_eq!(rendered["status"], "accepted");
        server.join().unwrap();
    }

    #[tokio::test]
    async fn status_prints_primary_session_count_to_injected_writer() {
        let (origin, server) = gateway(vec![
            ("session/count", json!({"count": 7})),
            (
                "model/list",
                json!({
                    "models": [],
                    "defaultModelSelection": {
                        "modelRef": {"provider": "fixture", "id": "fixture"},
                        "reasoningEffort": null
                    }
                }),
            ),
        ]);
        let mut client = client(&origin).await;
        let Mode::Gateway(api) = parse(["talos", "status"]).unwrap() else {
            panic!("expected Gateway command");
        };
        let mut output = Vec::new();
        run_api(api, &mut client, &mut output).await.unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "Status: Talos runtime accessible\nActive sessions: 7\nAvailable models: 0\n"
        );
        server.join().unwrap();
    }

    fn active_turn(goal_id: &str) -> Value {
        json!({
            "activeTurn": {
                "automationInput": {
                    "messageId": "message-1",
                    "origin": {"type": "goal", "goalId": goal_id, "objectiveRevision": 1}
                },
                "identity": {"sessionId": "session-1", "turnId": "turn-1"},
                "initialMessageId": "message-1",
                "state": "running",
                "cancellationRequested": true,
                "lastEventId": "event-1",
                "updatedAt": 1,
                "lastSequence": 1,
                "lastEventSeq": 1,
                "messages": [],
                "metrics": talos_sdk::AgentRunMetrics::default(),
                "pendingInput": null,
                "notices": []
            },
            "lastCompletedEventSeq": 0,
            "latestEventId": "event-1"
        })
    }

    #[tokio::test]
    async fn observe_waits_for_the_exact_stopped_goals_turn_without_advancing() {
        let stopped = json!({
            "sessionId": "session-1",
            "goal": {
                "id": "goal-1", "sessionId": "session-1", "objective": "fixture",
                "objectiveRevision": 1, "status": "paused", "tokensUsed": 0,
                "createdAt": 1, "updatedAt": 1
            },
            "loops": []
        });
        let (origin, server) = gateway(vec![
            ("automation/read", stopped.clone()),
            ("session/active_turn", active_turn("goal-1")),
            ("automation/read", stopped),
            ("session/active_turn", active_turn("other-goal")),
        ]);
        let mut client = client(&origin).await;
        let started = std::time::Instant::now();
        tokio::time::timeout(
            Duration::from_secs(10),
            automation::observe(
                &mut client,
                "session-1".into(),
                talos_sdk::AutomationObjectRef::Goal {
                    goal_id: "goal-1".into(),
                },
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(started.elapsed() >= Duration::from_secs(2));
        server.join().unwrap();
    }

    fn raw_http_fixture(
        expected_request_line: &'static str,
        assert_body: impl FnOnce(&[u8]) + Send + 'static,
        content_type: &'static str,
        response_body: Vec<u8>,
    ) -> (String, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            let (mut stream, _) = loop {
                match listener.accept() {
                    Ok(connection) => break connection,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(std::time::Instant::now() < deadline, "missing HTTP request");
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("HTTP fixture accept failed: {error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(
                line.starts_with(expected_request_line),
                "expected `{expected_request_line}`, got `{line}`"
            );
            let mut length = 0usize;
            loop {
                line.clear();
                assert!(
                    reader.read_line(&mut line).unwrap() > 0,
                    "incomplete request headers"
                );
                if line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        length = value.trim().parse::<usize>().unwrap();
                    }
                }
            }
            let mut body = vec![0; length];
            if length > 0 {
                reader.read_exact(&mut body).unwrap();
            }
            assert_body(&body);
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                response_body.len()
            )
            .unwrap();
            stream.write_all(&response_body).unwrap();
        });
        (origin, server)
    }

    #[tokio::test]
    async fn worktree_commands_forward_the_exact_target_and_print_the_binding() {
        let path = std::env::temp_dir().join("linked checkout");
        let checkout = path.to_str().unwrap();
        for (verb, action) in [
            ("status", "status"),
            ("list", "list"),
            ("bind", "rebind"),
            ("create", "create"),
            ("remove", "remove"),
            ("unbind", "unbind"),
        ] {
            let mut args = vec!["talos", "worktree", verb, "--session", "s7"];
            let mut params = json!({"action":action, "sessionId":"s7"});
            if verb == "create" {
                args.extend(["--name", "fix-test", "--base", "main"]);
                params["branchName"] = json!("fix-test");
                params["baseRef"] = json!("main");
            }
            if verb == "remove" {
                args.extend(["--merged-into", "refs/heads/main"]);
                params["mergedInto"] = json!("refs/heads/main");
            }
            if matches!(verb, "bind" | "remove") {
                args.extend(["--checkout", checkout]);
                params["checkout"] = json!(checkout);
            }
            let data = json!({
                "checkout": (verb != "unbind").then_some(checkout),
                "unavailable": verb == "status",
                "worktrees": if verb == "list" {
                    json!([{"checkout":checkout,"branch":null,"sessionId":"s7"}])
                } else {
                    json!([])
                }
            });
            let (origin, server) = raw_http_fixture(
                "POST /v1/app/request ",
                move |body| {
                    assert_eq!(
                        serde_json::from_slice::<Value>(body).unwrap(),
                        json!({"method":"git/worktree/manage", "params":params})
                    );
                },
                "application/json",
                json!({"status":"success","data":data})
                    .to_string()
                    .into_bytes(),
            );
            let Mode::Gateway(api) = parse(args).unwrap() else {
                panic!("expected API command")
            };
            let mut client = client(&origin).await;
            let mut output = Vec::new();
            run_api(api, &mut client, &mut output).await.unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&output).unwrap(), data);
            server.join().unwrap();
        }
    }

    #[tokio::test]
    async fn worktree_rejection_never_reports_a_successful_switch() {
        use talos_error::{ErrorCode, TalosError};

        for (code, message) in [
            (ErrorCode::ActiveTurnRunning, "Session is busy."),
            (ErrorCode::PermissionDenied, "Access denied."),
        ] {
            let response = json!({
                "status": "error",
                "error": {"code": code, "message": message, "localization": null}
            });
            let (origin, server) = raw_http_fixture(
                "POST /v1/app/request ",
                |_| {},
                "application/json",
                response.to_string().into_bytes(),
            );
            let Mode::Gateway(api) =
                parse(["talos", "worktree", "unbind", "--session", "s7"]).unwrap()
            else {
                panic!("expected API command")
            };
            let mut client = client(&origin).await;
            let mut output = Vec::new();
            let error = run_api(api, &mut client, &mut output).await.unwrap_err();
            let error = error.downcast_ref::<TalosError>().unwrap();
            assert!(error.is_code(code));
            assert_eq!(error.to_api_error().message, message);
            assert!(output.is_empty());
            server.join().unwrap();
        }
    }

    #[tokio::test]
    async fn artifacts_publish_sends_multipart_and_prints_json_result() {
        let dir = std::env::temp_dir().join(format!("talos-cli-pub-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file_path = dir.join("report.pdf");
        std::fs::write(&file_path, b"%PDF-1.7\n").unwrap();

        let response = json!({
            "status": "success",
            "data": {
                "status": "published",
                "clientRequestId": "req_72",
                "sessionId": "s7",
                "artifactId": "art_5",
                "revision": 1,
                "fileId": "file9"
            }
        })
        .to_string()
        .into_bytes();
        let (origin, server) = raw_http_fixture(
            "POST /v1/artifacts ",
            |body| {
                let text = String::from_utf8_lossy(body);
                assert!(text.contains("name=\"metadata\""));
                assert!(text.contains("\"nativeSessionId\":\"native7\""));
                assert!(text.contains("\"providerId\":\"codex\""));
                assert!(text.contains("\"clientRequestId\":\"req_72\""));
                assert!(text.contains("\"filename\":\"report.pdf\""));
                assert!(text.contains("\"title\":\"Quarterly report\""));
                assert!(text.contains("\"deliveryGroup\":\"q4\""));
                assert!(text.contains("name=\"file\"; filename=\"report.pdf\""));
                assert!(text.contains("%PDF-1.7\n"));
            },
            "application/json",
            response,
        );

        let mut client = client(&origin).await;
        let Mode::Gateway(api) = parse([
            "talos",
            "artifacts",
            "publish",
            "--acp-session",
            "native7",
            "--provider",
            "codex",
            "--title",
            "Quarterly report",
            "--group",
            "q4",
            "--request-id",
            "req_72",
            "--",
            file_path.to_str().unwrap(),
        ])
        .unwrap() else {
            panic!("expected Gateway command");
        };
        let mut output = Vec::new();
        run_api(api, &mut client, &mut output).await.unwrap();
        let parsed: Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(parsed["status"], "published");
        assert_eq!(parsed["clientRequestId"], "req_72");
        assert_eq!(parsed["sessionId"], "s7");
        assert_eq!(parsed["artifactId"], "art_5");
        assert_eq!(parsed["revision"], 1);
        assert_eq!(parsed["fileId"], "file9");

        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn artifacts_list_queries_camel_case_params_and_prints_json() {
        let response = json!({
            "status": "success",
            "data": {
                "data": [],
                "nextCursor": "next-1"
            }
        })
        .to_string()
        .into_bytes();
        let (origin, server) = raw_http_fixture(
            "GET /v1/artifacts?sessionId=s7&withoutProject=true&cursor=cur-1&limit=10 ",
            |body| assert!(body.is_empty()),
            "application/json",
            response,
        );

        let mut client = client(&origin).await;
        let Mode::Gateway(api) = parse([
            "talos",
            "artifacts",
            "list",
            "--session",
            "s7",
            "--without-project",
            "--cursor",
            "cur-1",
            "--limit",
            "10",
            "--json",
        ])
        .unwrap() else {
            panic!("expected Gateway command");
        };
        let mut output = Vec::new();
        run_api(api, &mut client, &mut output).await.unwrap();
        let parsed: Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(parsed["data"], json!([]));
        assert_eq!(parsed["nextCursor"], "next-1");

        server.join().unwrap();
    }

    #[tokio::test]
    async fn files_download_decodes_content_into_new_file() {
        let dir = std::env::temp_dir().join(format!("talos-cli-dl-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let out_path = dir.join("download.png");
        let png = b"\x89PNG\r\n\x1a\nraw-bytes".to_vec();
        let (origin, server) = raw_http_fixture(
            "GET /v1/files/file9/content ",
            |body| assert!(body.is_empty()),
            "application/json",
            json!({"status":"success","data":{
                "file":{"fileId":"file9","scope":{"type":"personal"},"originalFilename":"download.png","mimeType":"image/png","sizeBytes":17,"tags":[],"metadata":{},"createdAt":1,"updatedAt":1},
                "dataBase64":"iVBORw0KGgpyYXctYnl0ZXM="
            }}).to_string().into_bytes(),
        );

        let mut client = client(&origin).await;
        let Mode::Gateway(api) = parse([
            "talos",
            "files",
            "download",
            "file9",
            "--output",
            out_path.to_str().unwrap(),
        ])
        .unwrap() else {
            panic!("expected Gateway command");
        };
        let mut output = Vec::new();
        run_api(api, &mut client, &mut output).await.unwrap();
        assert_eq!(std::fs::read(&out_path).unwrap(), png);

        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn worktree_continuation_requires_a_deferred_switch() {
    for verb in ["status", "list", "unbind", "create"] {
        assert!(
            Cli::try_parse_from(["talos", "worktree", verb, "--session", "s", "--continue"])
                .is_err()
        );
    }
    for verb in ["create", "unbind"] {
        let cli = Cli::try_parse_from([
            "talos",
            "worktree",
            verb,
            "--session",
            "s",
            "--defer",
            "--continue",
        ])
        .unwrap();
        let Some(Commands::Worktree(command)) = cli.command else {
            panic!()
        };
        let talos_types::GitWorktreeRequest::Defer {
            session_id,
            client_request_id,
            continue_task,
            ..
        } = command.into()
        else {
            panic!()
        };
        assert_eq!(session_id, "s");
        assert!(continue_task && !client_request_id.is_empty());
    }
}
