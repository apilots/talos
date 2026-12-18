use crate::generated_pb_codecs as gen;
use talos_types::{SwarmBudget, SwarmStartRequest, SwarmStatus, SwarmSummary};

#[test]
fn swarm_start_roundtrips_the_worker_request_with_lossless_budget() {
    let request = SwarmStartRequest {
        coordinator_session_id: "session-1".into(),
        client_request_id: "request-1".into(),
        title: Some("Ship".into()),
        objective: "Verify both builds".into(),
        max_concurrency: Some(2),
        budget: Some(SwarmBudget {
            max_total_tokens: Some(u64::MAX),
            max_duration_seconds: None,
        }),
    };
    let wire = gen::encode_swarm_start_request_infallible(request.clone());
    assert_eq!(gen::decode_swarm_start_request(wire).unwrap(), request);
}

#[test]
fn swarm_snapshot_requires_a_known_status() {
    let summary = SwarmSummary {
        swarm_id: "swarm-1".into(),
        coordinator_session_id: "session-1".into(),
        title: "Ship".into(),
        objective: "Verify both builds".into(),
        status: SwarmStatus::PendingConfirmation,
        plan_confirmed: false,
        plan_preview: None,
        max_concurrency: 2,
        budget: None,
        latest_seq: 3,
        coordinator_last_read_seq: 2,
        last_board_at: Some(13),
        created_at: 12,
        closed_at: None,
    };
    let mut wire = gen::encode_swarm_summary_infallible(summary.clone());
    assert_eq!(gen::decode_swarm_summary(wire.clone()).unwrap(), summary);
    wire.status = 2000;
    assert!(gen::decode_swarm_summary(wire).is_err());
}
