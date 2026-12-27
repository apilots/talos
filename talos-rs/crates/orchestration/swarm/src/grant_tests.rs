use super::*;
use talos_types::swarm::{BoardPageRequest, BoardPostRequest};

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

fn reject(grant: &RoleGrant, live: Option<&RoleScope>, request: BoardRequest, code: ErrorCode) {
    let error = grant
        .commit::<()>(live, request, |_, _| panic!("unauthorized effect"))
        .unwrap_err();
    assert_eq!(error.error_code(), code);
}

#[test]
fn both_roles_receive_the_bound_sender_and_original_request_under_lock() {
    for live in [
        scope(),
        RoleScope {
            role: Role::Coordinator,
            ..scope()
        },
    ] {
        let owner = TurnGrant::issue(live.clone()).unwrap();
        let grant = owner.grant();
        for request in [read(), BoardRequest::Post(post())] {
            let effect = grant
                .commit(Some(&live), request.clone(), |caller, request| {
                    assert!(matches!(
                        grant.binding.try_lock(),
                        Err(std::sync::TryLockError::WouldBlock)
                    ));
                    Ok((caller.clone(), request))
                })
                .unwrap();
            assert_eq!(effect, (live.clone(), request));
        }
    }
}

#[test]
fn turn_end_or_explicit_revocation_denies_even_duplicate_requests() {
    let live = scope();
    for explicit in [true, false] {
        let owner = TurnGrant::issue(live.clone()).unwrap();
        let grant = owner.grant();
        grant
            .commit(Some(&live), BoardRequest::Post(post()), |_, _| Ok(()))
            .unwrap();
        if explicit {
            owner.revoke();
        } else {
            drop(owner);
        }
        reject(&grant, Some(&live), read(), ErrorCode::PermissionDenied);
        reject(
            &grant.clone(),
            Some(&live),
            BoardRequest::Post(post()),
            ErrorCode::PermissionDenied,
        );
    }
}

#[test]
fn missing_or_changed_live_binding_permanently_invalidates_the_grant() {
    let original = scope();
    let changes: [fn(&mut RoleScope); 11] = [
        |s| s.account_id.push('2'),
        |s| s.computer_id.push('2'),
        |s| s.session_id.push('2'),
        |s| s.generation += 1,
        |s| s.turn_id.push('2'),
        |s| s.task_id.push('2'),
        |s| s.revision.objective_revision += 1,
        |s| s.revision.plan_revision += 1,
        |s| s.role = Role::Coordinator,
        |s| {
            if let Role::Member { member_id, .. } = &mut s.role {
                member_id.push('2')
            }
        },
        |s| {
            if let Role::Member { assignment_id, .. } = &mut s.role {
                assignment_id.push('2')
            }
        },
    ];
    for live in changes
        .into_iter()
        .map(|change| {
            let mut changed = original.clone();
            change(&mut changed);
            Some(changed)
        })
        .chain([None])
    {
        let owner = TurnGrant::issue(original.clone()).unwrap();
        reject(
            &owner.grant(),
            live.as_ref(),
            read(),
            ErrorCode::PermissionDenied,
        );
        reject(
            &owner.grant(),
            Some(&original),
            BoardRequest::Post(post()),
            ErrorCode::PermissionDenied,
        );
    }
}

#[test]
fn incomplete_host_identity_cannot_be_admitted() {
    let live = RoleScope {
        session_id: " ".into(),
        ..scope()
    };
    assert!(TurnGrant::issue(live).is_err());
    let live = RoleScope {
        role: Role::Member {
            member_id: "member".into(),
            assignment_id: String::new(),
        },
        ..scope()
    };
    assert!(TurnGrant::issue(live).is_err());
}

#[test]
fn stale_displayed_revisions_conflict_without_revoking_the_turn() {
    let live = scope();
    let owner = TurnGrant::issue(live.clone()).unwrap();
    for (objective_revision, plan_revision) in [(0, 2), (1, 3)] {
        let request = BoardRequest::Post(BoardPostRequest {
            expected_revision: Revision {
                objective_revision,
                plan_revision,
            },
            ..post()
        });
        reject(&owner.grant(), Some(&live), request, ErrorCode::Conflict);
    }
    owner
        .grant()
        .commit(Some(&live), read(), |_, _| Ok(()))
        .unwrap();
}

#[test]
fn malformed_pages_and_posts_never_reach_the_board() {
    let live = scope();
    let owner = TurnGrant::issue(live.clone()).unwrap();
    let grant = owner.grant();
    let invalid = |request| reject(&grant, Some(&live), request, ErrorCode::InvalidRequest);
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
    grant.commit(Some(&live), request, |_, _| Ok(())).unwrap();
}
