use super::*;
use talos_agent_api::*;

#[derive(Clone)]
struct NativeMock<const PROFILE: u8>;

impl<const PROFILE: u8> AcpLaunch for NativeMock<PROFILE> {
    const EXECUTABLE: &'static str = "python3";
    const ARGUMENTS: &'static [&'static str] = &[
        "-u",
        "-c",
        include_str!("../tests/native_management_peer.py"),
        if PROFILE == 6 {
            "fork-save-failure"
        } else if PROFILE == 5 {
            "fork-lifecycle"
        } else if PROFILE == 4 {
            "selection"
        } else if PROFILE == 3 {
            "query-only"
        } else if PROFILE == 1 {
            "supported"
        } else if PROFILE == 2 {
            "signed-out"
        } else {
            "unsupported"
        },
    ];
}

fn native_harness<const PROFILE: u8>(
    dir: &Path,
    store: Arc<WorkerExecutionStore>,
) -> LocalExecutionHarness {
    LocalExecutionHarness::new(
        create_agent_harness(
            "mock".into(),
            AcpProvider::<NativeMock<PROFILE>>::new(dir.join("acp")),
            store.clone(),
        ),
        store,
    )
}

async fn fixture<const PROFILE: u8>() -> (
    tempfile::TempDir,
    LocalExecutionHarness,
    AgentSessionContext,
) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("workspace")).unwrap();
    let store = Arc::new(
        WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
            .await
            .unwrap(),
    );
    let worker = native_harness::<PROFILE>(dir.path(), store);
    let session = params(dir.path(), "native-management").context.session;
    (dir, worker, session)
}

async fn native(
    worker: &LocalExecutionHarness,
    session: &AgentSessionContext,
    command: AgentNativeSessionCommand,
) -> talos_agent::AgentResult<AgentNativeSessionResult> {
    let expected_history_cursor = worker
        .read_session_execution_state(session.clone())
        .await?
        .map_or_else(Default::default, |state| state.history_cursor);
    worker
        .manage_native_session(agent_protocol::AgentNativeSessionParams {
            session: session.clone(),
            working_directory: None,
            expected_history_cursor,
            command,
        })
        .await
}

fn source() -> AgentNativeSessionTarget {
    AgentNativeSessionTarget::ListEntry {
        session_id: "source".into(),
        page_cursor: None,
        archived: Some(AgentNativeArchiveFilter::Include),
    }
}

#[tokio::test]
async fn native_management_stdio_preserves_options_config_title_status_and_opaque_list_pagination()
{
    tokio::time::timeout(Duration::from_secs(15), async {
        let (_dir, worker, session) = fixture::<1>().await;
        native(&worker, &session, AgentNativeSessionCommand::New { config_options: None }).await.unwrap();
        let AgentNativeSessionResult::Capabilities { capabilities } = native(&worker,&session,AgentNativeSessionCommand::Capabilities).await.unwrap() else { panic!("Expected capabilities") };
        assert!(capabilities.list && capabilities.set_config && capabilities.options && capabilities.status && capabilities.set_title);
        let AgentNativeSessionResult::List { data, next_cursor } = native(&worker,&session,AgentNativeSessionCommand::List { cursor:None,archived:Some(AgentNativeArchiveFilter::Include) }).await.unwrap() else { panic!("Expected list") };
        assert_eq!(next_cursor,Some(String::new()));
        assert_eq!(data[0].additional_directories,["/extra-a","/extra-b"]);
        assert_eq!(data[0].updated_at.as_deref(),Some("2026-12-02T01:02:03.123456+08:00"));
        let AgentNativeSessionResult::List { data, next_cursor } = native(&worker,&session,AgentNativeSessionCommand::List { cursor:next_cursor,archived:Some(AgentNativeArchiveFilter::Include) }).await.unwrap() else { panic!("Expected second page") };
        assert_eq!(data[0].session_id,"later");
        assert_eq!(next_cursor,None);
        let AgentNativeSessionResult::Options { config_options, available_commands } = native(&worker,&session,AgentNativeSessionCommand::Options { target:None }).await.unwrap() else { panic!("Expected options") };
        assert_eq!(config_options.len(),2);
        assert!(matches!(&available_commands[0],AgentNativeAvailableCommand::Command { input:Some(AgentNativeCommandInput::Text { hint }),.. } if hint=="files"));
        let AgentNativeSessionResult::Configured { config_options } = native(&worker,&session,AgentNativeSessionCommand::SetConfig { config_id:"opaque-selector".into(),value:AgentNativeConfigValue::Id { value:"exact-b".into() } }).await.unwrap() else { panic!("Expected full configuration") };
        assert_eq!(config_options.len(),2);
        assert_eq!(config_options[1].kind,AgentNativeConfigKind::Boolean { current_value:true });
        let invalid = native(&worker,&session,AgentNativeSessionCommand::SetConfig { config_id:"opaque-selector".into(),value:AgentNativeConfigValue::Id { value:"Second".into() } }).await.unwrap_err();
        assert!(invalid.is_code(talos_error::ErrorCode::InvalidRequest));
        assert_eq!(native(&worker,&session,AgentNativeSessionCommand::SetTitle { target:source(),title:"  Chosen title  ".into() }).await.unwrap(), AgentNativeSessionResult::Title { title:"Chosen title".into() });
        let AgentNativeSessionResult::Status { status,state } = native(&worker,&session,AgentNativeSessionCommand::Status { target:source() }).await.unwrap() else { panic!("Expected status snapshot") };
        assert_eq!(status,AgentNativeSessionStatus::Open);
        assert!(matches!(state,Some(AgentNativeSessionState::Idle { usage:Some(AgentExternalTokenUsage { total_tokens:Some(u64::MAX),.. }),background:Some(ref work),.. }) if work.len()==1));
        for command in [AgentNativeSessionCommand::Archive { target:source(),archived:true },AgentNativeSessionCommand::Archive { target:source(),archived:false }] { native(&worker,&session,command).await.unwrap(); }
        for command in [AgentNativeSessionCommand::Close { target:AgentNativeSessionTarget::ListEntry { session_id:"later".into(),page_cursor:Some(String::new()),archived:Some(AgentNativeArchiveFilter::Include) } },AgentNativeSessionCommand::Delete { target:AgentNativeSessionTarget::ListEntry { session_id:"later".into(),page_cursor:Some(String::new()),archived:Some(AgentNativeArchiveFilter::Include) } }] { native(&worker,&session,command).await.unwrap(); }
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    }).await.unwrap();
}

