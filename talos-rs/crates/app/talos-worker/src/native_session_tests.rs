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
        if PROFILE == 1 {
            "signed-out"
        } else {
            "query-only"
        },
    ];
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
