use super::*;
use talos_types::*;

fn permission(state: UserActionState) -> PendingUserAction {
    PendingUserAction {
        external_scope: None,
        action_id: "permission".into(),
        call_id: "native-call".into(),
        item_id: None,
        state,
        params: UserActionParams::ExternalPermission(ExternalPermissionParams {
            scope: ExternalInteractionScope::Session {
                session_id: "native-source".into(),
                tool_call_id: None,
            },
            title: "Allow fixture operation".into(),
            description: None,
            subject: None,
            options: vec![ExternalPermissionOption {
                id: "allow".into(),
                label: "Allow once".into(),
                kind: ExternalPermissionOptionKind::AllowOnce,
            }],
        }),
    }
}

#[test]
fn native_management_completed_or_cancelled_action_history_allows_empty_destination_replacement() {
    for state in [UserActionState::Resolved, UserActionState::Cancelled] {
        let snapshot = AgentSessionActivity {
            foreground: AgentForegroundState::Idle,
            pending_actions: vec![permission(state)],
            ..Default::default()
        };
        require_quiescent(&snapshot).unwrap();
    }
}

#[test]
fn native_management_pending_and_accepted_but_incomplete_actions_block_binding_replacement() {
    for state in [UserActionState::Pending, UserActionState::ResponseAccepted] {
        let snapshot = AgentSessionActivity {
            foreground: AgentForegroundState::Idle,
            pending_actions: vec![permission(state)],
            ..Default::default()
        };
        assert!(require_quiescent(&snapshot)
            .unwrap_err()
            .is_code(talos_error::ErrorCode::ActiveTurnRunning));
    }
}