#[tokio::test]
async fn native_management_stdio_provider_and_auth_queries_use_explicit_typed_fields_without_login()
{
    tokio::time::timeout(Duration::from_secs(15), async {
        let (_dir, worker, session) = fixture::<1>().await;
        let AgentNativeSessionResult::Providers { providers } =
            native(&worker, &session, AgentNativeSessionCommand::Providers)
                .await
                .unwrap()
        else {
            panic!("Expected provider routing")
        };
        assert!(providers[0].required);
        assert_eq!(providers[1].current, None);
        assert_eq!(
            native(
                &worker,
                &session,
                AgentNativeSessionCommand::SetProvider {
                    provider_id: "main".into(),
                    api_type: AgentNativeLlmProtocol::OpenAi,
                    base_url: "https://configured.invalid".into(),
                    headers: std::collections::BTreeMap::from([(
                        "X-Fixture".into(),
                        "explicit-input".into()
                    )])
                }
            )
            .await
            .unwrap(),
            AgentNativeSessionResult::ProviderConfigured
        );
        let error = native(
            &worker,
            &session,
            AgentNativeSessionCommand::DisableProvider {
                provider_id: "main".into(),
            },
        )
        .await
        .unwrap_err();
        assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
        assert_eq!(
            native(
                &worker,
                &session,
                AgentNativeSessionCommand::DisableProvider {
                    provider_id: "optional".into()
                }
            )
            .await
            .unwrap(),
            AgentNativeSessionResult::ProviderDisabled
        );
        let AgentNativeSessionResult::AuthStatus { state, accounts } =
            native(&worker, &session, AgentNativeSessionCommand::AuthStatus)
                .await
                .unwrap()
        else {
            panic!("Expected account status")
        };
        assert_eq!(state, AgentNativeAuthState::Authenticated);
        assert_eq!(accounts[0].organization.as_deref(), Some("Example"));
        assert_eq!(accounts[0].active, Some(true));
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn native_management_stdio_unadvertised_methods_and_forged_list_targets_fail_explicitly() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (_dir, worker, session) = fixture::<0>().await;
        let AgentNativeSessionResult::Capabilities { capabilities } =
            native(&worker, &session, AgentNativeSessionCommand::Capabilities)
                .await
                .unwrap()
        else {
            panic!("Expected capabilities")
        };
        assert!(!capabilities.status && !capabilities.providers && !capabilities.auth_status);
        for command in [
            AgentNativeSessionCommand::Status {
                target: AgentNativeSessionTarget::Current,
            },
            AgentNativeSessionCommand::Providers,
            AgentNativeSessionCommand::AuthStatus,
        ] {
            let error = native(&worker, &session, command).await.unwrap_err();
            let source = std::error::Error::source(&error)
                .unwrap()
                .downcast_ref::<agent_client_protocol::Error>()
                .unwrap();
            assert_eq!(
                source.code,
                agent_client_protocol::ErrorCode::METHOD_NOT_FOUND
            );
        }
        let forged = AgentNativeSessionTarget::ListEntry {
            session_id: "another-workspace-id".into(),
            page_cursor: None,
            archived: None,
        };
        assert!(native(
            &worker,
            &session,
            AgentNativeSessionCommand::Close { target: forged }
        )
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::PermissionDenied));
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn native_management_stdio_open_replays_native_history_and_forks_only_announced_enabled_cursors(
) {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (_dir,worker,session)=fixture::<1>().await;
        native(&worker,&session,AgentNativeSessionCommand::Open { target:source(),config_options:None }).await.unwrap();
        let AgentNativeSessionResult::Cursors { cursors }=native(&worker,&session,AgentNativeSessionCommand::Cursors).await.unwrap() else { panic!("Expected source cursors") };
        assert_eq!(cursors.len(),1);
        assert!(cursors[0].capabilities.fork);
        let snapshot=worker.read_session_activity(session.clone()).await.unwrap().unwrap();
        assert!(snapshot.activity.messages.iter().any(|message| message.message_id=="native-answer"));
        let invalid=native(&worker,&session,AgentNativeSessionCommand::Fork { target:AgentNativeSessionTarget::Current,cursor_id:Some("invented".into()),config_options:None }).await.unwrap_err();
        assert!(invalid.is_code(talos_error::ErrorCode::InvalidRequest));
        let fork=native(&worker,&session,AgentNativeSessionCommand::Fork { target:AgentNativeSessionTarget::Current,cursor_id:Some(cursors[0].cursor_id.clone()),config_options:Some(vec![AgentNativeInitialConfigOption { config_id:"toggle".into(),value:AgentNativeConfigValue::Boolean { value:true } }]) }).await.unwrap();
        assert!(matches!(fork,AgentNativeSessionResult::Fork { config_options,.. } if config_options[1].kind==AgentNativeConfigKind::Boolean { current_value:true }));
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    }).await.unwrap();
}

