use talos_types::{SwarmBoardPostKind, SwarmBoardPostOutcome, SwarmEvidence, SwarmLandingEvidence};

use super::tests::{member_params, setup_store, swarm_params};
use super::*;

fn post_params(
    sender: &str,
    recip: &str,
    kind: SwarmBoardPostKind,
    outcome: Option<SwarmBoardPostOutcome>,
    wake: bool,
) -> AppendBoardPostParams {
    AppendBoardPostParams {
        swarm_id: "swarm-1".into(),
        sender: sender.into(),
        recipients: vec![recip.into()],
        kind,
        outcome,
        reply_to_seq: None,
        body: format!("{sender} {kind:?}"),
        evidence: None,
        created_at: 1_700_000_020,
        wake_coordinator: wake,
    }
}

fn page_query(
    after_seq: Option<u64>,
    before_seq: Option<u64>,
    limit: u32,
    sender: Option<&str>,
    recipient: Option<&str>,
) -> BoardListQuery {
    BoardListQuery {
        swarm_id: "swarm-1".into(),
        after_seq,
        before_seq,
        limit,
        sender: sender.map(str::to_string),
        recipient: recipient.map(str::to_string),
    }
}

#[tokio::test]
async fn board_append_allocates_atomic_monotonic_seq_and_tracks_sender_and_wakeup() {
    let (_, store) = setup_store().await;
    store
        .create_swarm(swarm_params("swarm-1", "coord-1", "req-1"))
        .await
        .unwrap();
    store
        .add_member(member_params("swarm-1", "parser", "sess-parser"))
        .await
        .unwrap();
    store
        .add_member(member_params("swarm-1", "verifier", "sess-verifier"))
        .await
        .unwrap();

    let mut land_post = post_params(
        "coordinator",
        "@all",
        SwarmBoardPostKind::Landing,
        None,
        false,
    );
    land_post.evidence = Some(SwarmEvidence {
        landing: Some(SwarmLandingEvidence {
            author_member: "parser".into(),
            source_rev: "rev1".into(),
            target_rev: "rev2".into(),
            files_changed: 2,
            insertions: 10,
            deletions: 3,
        }),
        ..Default::default()
    });
    let (p1, p2, p3, p4) = tokio::join!(
        store.append_board_post(post_params(
            "coordinator",
            "@parser",
            SwarmBoardPostKind::Brief,
            None,
            false
        )),
        store.append_board_post(post_params(
            "parser",
            "@verifier",
            SwarmBoardPostKind::Handoff,
            Some(SwarmBoardPostOutcome::Done),
            true
        )),
        store.append_board_post(post_params(
            "verifier",
            "@parser",
            SwarmBoardPostKind::Review,
            Some(SwarmBoardPostOutcome::ChangesRequested),
            true
        )),
        store.append_board_post(land_post),
    );
    let mut seqs = vec![
        p1.unwrap().seq,
        p2.unwrap().seq,
        p3.unwrap().seq,
        p4.unwrap().seq,
    ];
    seqs.sort();
    assert_eq!(seqs, vec![1, 2, 3, 4]);

    let swarm = store.get_swarm("swarm-1").await.unwrap().unwrap();
    assert_eq!(swarm.latest_seq, 4);
    assert_eq!(swarm.last_board_at, Some(1_700_000_020));
    assert!(swarm.coordinator_wakeup_pending);
    assert!(
        store
            .get_member("swarm-1", "parser")
            .await
            .unwrap()
            .unwrap()
            .last_post_seq
            >= 1
    );

    store
        .mark_coordinator_read("swarm-1", 2, true)
        .await
        .unwrap();
    assert!(
        store
            .get_swarm("swarm-1")
            .await
            .unwrap()
            .unwrap()
            .coordinator_wakeup_pending
    );
    store
        .mark_coordinator_read("swarm-1", 4, true)
        .await
        .unwrap();
    store
        .mark_coordinator_read("swarm-1", 2, false)
        .await
        .unwrap();
    store.mark_stall_notified("swarm-1", 4).await.unwrap();
    let updated = store.get_swarm("swarm-1").await.unwrap().unwrap();
    assert_eq!(updated.coordinator_last_read_seq, 4);
    assert!(!updated.coordinator_wakeup_pending);
    assert_eq!(updated.stall_notified_seq, Some(4));

    store.set_coordinator_wakeup("swarm-1", true).await.unwrap();
    assert!(
        store
            .get_swarm("swarm-1")
            .await
            .unwrap()
            .unwrap()
            .coordinator_wakeup_pending
    );
}

#[tokio::test]
async fn board_pagination_supports_forward_backward_and_sender_recipient_filters() {
    let (_, store) = setup_store().await;
    store
        .create_swarm(swarm_params("swarm-1", "coord-1", "req-1"))
        .await
        .unwrap();
    for (sender, recip, kind) in [
        ("coordinator", "@parser", SwarmBoardPostKind::Brief),
        ("parser", "@verifier", SwarmBoardPostKind::Update),
        ("verifier", "@parser", SwarmBoardPostKind::Review),
        ("parser", "@coordinator", SwarmBoardPostKind::Handoff),
        ("coordinator", "@all", SwarmBoardPostKind::Summary),
    ] {
        store
            .append_board_post(post_params(sender, recip, kind, None, false))
            .await
            .unwrap();
    }

    let fwd1 = store
        .list_board_posts(page_query(Some(0), None, 2, None, None))
        .await
        .unwrap();
    assert_eq!(fwd1.latest_seq, 5);
    assert!(fwd1.has_more);
    assert_eq!(
        fwd1.posts.iter().map(|p| p.seq).collect::<Vec<_>>(),
        vec![1, 2]
    );

    let fwd2 = store
        .list_board_posts(page_query(Some(2), None, 10, None, None))
        .await
        .unwrap();
    assert!(!fwd2.has_more);
    assert_eq!(
        fwd2.posts.iter().map(|p| p.seq).collect::<Vec<_>>(),
        vec![3, 4, 5]
    );

    let back = store
        .list_board_posts(page_query(None, Some(5), 2, None, None))
        .await
        .unwrap();
    assert!(back.has_more);
    assert_eq!(
        back.posts.iter().map(|p| p.seq).collect::<Vec<_>>(),
        vec![3, 4]
    );

    let by_sender = store
        .list_board_posts(page_query(None, None, 20, Some("parser"), None))
        .await
        .unwrap();
    assert_eq!(
        by_sender.posts.iter().map(|p| p.seq).collect::<Vec<_>>(),
        vec![2, 4]
    );

    let by_recip = store
        .list_board_posts(page_query(None, None, 20, None, Some("@parser")))
        .await
        .unwrap();
    assert_eq!(
        by_recip.posts.iter().map(|p| p.seq).collect::<Vec<_>>(),
        vec![1, 3]
    );
}
