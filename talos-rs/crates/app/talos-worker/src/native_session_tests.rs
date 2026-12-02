use super::*;
use agent_protocol::{AgentNativeSessionParams, AgentSessionEventsParams};
use talos_agent_api::{
    AgentNativeAuthAccount, AgentNativeAuthState, AgentNativeSessionCommand,
    AgentNativeSessionResult,
};
use talos_agent_provider_acp::{AcpLaunch, AcpProvider};

#[derive(Clone)]
struct NativeManagementMock<const PROFILE: u8>;

impl<const PROFILE: u8> AcpLaunch for NativeManagementMock<PROFILE> {
    const EXECUTABLE: &'static str = "python3";
    const ARGUMENTS: &'static [&'static str] = &[
        "-u",
        "-c",
        include_str!("../../../orchestration/agent-provider-acp/tests/native_management_peer.py"),
        match PROFILE {
            1 => "signed-out",
            2 => "supported",
            _ => "query-only",
        },
    ];
}

#[tokio::test]
async fn worker_native_new_claims_default_checkout_and_preserves_bound_cwd() {
    let (directory, mut harness, params, _) = external_fixture().await;
    let root = directory.path().canonicalize().unwrap();
    let repository = root.join("repo");
    let checkout = root.join("checkout");
    std::fs::create_dir(&repository).unwrap();
    for args in [
        vec!["init", "--initial-branch=main", "--template="],
        vec![
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "Initial",
        ],
        vec![
            "worktree",
            "add",
            "-b",
            "native",
            checkout.to_str().unwrap(),
        ],
    ] {
        assert!(std::process::Command::new("git")
            .current_dir(&repository)
            .args(args)
            .status()
            .unwrap()
            .success());
    }
    let history = harness.history.clone();
    let execution = talos_agent::create_agent_harness(
        params.session.agent_id.clone(),
        AcpProvider::<NativeManagementMock<2>>::new(root.join("native-acp")),
        history.clone(),
    );
    harness.execution = Arc::new(talos_agent::LocalExecutionHarness::new(execution, history));
    let mut destination = params.session;
    destination.session_id = "native-destination".into();
    destination.workspace.root = checkout.clone();
    let request = AgentNativeSessionParams {
        session: destination.clone(),
        working_directory: None,
        expected_history_cursor: Default::default(),
        command: AgentNativeSessionCommand::New {
            config_options: None,
        },
    };
    assert!(matches!(
        harness
            .manage_native_session(request.clone())
            .await
            .unwrap(),
        AgentNativeSessionResult::Opened { .. }
    ));
    assert_eq!(
        harness
            .worktrees
            .current_checkout(&destination.workspace.user_id, &destination.session_id)
            .await
            .unwrap(),
        Some(checkout.clone())
    );
    let mut competing = request.clone();
    competing.session.session_id = "competing-destination".into();
    assert!(harness
        .manage_native_session(competing.clone())
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));
    assert_eq!(
        harness
            .worktrees
            .current_checkout(
                &competing.session.workspace.user_id,
                &competing.session.session_id,
            )
            .await
            .unwrap(),
        None
    );

    let mut moved = request;
    moved.working_directory = Some(repository);
    moved.expected_history_cursor = harness
        .read_session_execution_state(destination.clone())
        .await
        .unwrap()
        .unwrap()
        .history_cursor;
    assert!(harness
        .manage_native_session(moved)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));
    assert_eq!(
        harness
            .worktrees
            .current_checkout(&destination.workspace.user_id, &destination.session_id)
            .await
            .unwrap(),
        Some(checkout)
    );
    harness
        .shutdown(std::time::Duration::from_secs(5))
        .await
        .unwrap();
}

async fn assert_native_management_through_worker<const PROFILE: u8>(
    expected: AgentNativeSessionResult,
) {
    let (directory, mut harness, params, model) = external_fixture().await;
    std::fs::create_dir_all(&params.session.workspace.root).unwrap();
    let history = harness.history.clone();
    let execution = talos_agent::create_agent_harness(
        params.session.agent_id.clone(),
        AcpProvider::<NativeManagementMock<PROFILE>>::new(directory.path().join("native-acp")),
        history.clone(),
    );
    harness.execution = Arc::new(talos_agent::LocalExecutionHarness::new(execution, history));
    assert!(harness.kernel.is_none());
    let before = harness
        .read_session_execution_state(params.session.clone())
        .await
        .unwrap()
        .unwrap();
    assert!(before.history_cursor.completed_turn_id.is_some());
    let replay_params = AgentSessionEventsParams {
        session: params.session.clone(),
        after_cursor: None,
        limit: 32,
    };
    let replay = harness
        .read_session_events(replay_params.clone())
        .await
        .unwrap();
    assert!(!replay.events.is_empty());

    assert_eq!(
        harness
            .manage_native_session(AgentNativeSessionParams {
                session: params.session.clone(),
                working_directory: Some(params.session.workspace.root.clone()),
                expected_history_cursor: before.history_cursor.clone(),
                command: AgentNativeSessionCommand::AuthStatus,
            })
            .await
            .unwrap(),
        expected
    );
    assert_eq!(
        harness
            .read_session_execution_state(params.session)
            .await
            .unwrap(),
        Some(before)
    );
    assert_eq!(
        harness.read_session_events(replay_params).await.unwrap(),
        replay
    );
    assert!(model.0.lock().unwrap().is_empty());
    harness
        .shutdown(std::time::Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn worker_native_management_reaches_real_acp_without_changing_canonical_history() {
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        assert_native_management_through_worker::<0>(AgentNativeSessionResult::AuthStatus {
            state: AgentNativeAuthState::Authenticated,
            accounts: vec![AgentNativeAuthAccount {
                label: "Fixture account".into(),
                description: Some("Display only".into()),
                active: Some(true),
                name: Some("Fixture".into()),
                email: Some("fixture@example.invalid".into()),
                organization: Some("Example".into()),
            }],
        })
        .await;
        // The signed-out peer advertises session:null and rejects session/new.
        assert_native_management_through_worker::<1>(AgentNativeSessionResult::AuthStatus {
            state: AgentNativeAuthState::Unauthenticated,
            accounts: Vec::new(),
        })
        .await;
    })
    .await
    .unwrap();
}