#[tokio::test]
async fn native_management_stdio_signed_out_status_does_not_create_or_resume_a_session() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (_dir, worker, session) = fixture::<2>().await;
        assert_eq!(
            native(&worker, &session, AgentNativeSessionCommand::AuthStatus)
                .await
                .unwrap(),
            AgentNativeSessionResult::AuthStatus {
                state: AgentNativeAuthState::Unauthenticated,
                accounts: Vec::new()
            }
        );
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn native_management_stdio_read_only_queries_do_not_create_or_resume_native_sessions() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (_dir, worker, session) = fixture::<3>().await;
        for command in [
            AgentNativeSessionCommand::Capabilities,
            AgentNativeSessionCommand::List {
                cursor: None,
                archived: None,
            },
            AgentNativeSessionCommand::Options { target: None },
            AgentNativeSessionCommand::Providers,
            AgentNativeSessionCommand::AuthStatus,
        ] {
            native(&worker, &session, command).await.unwrap();
        }
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn native_management_stdio_close_preserves_a_saved_binding_without_implicitly_resuming_for_status(
) {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (_dir, worker, session) = fixture::<1>().await;
        native(
            &worker,
            &session,
            AgentNativeSessionCommand::New {
                config_options: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            native(
                &worker,
                &session,
                AgentNativeSessionCommand::Close {
                    target: AgentNativeSessionTarget::Current
                }
            )
            .await
            .unwrap(),
            AgentNativeSessionResult::Closed
        );
        assert_eq!(
            native(
                &worker,
                &session,
                AgentNativeSessionCommand::Status {
                    target: AgentNativeSessionTarget::Current
                }
            )
            .await
            .unwrap(),
            AgentNativeSessionResult::Status {
                status: AgentNativeSessionStatus::Saved,
                state: None
            }
        );
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    })
    .await
    .unwrap();
}

fn selection_params(dir: &Path, text: &str, model_id: &str) -> AgentRunParams {
    let mut request = params(dir, text);
    request.context.model.model.id = model_id.into();
    request.context.model.model.reasoning = true;
    request.context.model = ModelInfo::from_provider_model(
        request.context.model.provider.clone(),
        request.context.model.model.clone(),
    );
    request.context.model_selection.model_ref.id = model_id.into();
    request.context.model_selection.reasoning_effort = Some(talos_types::ReasoningEffort::High);
    request
}

