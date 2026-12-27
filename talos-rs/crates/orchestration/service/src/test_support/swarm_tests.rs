use super::*;

fn member() -> RoleScope {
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
            member_id: "alice".into(),
            assignment_id: "work".into(),
        },
    }
}

fn post(id: &str, body: &str) -> BoardRequest {
    BoardRequest::Post(BoardPostRequest {
        client_request_id: id.into(),
        expected_revision: member().revision,
        body: body.into(),
    })
}

fn page(reply: BoardReply) -> BoardPage {
    match reply {
        BoardReply::Success(page) => page,
        BoardReply::Error(error) => panic!("unexpected board error: {error:?}"),
    }
}

fn assert_error(reply: BoardReply, code: ErrorCode) {
    match reply {
        BoardReply::Success(_) => panic!("expected a board error"),
        BoardReply::Error(error) => assert_eq!(error.code, code),
    }
}

#[test]
fn replay_survives_turn_renewal_but_requires_live_authority() {
    let live = member();
    let mut board = Board::new(&live);
    let owner = TurnGrant::issue(live.clone()).unwrap();
    let grant = owner.grant();
    let request = post("first", "hello");
    let first = page(board.handle(&grant, Some(&live), request.clone()));
    assert_eq!(
        first,
        BoardPage {
            posts: vec![BoardPost {
                seq: 1,
                sender: "member/alice".into(),
                body: "hello".into()
            }],
            latest_seq: 1,
            has_more: false,
        }
    );
    page(board.handle(&grant, Some(&live), post("second", "later")));
    owner.revoke();
    for denied in [
        request.clone(),
        post("first", "changed"),
        BoardRequest::Read(Default::default()),
    ] {
        assert_error(
            board.handle(&grant, Some(&live), denied),
            ErrorCode::PermissionDenied,
        );
    }

    let renewed = RoleScope {
        turn_id: "next".into(),
        ..live
    };
    let owner = TurnGrant::issue(renewed.clone()).unwrap();
    let mut call = |request| board.handle(&owner.grant(), Some(&renewed), request);
    assert_eq!(page(call(request)), first);
    assert_error(
        call(post("first", "changed")),
        ErrorCode::IdempotencyConflict,
    );
    assert_eq!(
        page(call(BoardRequest::Read(Default::default()))).latest_seq,
        2
    );
}

#[test]
fn receipt_keys_include_member_assignment_and_role() {
    let mut board = Board::new(&member());
    let roles = [
        (member().role, "member/alice"),
        (
            Role::Member {
                member_id: "alice".into(),
                assignment_id: "new".into(),
            },
            "member/alice",
        ),
        (
            Role::Member {
                member_id: "bob".into(),
                assignment_id: "work".into(),
            },
            "member/bob",
        ),
        (Role::Coordinator, "coordinator"),
    ];
    for (index, (role, sender)) in roles.into_iter().enumerate() {
        let live = RoleScope { role, ..member() };
        let owner = TurnGrant::issue(live.clone()).unwrap();
        let receipt = page(board.handle(&owner.grant(), Some(&live), post("same", sender)));
        assert_eq!(
            receipt.posts,
            vec![BoardPost {
                seq: index as u64 + 1,
                sender: sender.into(),
                body: sender.into()
            }]
        );
    }
}

#[test]
fn even_live_grants_cannot_read_or_replay_outside_the_board_scope() {
    let live = member();
    let mut board = Board::new(&live);
    let owner = TurnGrant::issue(live.clone()).unwrap();
    let request = post("one", "private");
    page(board.handle(&owner.grant(), Some(&live), request.clone()));
    let changes: [fn(&mut RoleScope); 5] = [
        |s| s.account_id.push('2'),
        |s| s.computer_id.push('2'),
        |s| s.task_id.push('2'),
        |s| s.revision.objective_revision += 1,
        |s| s.revision.plan_revision += 1,
    ];
    for change in changes {
        let mut other = live.clone();
        change(&mut other);
        let owner = TurnGrant::issue(other.clone()).unwrap();
        let mut write = request.clone();
        if let BoardRequest::Post(post) = &mut write {
            post.expected_revision = other.revision.clone();
        }
        for denied in [BoardRequest::Read(Default::default()), write] {
            assert_error(
                board.handle(&owner.grant(), Some(&other), denied),
                ErrorCode::PermissionDenied,
            );
        }
    }
}

#[test]
fn cursors_are_exclusive_and_has_more_follows_the_read_direction() {
    let live = member();
    let mut board = Board::new(&live);
    let owner = TurnGrant::issue(live.clone()).unwrap();
    let mut call = |request| page(board.handle(&owner.grant(), Some(&live), request));
    let posts: Vec<_> = (1..=5)
        .map(|n| call(post(&n.to_string(), "body")).posts.remove(0))
        .collect();
    for (after_seq, before_seq, range, has_more) in [
        (None, None, 3..5, true),
        (None, Some(4), 1..3, true),
        (None, Some(2), 0..1, false),
        (None, Some(1), 0..0, false),
        (Some(1), None, 1..3, true),
        (Some(3), None, 3..5, false),
        (Some(u64::MAX), None, 5..5, false),
    ] {
        let result = call(BoardRequest::Read(BoardPageRequest {
            after_seq,
            before_seq,
            limit: Some(2),
        }));
        assert_eq!(
            result,
            BoardPage {
                posts: posts[range].to_vec(),
                latest_seq: 5,
                has_more
            }
        );
    }
}
