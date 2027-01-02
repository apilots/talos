use super::*;
use axum::Router;
use talos_app_protocol::relay::{HostToRelay, RelayToHost};
use talos_auth::Actor;

#[tokio::test]
async fn host_rejects_delegated_identity_outside_its_current_lease_owner() {
    use talos_app_protocol::relay::{RelayLane, RelayRequestHead, RelayRequestIdentity};
    let (connection, _outgoing) = Connection::new(
        "lease-owner".into(),
        "personal-host".into(),
        Router::new(),
        None,
    );
    let result = connection
        .dispatch(RelayToHost::RequestHead {
            head: RelayRequestHead {
                stream_id: 1,
                identity: RelayRequestIdentity(talos_auth::Actor::regular("another-account")),
                method: "GET".into(),
                path_and_query: "/v1/files".into(),
                headers: vec![],
                lane: RelayLane::Interactive,
                callback_origin: None,
                preview_origin: None,
                access_scope: None,
            },
        })
        .await;
    assert!(result.unwrap_err().is_code(ErrorCode::PermissionDenied));
    assert!(connection.streams.lock().await.is_empty());
}

#[tokio::test]
async fn host_rejects_media_open_when_unconfigured_or_unowned() {
    use talos_app_protocol::relay::{RelayMediaKind, RelayMediaOpen, RelayRequestIdentity};

    let (connection, mut receivers) = Connection::new(
        "lease-owner".into(),
        "personal-host".into(),
        Router::new(),
        None,
    );
    let wrong_owner = connection
        .dispatch(RelayToHost::MediaOpen {
            open: RelayMediaOpen {
                stream_id: 1,
                identity: RelayRequestIdentity(Actor::regular("another-account")),
                media_stream_id: "media-1".into(),
                ticket: "ticket-1".into(),
                kind: RelayMediaKind::Desktop,
            },
        })
        .await;
    assert!(wrong_owner
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    assert!(connection.streams.lock().await.is_empty());

    connection
        .dispatch(RelayToHost::MediaOpen {
            open: RelayMediaOpen {
                stream_id: 2,
                identity: RelayRequestIdentity(Actor::regular("lease-owner")),
                media_stream_id: "media-2".into(),
                ticket: "ticket-2".into(),
                kind: RelayMediaKind::Desktop,
            },
        })
        .await
        .unwrap();
    assert!(connection.streams.lock().await.is_empty());
    let frame = receivers.recv().await.unwrap();
    assert!(matches!(
        frame,
        HostToRelay::Failure {
            stream_id: 2,
            ref error,
        } if error.code == ErrorCode::ServiceUnavailable
    ));
}

#[tokio::test]
async fn outbox_prioritizes_control_and_rotates_ready_data_lanes() {
    use talos_app_protocol::relay::RelayLane;
    let (connection, mut receivers) =
        Connection::new("owner".into(), "host".into(), Router::new(), None);
    for (lane, stream_id) in [
        (RelayLane::Media, 3),
        (RelayLane::File, 2),
        (RelayLane::Interactive, 1),
        (RelayLane::Interactive, 4),
    ] {
        connection
            .outgoing
            .send(lane, HostToRelay::End { stream_id })
            .await
            .unwrap();
    }
    connection
        .outgoing
        .control(HostToRelay::Cancel { stream_id: 5 })
        .unwrap();
    assert!(matches!(
        receivers.recv().await,
        Some(HostToRelay::Cancel { stream_id: 5 })
    ));
    for expected in [1, 2, 3, 4] {
        assert!(
            matches!(receivers.recv().await, Some(HostToRelay::End { stream_id }) if stream_id == expected)
        );
    }
}

#[tokio::test]
async fn losing_a_lease_releases_blocked_streams_and_rejects_new_credit() {
    use talos_app_protocol::relay::RELAY_WINDOW_FRAMES;
    let (connection, _receivers) =
        Connection::new("owner".into(), "host".into(), Router::new(), None);
    let (stream, _body) = connection.admit(1).await.unwrap();
    for _ in 0..RELAY_WINDOW_FRAMES {
        stream.reserve(&connection.cancel).await.unwrap();
    }
    let blocked = stream.reserve(&connection.cancel);
    tokio::pin!(blocked);
    assert!(futures_util::poll!(&mut blocked).is_pending());
    connection.fail_all().await;
    assert!(blocked
        .await
        .unwrap_err()
        .is_code(ErrorCode::ServiceUnavailable));
    assert!(connection.streams.lock().await.is_empty());
    assert!(stream.cancel.is_cancelled());
}

#[tokio::test]
async fn unread_request_body_preserves_response_and_sibling_stream() {
    use axum::{extract::Request, routing::post};
    use std::sync::Arc;
    use talos_app_protocol::relay::{RelayLane, RelayRequestHead, RelayRequestIdentity};
    use tokio::sync::Notify;

    let dropped = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let router = Router::new().route(
        "/v1/config/reload",
        post({
            let dropped = dropped.clone();
            let release = release.clone();
            move |request: Request| async move {
                drop(request);
                dropped.notify_one();
                release.notified().await;
                "ok"
            }
        }),
    );
    let (connection, mut responses) = Connection::new("owner".into(), "host".into(), router, None);
    let (sibling, mut sibling_body) = connection.admit(2).await.unwrap();
    connection
        .dispatch(RelayToHost::RequestHead {
            head: RelayRequestHead {
                stream_id: 1,
                identity: RelayRequestIdentity(Actor::regular("owner")),
                method: "POST".into(),
                path_and_query: "/v1/config/reload".into(),
                headers: vec![],
                lane: RelayLane::Interactive,
                callback_origin: None,
                preview_origin: None,
                access_scope: None,
            },
        })
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), dropped.notified())
        .await
        .unwrap();
    for stream_id in [1, 2] {
        connection
            .dispatch(RelayToHost::Data {
                stream_id,
                sequence: 1,
                data: b"{}".to_vec(),
            })
            .await
            .unwrap();
        connection
            .dispatch(RelayToHost::End { stream_id })
            .await
            .unwrap();
    }
    release.notify_one();
    assert!(
        matches!(responses.recv().await, Some(HostToRelay::ResponseHead { head }) if head.stream_id == 1 && head.status == 200)
    );
    assert!(
        matches!(responses.recv().await, Some(HostToRelay::Data { stream_id:1, sequence:1,data }) if data == b"ok")
    );
    assert!(matches!(
        responses.recv().await,
        Some(HostToRelay::End { stream_id: 1 })
    ));
    assert!(
        matches!(sibling_body.recv().await, Some(state::Chunk::Data { sequence:1, bytes }) if bytes.as_ref() == b"{}")
    );
    assert!(sibling_body.recv().await.is_none());
    assert!(!sibling.cancel.is_cancelled());
    assert!(!connection.cancel.is_cancelled());
}

#[tokio::test]
async fn dropped_request_reader_grants_no_credit_and_still_checks_sequence() {
    use talos_app_protocol::relay::RELAY_WINDOW_FRAMES;
    let (connection, mut responses) =
        Connection::new("owner".into(), "host".into(), Router::new(), None);
    for (id, allowed) in [(1, RELAY_WINDOW_FRAMES), (2, 1)] {
        let (stream, receiver) = connection.admit(id).await.unwrap();
        drop(receiver);
        for sequence in 1..=allowed {
            connection
                .dispatch(RelayToHost::Data {
                    stream_id: id,
                    sequence,
                    data: vec![1],
                })
                .await
                .unwrap();
        }
        assert!(!stream.cancel.is_cancelled());
        let sequence = if id == 1 { allowed + 1 } else { 1 };
        connection
            .dispatch(RelayToHost::Data {
                stream_id: id,
                sequence,
                data: vec![1],
            })
            .await
            .unwrap();
        assert!(
            matches!(responses.recv().await, Some(HostToRelay::Failure {stream_id, error}) if stream_id == id && error.code == ErrorCode::InvalidRequest)
        );
        assert!(stream.cancel.is_cancelled());
        assert!(!connection.cancel.is_cancelled());
    }
}