#[derive(Clone, Copy)]
enum BindingStorage {
    Writable,
    BlockedOnce,
}

#[tokio::test]
async fn native_management_model_choice_survives_same_canonical_selection_and_restore_until_an_explicit_change(
) {
    tokio::time::timeout(Duration::from_secs(30), async {
        for scenario in [BindingStorage::Writable, BindingStorage::BlockedOnce] {
            let (dir, worker, session) = fixture::<4>().await;
            run(
                &worker,
                selection_params(dir.path(), "native-baseline", "exact-a"),
            )
            .await;
            let binding_dir = dir.path().join("acp");
            let held_binding_dir = dir.path().join("acp-held");
            if matches!(scenario, BindingStorage::BlockedOnce) {
                std::fs::rename(&binding_dir, &held_binding_dir).unwrap();
                std::fs::write(&binding_dir, b"Block the binding directory with a file").unwrap();
            }
            let selected = native(
                &worker,
                &session,
                AgentNativeSessionCommand::SetConfig {
                    config_id: "opaque-selector".into(),
                    value: AgentNativeConfigValue::Id {
                        value: "exact-b".into(),
                    },
                },
            )
            .await;
            match scenario {
                BindingStorage::Writable => {
                    selected.unwrap();
                }
                BindingStorage::BlockedOnce => {
                    std::fs::remove_file(&binding_dir).unwrap();
                    std::fs::rename(&held_binding_dir, &binding_dir).unwrap();
                    assert!(
                        selected.is_err(),
                        "SDK ACK must not hide the failed binding save"
                    );
                    let vendor_state: serde_json::Value = serde_json::from_slice(
                        &std::fs::read(dir.path().join("workspace/native-selection.json")).unwrap(),
                    )
                    .unwrap();
                    assert_eq!(vendor_state["selected"], "exact-b");
                }
            }
            // Retry only the unchanged canonical Turn. Do not resend the native SetConfig.
            run(
                &worker,
                selection_params(dir.path(), "native-after-choice", "exact-a"),
            )
            .await;
            native(
                &worker,
                &session,
                AgentNativeSessionCommand::Close {
                    target: AgentNativeSessionTarget::Current,
                },
            )
            .await
            .unwrap();
            worker.shutdown(Duration::from_secs(5)).await.unwrap();
            drop(worker);
            let store = Arc::new(
                WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
                    .await
                    .unwrap(),
            );
            let restored = native_harness::<4>(dir.path(), store);
            run(
                &restored,
                selection_params(dir.path(), "native-after-resume", "exact-a"),
            )
            .await;
            run(
                &restored,
                selection_params(dir.path(), "native-canonical-change", "exact-c"),
            )
            .await;
            assert_eq!(
                persisted_texts(&restored, session).await,
                [
                    "model=exact-a;thought=high",
                    "model=exact-b;thought=high",
                    "model=exact-b;thought=high",
                    "model=exact-c;thought=high",
                ]
            );
            restored.shutdown(Duration::from_secs(5)).await.unwrap();
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn native_management_talos_clear_reacquires_the_activity_sink_for_the_next_generation() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (_dir, worker, session) = fixture::<1>().await;
        native(
            &worker,
            &session,
            AgentNativeSessionCommand::New {
                config_options: None,
            },
        )
        .await
        .unwrap();
        let before = worker
            .read_session_execution_state(session.clone())
            .await
            .unwrap()
            .unwrap();
        let activity = worker
            .read_session_activity(session.clone())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            activity.cursor.generation,
            before.history_cursor.history_generation
        );
        let expected_generation = before.history_cursor.history_generation + 1;
        worker
            .clear_session(session.clone(), before.history_cursor)
            .await
            .unwrap();
        let cleared = worker
            .read_session_execution_state(session.clone())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            cleared.history_cursor.history_generation,
            expected_generation
        );
        assert!(cleared.history_cursor.completed_turn_id.is_none());
        native(
            &worker,
            &session,
            AgentNativeSessionCommand::New {
                config_options: None,
            },
        )
        .await
        .unwrap();
        let activity = worker
            .read_session_activity(session.clone())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(activity.cursor.generation, expected_generation);
        let canonical = worker
            .read_session_events(AgentSessionEventsParams {
                session: session.clone(),
                after_cursor: None,
                limit: 256,
            })
            .await
            .unwrap();
        assert!(canonical.events.is_empty());
        assert!(worker
            .read_session_execution_state(session)
            .await
            .unwrap()
            .unwrap()
            .history_cursor
            .completed_turn_id
            .is_none());
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    })
    .await
    .unwrap();
}

#[path = "native_fork_tests.rs"]
mod native_fork_tests;
