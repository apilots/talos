use super::*;
use talos_error::ErrorCode;
use talos_types::swarm::{BoardPageRequest, BoardPostRequest, BoardRequest};
use talos_types::swarm::{Revision, MAX_BODY_BYTES, MAX_PAGE_SIZE};

fn scope() -> RoleScope {
    RoleScope {
        account_id: "account".into(),
        computer_id: "computer".into(),
        session_id: "session".into(),
        generation: 1,
        turn_id: "turn".into(),
        task_id: "task".into(),
        revision: Revision {
            objective_revision: 1,
            plan_revision: 2,
        },
        role: Role::Member {
            member_id: "member".into(),
            assignment_id: "assignment".into(),
        },
    }
}

fn read() -> BoardRequest {
    BoardRequest::Read(BoardPageRequest {
        after_seq: Some(0),
        before_seq: None,
        limit: Some(MAX_PAGE_SIZE),
    })
}

fn post() -> BoardPostRequest {
    BoardPostRequest {
        client_request_id: "request".into(),
        expected_revision: scope().revision,
        body: "Working on the task.".into(),
    }
}

#[test]
fn grant_is_bound_to_one_provider_and_can_be_revoked() {
    for live in [
        scope(),
        RoleScope {
            role: Role::Coordinator,
            ..scope()
        },
    ] {
        let mut owner = TurnGrant::issue(live.clone(), AgentProviderKind::Pi).unwrap();
        assert_eq!(owner.for_provider(&AgentProviderKind::Pi).unwrap(), &live);
        assert!(owner.for_provider(&AgentProviderKind::Kernel).is_err());
        owner.revoke();
        assert!(owner.scope().is_err());
        assert!(owner.for_provider(&AgentProviderKind::Pi).is_err());
    }
}

#[test]
fn incomplete_host_identity_cannot_be_admitted() {
    let live = RoleScope {
        session_id: " ".into(),
        ..scope()
    };
    assert!(TurnGrant::issue(live, AgentProviderKind::Kernel).is_err());
    let live = RoleScope {
        role: Role::Member {
            member_id: "member".into(),
            assignment_id: String::new(),
        },
        ..scope()
    };
    assert!(TurnGrant::issue(live, AgentProviderKind::Kernel).is_err());
}

#[test]
fn stale_displayed_revisions_conflict_without_revoking_the_turn() {
    let live = scope();
    let owner = TurnGrant::issue(live, AgentProviderKind::Kernel).unwrap();
    for (objective_revision, plan_revision) in [(0, 2), (1, 3)] {
        let request = BoardRequest::Post(BoardPostRequest {
            expected_revision: Revision {
                objective_revision,
                plan_revision,
            },
            ..post()
        });
        assert!(request
            .validate(&owner.scope().unwrap().revision)
            .unwrap_err()
            .is_code(ErrorCode::Conflict));
    }
    read().validate(&owner.scope().unwrap().revision).unwrap();
}

#[test]
fn malformed_pages_and_posts_never_reach_the_board() {
    let live = scope();
    let owner = TurnGrant::issue(live, AgentProviderKind::Kernel).unwrap();
    let revision = &owner.scope().unwrap().revision;
    let invalid = |request: BoardRequest| {
        assert!(request
            .validate(revision)
            .unwrap_err()
            .is_code(ErrorCode::InvalidRequest))
    };
    for (limit, before_seq) in [
        (Some(0), None),
        (Some(MAX_PAGE_SIZE + 1), None),
        (None, Some(7)),
    ] {
        invalid(BoardRequest::Read(BoardPageRequest {
            after_seq: Some(1),
            before_seq,
            limit,
        }));
    }
    for body in [
        " ".into(),
        "a\0b".into(),
        "界".repeat(MAX_BODY_BYTES / 3 + 1),
    ] {
        invalid(BoardRequest::Post(BoardPostRequest { body, ..post() }));
    }
    for id in ["".into(), " ab".into(), "a\nb".into(), "a".repeat(129)] {
        invalid(BoardRequest::Post(BoardPostRequest {
            client_request_id: id,
            ..post()
        }));
    }
    let request = BoardRequest::Post(BoardPostRequest {
        client_request_id: "a".repeat(128),
        body: "x".repeat(MAX_BODY_BYTES),
        ..post()
    });
    request.validate(revision).unwrap();
}
