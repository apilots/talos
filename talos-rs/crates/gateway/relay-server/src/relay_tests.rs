#[path = "relay_handshake_tests.rs"]
mod handshake_tests;
#[path = "relay_lease_tests.rs"]
mod lease_tests;

use super::*;
use axum::{
    body::{to_bytes, Body},
    http::Request,
};
use futures_util::{SinkExt, StreamExt};
use std::{collections::HashMap, sync::Arc, time::Duration};
use talos_app_protocol::relay::{
    HostToRelay, RelayHeader, RelayLane, RelayMediaKind, RelayRequestHead, RelayResponseHead,
    RelayToHost, RELAY_CHUNK_BYTES, RELAY_VERSION, RELAY_WINDOW_FRAMES,
};
use talos_auth::Actor;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{ConnectionAuth, RuntimePolicy};
use tokio::sync::{Mutex, RwLock};
use tokio_tungstenite::{tungstenite::Message, MaybeTlsStream, WebSocketStream};

type HostSocket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

struct TestNode {
    owner_user_id: String,
    runtime_policy: RuntimePolicy,
    lease_token: Option<String>,
    cancellation: CancellationToken,
    deadline_tx: tokio::sync::watch::Sender<tokio::time::Instant>,
    heartbeats: u64,
}

#[derive(Default)]
struct TestRelayAuthority {
    nodes: RwLock<HashMap<String, TestNode>>,
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl TestRelayAuthority {
    async fn register(&self, owner_user_id: &str, runtime_policy: RuntimePolicy) -> ConnectionAuth {
        self.register_with_ttl(owner_user_id, runtime_policy, Duration::from_secs(90))
            .await
    }

    async fn register_with_ttl(
        &self,
        owner_user_id: &str,
        runtime_policy: RuntimePolicy,
        ttl: Duration,
    ) -> ConnectionAuth {
        let node_id = uuid::Uuid::new_v4().to_string();
        let token = format!("lease-{}", uuid::Uuid::new_v4());
        let (deadline_tx, _) = tokio::sync::watch::channel(tokio::time::Instant::now() + ttl);
        self.nodes.write().await.insert(
            node_id.clone(),
            TestNode {
                owner_user_id: owner_user_id.to_owned(),
                runtime_policy,
                lease_token: Some(token.clone()),
                cancellation: CancellationToken::new(),
                deadline_tx,
                heartbeats: 0,
            },
        );
        ConnectionAuth { node_id, token }
    }

    async fn revoke_lease(&self, node_id: &str) {
        if let Some(node) = self.nodes.write().await.get_mut(node_id) {
            node.lease_token = None;
            node.cancellation.cancel();
        }
    }

    async fn heartbeat(&self, auth: &ConnectionAuth) -> TalosResult<()> {
        let mut nodes = self.nodes.write().await;
        let node = nodes.get_mut(&auth.node_id).ok_or_else(|| {
            TalosError::new(ErrorCode::Unauthenticated, "Unknown computer lease.")
        })?;
        if node.lease_token.as_deref() != Some(auth.token.as_str())
            || node.cancellation.is_cancelled()
        {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Revoked computer lease.",
            ));
        }
        node.heartbeats += 1;
        Ok(())
    }
}

#[async_trait::async_trait]
impl RelayAuthority for TestRelayAuthority {
    async fn revalidate_connection(
        &self,
        auth: &ConnectionAuth,
    ) -> TalosResult<RelayLeasePrincipal> {
        let principal = self.authenticate_lease(auth).await?;
        self.authorize_target(
            &Actor::regular(principal.owner_user_id.clone()),
            &auth.node_id,
        )
        .await?;
        Ok(principal)
    }

    fn admit_delivery(
        &self,
        actor: &Actor,
        computer_id: &str,
        principal: &RelayLeasePrincipal,
    ) -> TalosResult<talos_app_protocol::relay::RelayRequestIdentity> {
        principal.check_live(computer_id)?;
        if principal.owner_user_id != actor.user_id {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Wrong lease owner.",
            ));
        }
        let mut actor = actor.clone();
        actor.access_token = None;
        actor.auth_disabled = false;
        Ok(talos_app_protocol::relay::RelayRequestIdentity(actor))
    }

    fn capability_actor(
        &self,
        computer_id: &str,
        principal: RelayLeasePrincipal,
    ) -> TalosResult<Actor> {
        principal.check_live(computer_id)?;
        Ok(Actor::regular(principal.owner_user_id))
    }

    async fn authenticate_lease(&self, auth: &ConnectionAuth) -> TalosResult<RelayLeasePrincipal> {
        let nodes = self.nodes.read().await;
        let node = nodes.get(&auth.node_id).ok_or_else(|| {
            TalosError::new(ErrorCode::Unauthenticated, "Unknown computer lease.")
        })?;
        if node.lease_token.as_deref() != Some(auth.token.as_str())
            || node.cancellation.is_cancelled()
        {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Invalid or revoked computer lease.",
            ));
        }
        if *node.deadline_tx.borrow() <= tokio::time::Instant::now() {
            return Err(TalosError::new(
                ErrorCode::ResourceExpired,
                "Computer lease has expired.",
            ));
        }
        Ok(RelayLeasePrincipal {
            node_id: auth.node_id.clone(),
            owner_user_id: node.owner_user_id.clone(),
            cancellation: node.cancellation.clone(),
            deadline: node.deadline_tx.subscribe(),
        })
    }

    async fn lock_lifecycle(&self, node_id: &str) -> Box<dyn Send + Sync> {
        let mutex = {
            let mut locks = self.locks.lock().await;
            locks
                .entry(node_id.to_owned())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone()
        };
        Box::new(mutex.lock_owned().await)
    }

    async fn authorize_target(&self, actor: &Actor, computer_id: &str) -> TalosResult<()> {
        let nodes = self.nodes.read().await;
        let Some(node) = nodes.get(computer_id) else {
            return Err(TalosError::new(
                ErrorCode::ResourceNotFound,
                "Computer not found.",
            ));
        };
        if node.owner_user_id != actor.user_id {
            return Err(TalosError::new(
                ErrorCode::ResourceNotFound,
                "Computer not found.",
            ));
        }
        if node.runtime_policy != RuntimePolicy::PersonalDesktop {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Cloud products use their Server product API directly.",
            ));
        }
        Ok(())
    }
}

struct Fixture {
    relay: RelayServer,
    authority: Arc<TestRelayAuthority>,
    auth: ConnectionAuth,
    owner: Actor,
    endpoint: String,
    shutdown: CancellationToken,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}
impl Fixture {
    async fn new(role: RuntimePolicy) -> Self {
        let authority = Arc::new(TestRelayAuthority::default());
        let owner = Actor::regular("alice");
        let auth = authority.register(&owner.user_id, role).await;
        let relay = RelayServer::new(authority.clone());
        let shutdown = CancellationToken::new();
        let router = relay.routes(shutdown.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let ending = shutdown.clone();
        tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(ending.cancelled_owned())
                .await
                .unwrap();
        });
        Self {
            relay,
            authority,
            auth,
            owner,
            endpoint: format!("ws://{address}/talos/product/connect"),
            shutdown,
        }
    }
    async fn host(&self) -> HostSocket {
        let (mut socket, _) = tokio_tungstenite::connect_async(&self.endpoint)
            .await
            .unwrap();
        send(&mut socket, HostToRelay::hello("host", self.auth.clone())).await;
        assert!(matches!(
            next(&mut socket).await,
            RelayToHost::Ready {
                version: RELAY_VERSION,
                ..
            }
        ));
        socket
    }
    fn request(
        &self,
        path: &str,
        body: Body,
    ) -> tokio::task::JoinHandle<TalosResult<axum::http::Response<Body>>> {
        self.request_with_lane(path, body, None)
    }
    fn request_with_lane(
        &self,
        path: &str,
        body: Body,
        lane: Option<RelayLane>,
    ) -> tokio::task::JoinHandle<TalosResult<axum::http::Response<Body>>> {
        let relay = self.relay.clone();
        let owner = self.owner.clone();
        let computer = self.auth.node_id.clone();
        let path = path.to_owned();
        tokio::spawn(async move {
            let mut request = Request::builder()
                .method("POST")
                .uri(path)
                .body(body)
                .unwrap();
            if let Some(lane) = lane {
                request.extensions_mut().insert(lane);
            }
            relay.forward(&owner, &computer, request).await
        })
    }
}
async fn send(socket: &mut HostSocket, message: HostToRelay) {
    message.validate().unwrap();
    socket
        .send(Message::Text(
            serde_json::to_string(&message).unwrap().into(),
        ))
        .await
        .unwrap();
}
async fn next(socket: &mut HostSocket) -> RelayToHost {
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let raw = match frame {
            Message::Text(raw) => raw.as_bytes().to_vec(),
            Message::Binary(raw) => raw.to_vec(),
            Message::Ping(_) | Message::Pong(_) => continue,
            other => panic!("unexpected socket message {other:?}"),
        };
        return serde_json::from_slice(&raw).unwrap();
    }
}
async fn next_request_head(socket: &mut HostSocket) -> RelayRequestHead {
    loop {
        if let RelayToHost::RequestHead { head } = next(socket).await {
            return head;
        }
    }
}
async fn next_request(socket: &mut HostSocket) -> u64 {
    next_request_head(socket).await.stream_id
}
async fn next_media_open(socket: &mut HostSocket) -> talos_app_protocol::relay::RelayMediaOpen {
    loop {
        if let RelayToHost::MediaOpen { open } = next(socket).await {
            return open;
        }
    }
}
async fn reply(socket: &mut HostSocket, id: u64, body: &[u8]) {
    send(
        socket,
        HostToRelay::ResponseHead {
            head: RelayResponseHead {
                stream_id: id,
                status: 201,
                headers: vec![RelayHeader {
                    name: "content-type".into(),
                    value: "text/plain".into(),
                }],
                route_registration: None,
            },
        },
    )
    .await;
    send(
        socket,
        HostToRelay::Data {
            stream_id: id,
            sequence: 1,
            data: body.to_vec(),
        },
    )
    .await;
    send(socket, HostToRelay::End { stream_id: id }).await;
}

#[tokio::test]
async fn forwards_existing_http_headers_and_bounded_body_without_business_storage() {
    let fixture = Fixture::new(RuntimePolicy::PersonalDesktop).await;
    let mut host = fixture.host().await;
    let response = fixture.request("/v1/session", Body::from("typed-product-body"));
    let id = next_request(&mut host).await;
    let mut received = Vec::new();
    loop {
        match next(&mut host).await {
            RelayToHost::Data {
                stream_id,
                sequence,
                data,
            } => {
                assert_eq!(stream_id, id);
                received.extend(data);
                send(
                    &mut host,
                    HostToRelay::Window {
                        stream_id: id,
                        acknowledged: sequence,
                    },
                )
                .await;
            }
            RelayToHost::End { stream_id } if stream_id == id => break,
            _ => {}
        }
    }
    assert_eq!(received, b"typed-product-body");
    reply(&mut host, id, b"product-result").await;
    let response = response.await.unwrap().unwrap();
    assert_eq!(response.status(), 201);
    assert_eq!(response.headers()["content-type"], "text/plain");
    assert_eq!(
        to_bytes(response.into_body(), RELAY_CHUNK_BYTES)
            .await
            .unwrap()
            .as_ref(),
        b"product-result"
    );
}

#[tokio::test]
async fn slow_file_response_does_not_block_an_independent_interactive_request() {
    let fixture = Fixture::new(RuntimePolicy::PersonalDesktop).await;
    let mut host = fixture.host().await;
    let first =
        fixture.request_with_lane("/v1/files/download", Body::empty(), Some(RelayLane::File));
    let first_head = next_request_head(&mut host).await;
    assert_eq!(first_head.lane, RelayLane::File);
    let first_id = first_head.stream_id;
    send(
        &mut host,
        HostToRelay::ResponseHead {
            head: RelayResponseHead {
                stream_id: first_id,
                status: 200,
                headers: vec![],
                route_registration: None,
            },
        },
    )
    .await;
    let held_response = first.await.unwrap().unwrap();
    for sequence in 1..=RELAY_WINDOW_FRAMES {
        send(
            &mut host,
            HostToRelay::Data {
                stream_id: first_id,
                sequence,
                data: vec![7; RELAY_CHUNK_BYTES],
            },
        )
        .await;
    }
    let second = fixture.request("/v1/session/status", Body::empty());
    let second_head = next_request_head(&mut host).await;
    assert_eq!(second_head.lane, RelayLane::Interactive);
    let second_id = second_head.stream_id;
    assert_ne!(first_id, second_id);
    reply(&mut host, second_id, b"interactive-ready").await;
    let response = tokio::time::timeout(Duration::from_secs(5), second)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        to_bytes(response.into_body(), RELAY_CHUNK_BYTES)
            .await
            .unwrap()
            .as_ref(),
        b"interactive-ready"
    );
    drop(held_response);
}

#[tokio::test]
async fn ownership_and_cloud_role_are_checked_before_opening_a_relay_stream() {
    let personal = Fixture::new(RuntimePolicy::PersonalDesktop).await;
    let denied = personal
        .relay
        .forward(
            &Actor::regular("bob"),
            &personal.auth.node_id,
            Request::new(Body::empty()),
        )
        .await;
    assert_eq!(
        denied.unwrap_err().error_code(),
        ErrorCode::ResourceNotFound
    );
    let _attached = personal.host().await;
    assert!(personal
        .relay
        .forward(
            &Actor::regular("bob").with_role(talos_auth::UserRole::Admin),
            &personal.auth.node_id,
            Request::new(Body::empty())
        )
        .await
        .is_err());
    let cloud = Fixture::new(RuntimePolicy::SharedServer).await;
    let denied = cloud
        .relay
        .forward(
            &cloud.owner,
            &cloud.auth.node_id,
            Request::new(Body::empty()),
        )
        .await;
    assert_eq!(denied.unwrap_err().error_code(), ErrorCode::InvalidRequest);
}

#[tokio::test]
async fn lease_revocation_fails_pending_delivery_without_replacing_execution_publication() {
    let fixture = Fixture::new(RuntimePolicy::PersonalDesktop).await;
    let mut host = fixture.host().await;
    let pending = fixture.request("/v1/session", Body::empty());
    next_request(&mut host).await;
    fixture.authority.revoke_lease(&fixture.auth.node_id).await;
    let error = tokio::time::timeout(Duration::from_secs(5), pending)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::ServiceUnavailable);
}

#[tokio::test]
async fn silent_product_socket_expires_while_node_lease_heartbeats_remain_valid() {
    let fixture = Fixture::new(RuntimePolicy::PersonalDesktop).await;
    let mut host = fixture.host().await;
    let pending = fixture.request("/v1/waiting", Body::empty());
    next_request(&mut host).await;
    loop {
        let frame = host.next().await.unwrap().unwrap();
        if matches!(frame, Message::Ping(_)) {
            break;
        }
        assert!(matches!(frame, Message::Text(_)));
    }
    // Do not poll or flush this socket again: its Pong stays unsent.
    fixture.authority.heartbeat(&fixture.auth).await.unwrap();
    let error = tokio::time::timeout(Duration::from_secs(40), pending)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(error.is_code(ErrorCode::ServiceUnavailable));
    assert!(fixture
        .authority
        .authenticate_lease(&fixture.auth)
        .await
        .is_ok());
}

#[tokio::test]
async fn trusted_lane_extension_controls_delivery_without_forwarding_account_credentials() {
    let fixture = Fixture::new(RuntimePolicy::PersonalDesktop).await;
    let mut host = fixture.host().await;
    for lane in [Some(RelayLane::File), None] {
        let relay = fixture.relay.clone();
        let owner = fixture.owner.clone();
        let computer = fixture.auth.node_id.clone();
        let pending = tokio::spawn(async move {
            let mut request = Request::builder()
                .method("POST")
                .uri("/v1/files")
                .header("authorization", "Bearer test-private-token")
                .header("cookie", "test-private-cookie")
                .body(Body::from("typed body"))
                .unwrap();
            if let Some(lane) = lane {
                request.extensions_mut().insert(lane);
            }
            relay.forward(&owner, &computer, request).await
        });
        let head = next_request_head(&mut host).await;
        assert_eq!(head.lane, lane.unwrap_or(RelayLane::Interactive));
        assert!(head
            .headers
            .iter()
            .all(|header| !matches!(header.name.as_str(), "authorization" | "cookie")));
        assert_eq!(head.identity.0.user_id, fixture.owner.user_id);
        assert!(head.identity.0.access_token.is_none());
        assert!(!head.identity.0.auth_disabled);
        assert_eq!(
            head.identity.0.request_origin,
            talos_auth::RequestOrigin::Remote
        );
        reply(&mut host, head.stream_id, b"done").await;
        let response = pending.await.unwrap().unwrap();
        assert_eq!(to_bytes(response.into_body(), 1024).await.unwrap(), "done");
    }
}

#[tokio::test]
async fn bidirectional_media_stream_delivers_frames_with_backpressure_in_both_directions() {
    let fixture = Fixture::new(RuntimePolicy::PersonalDesktop).await;
    let mut host = fixture.host().await;

    let mut owner_with_token = fixture.owner.clone();
    owner_with_token.access_token = Some("secret-token".into());
    owner_with_token.auth_disabled = true;

    let relay = fixture.relay.clone();
    let computer = fixture.auth.node_id.clone();
    let opener = tokio::spawn(async move {
        relay
            .open_media(
                &owner_with_token,
                &computer,
                "media-stream-1".into(),
                "one-time-ticket".into(),
                RelayMediaKind::Desktop,
            )
            .await
    });

    let open = next_media_open(&mut host).await;
    let stream_id = open.stream_id;
    assert_eq!(open.media_stream_id, "media-stream-1");
    assert_eq!(open.ticket, "one-time-ticket");
    assert_eq!(open.kind, RelayMediaKind::Desktop);
    assert_eq!(open.identity.0.user_id, fixture.owner.user_id);
    assert!(open.identity.0.access_token.is_none());
    assert!(!open.identity.0.auth_disabled);

    send(&mut host, HostToRelay::MediaReady { stream_id }).await;
    let mut media = tokio::time::timeout(Duration::from_secs(5), opener)
        .await
        .unwrap()
        .unwrap()
        .unwrap();

    // Viewer -> Host: exceed RELAY_WINDOW_FRAMES to exercise SendWindow backpressure and chunking.
    let total_viewer_chunks = RELAY_WINDOW_FRAMES + 4;
    let tx = media.tx.clone();
    let sender_task = tokio::spawn(async move {
        for idx in 1..=total_viewer_chunks {
            tx.send(vec![idx as u8; 1024]).await.unwrap();
        }
        // Also send one oversized frame (> RELAY_CHUNK_BYTES) to verify splitting.
        tx.send(vec![0xAB; RELAY_CHUNK_BYTES + 512]).await.unwrap();
    });

    let mut host_received = Vec::new();
    let expected_host_frames = total_viewer_chunks + 2;
    for expected_seq in 1..=expected_host_frames {
        match next(&mut host).await {
            RelayToHost::Data {
                stream_id: id,
                sequence,
                data,
            } => {
                assert_eq!(id, stream_id);
                assert_eq!(sequence, expected_seq);
                host_received.push(data);
                send(
                    &mut host,
                    HostToRelay::Window {
                        stream_id,
                        acknowledged: sequence,
                    },
                )
                .await;
            }
            _ => panic!("expected media Data frame"),
        }
    }
    sender_task.await.unwrap();
    for idx in 1..=total_viewer_chunks {
        assert_eq!(host_received[(idx - 1) as usize], vec![idx as u8; 1024]);
    }
    assert_eq!(
        host_received[total_viewer_chunks as usize].len(),
        RELAY_CHUNK_BYTES
    );
    assert_eq!(host_received[(total_viewer_chunks + 1) as usize].len(), 512);

    // Host -> Viewer: exceed RELAY_WINDOW_FRAMES, pacing by RelayToHost::Window acks.
    let total_host_chunks = RELAY_WINDOW_FRAMES + 4;
    for seq in 1..=RELAY_WINDOW_FRAMES {
        send(
            &mut host,
            HostToRelay::Data {
                stream_id,
                sequence: seq,
                data: vec![seq as u8; 512],
            },
        )
        .await;
    }

    let mut viewer_received = Vec::new();
    let mut acked = 0_u64;
    let mut next_to_send = RELAY_WINDOW_FRAMES + 1;
    while viewer_received.len() < total_host_chunks as usize {
        let chunk = tokio::time::timeout(Duration::from_secs(5), media.rx.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        viewer_received.push(chunk);
        while acked < viewer_received.len() as u64 {
            match next(&mut host).await {
                RelayToHost::Window {
                    stream_id: id,
                    acknowledged,
                } => {
                    assert_eq!(id, stream_id);
                    assert!(acknowledged > acked);
                    acked = acknowledged;
                }
                _ => panic!("expected media Window ack"),
            }
        }
        if next_to_send <= total_host_chunks {
            send(
                &mut host,
                HostToRelay::Data {
                    stream_id,
                    sequence: next_to_send,
                    data: vec![next_to_send as u8; 512],
                },
            )
            .await;
            next_to_send += 1;
        }
    }
    for seq in 1..=total_host_chunks {
        assert_eq!(
            viewer_received[(seq - 1) as usize].as_ref(),
            vec![seq as u8; 512].as_slice()
        );
    }

    // Half-close viewer outbound -> host sees RelayToHost::End.
    drop(media.tx);
    assert!(matches!(
        next(&mut host).await,
        RelayToHost::End { stream_id: id } if id == stream_id
    ));

    // Host sends End -> viewer rx completes cleanly with None.
    send(&mut host, HostToRelay::End { stream_id }).await;
    assert!(
        tokio::time::timeout(Duration::from_secs(5), media.rx.recv())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn dropping_media_stream_sends_cancel_to_host() {
    let fixture = Fixture::new(RuntimePolicy::PersonalDesktop).await;
    let mut host = fixture.host().await;

    let relay = fixture.relay.clone();
    let owner = fixture.owner.clone();
    let computer = fixture.auth.node_id.clone();
    let opener = tokio::spawn(async move {
        relay
            .open_media(
                &owner,
                &computer,
                "media-drop".into(),
                "ticket-drop".into(),
                RelayMediaKind::Desktop,
            )
            .await
    });

    let open = next_media_open(&mut host).await;
    send(
        &mut host,
        HostToRelay::MediaReady {
            stream_id: open.stream_id,
        },
    )
    .await;
    let media = opener.await.unwrap().unwrap();
    drop(media);

    loop {
        if let RelayToHost::Cancel { stream_id } = next(&mut host).await {
            assert_eq!(stream_id, open.stream_id);
            break;
        }
    }
}

#[tokio::test]
async fn host_failure_propagates_to_media_rx_and_cancels_stream() {
    let fixture = Fixture::new(RuntimePolicy::PersonalDesktop).await;
    let mut host = fixture.host().await;

    let relay = fixture.relay.clone();
    let owner = fixture.owner.clone();
    let computer = fixture.auth.node_id.clone();
    let opener = tokio::spawn(async move {
        relay
            .open_media(
                &owner,
                &computer,
                "media-fail".into(),
                "ticket-fail".into(),
                RelayMediaKind::Desktop,
            )
            .await
    });

    let open = next_media_open(&mut host).await;
    send(
        &mut host,
        HostToRelay::MediaReady {
            stream_id: open.stream_id,
        },
    )
    .await;
    let mut media = opener.await.unwrap().unwrap();

    let expected = TalosError::new(ErrorCode::PermissionDenied, "Invalid media ticket.");
    send(
        &mut host,
        HostToRelay::Failure {
            stream_id: open.stream_id,
            error: expected.to_api_error(),
        },
    )
    .await;

    let received = tokio::time::timeout(Duration::from_secs(5), media.rx.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(received.error_code(), ErrorCode::PermissionDenied);
    tokio::time::timeout(Duration::from_secs(5), media.cancel.cancelled())
        .await
        .unwrap();
}

#[tokio::test]
async fn lease_revocation_tears_down_active_media_stream() {
    let fixture = Fixture::new(RuntimePolicy::PersonalDesktop).await;
    let mut host = fixture.host().await;

    let relay = fixture.relay.clone();
    let owner = fixture.owner.clone();
    let computer = fixture.auth.node_id.clone();
    let opener = tokio::spawn(async move {
        relay
            .open_media(
                &owner,
                &computer,
                "media-revoke".into(),
                "ticket-revoke".into(),
                RelayMediaKind::Desktop,
            )
            .await
    });

    let open = next_media_open(&mut host).await;
    send(
        &mut host,
        HostToRelay::MediaReady {
            stream_id: open.stream_id,
        },
    )
    .await;
    let mut media = opener.await.unwrap().unwrap();

    fixture.authority.revoke_lease(&fixture.auth.node_id).await;

    tokio::time::timeout(Duration::from_secs(5), media.cancel.cancelled())
        .await
        .unwrap();
    let err = tokio::time::timeout(Duration::from_secs(5), media.rx.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(err.error_code(), ErrorCode::ServiceUnavailable);
}

#[tokio::test]
async fn unauthorized_actor_is_rejected_by_open_media() {
    let personal = Fixture::new(RuntimePolicy::PersonalDesktop).await;
    let _host = personal.host().await;

    let non_owner = personal
        .relay
        .open_media(
            &Actor::regular("bob"),
            &personal.auth.node_id,
            "media-unauth".into(),
            "ticket".into(),
            RelayMediaKind::Desktop,
        )
        .await;
    assert_eq!(
        non_owner.err().unwrap().error_code(),
        ErrorCode::ResourceNotFound
    );

    let admin_non_owner = personal
        .relay
        .open_media(
            &Actor::regular("bob").with_role(talos_auth::UserRole::Admin),
            &personal.auth.node_id,
            "media-admin".into(),
            "ticket".into(),
            RelayMediaKind::Desktop,
        )
        .await;
    assert!(admin_non_owner.is_err());

    let cloud = Fixture::new(RuntimePolicy::SharedServer).await;
    let cloud_err = cloud
        .relay
        .open_media(
            &cloud.owner,
            &cloud.auth.node_id,
            "media-cloud".into(),
            "ticket".into(),
            RelayMediaKind::Desktop,
        )
        .await;
    assert_eq!(
        cloud_err.err().unwrap().error_code(),
        ErrorCode::InvalidRequest
    );
}

#[tokio::test]
async fn media_protocol_rejects_data_before_ready_and_mismatched_stream_kinds() {
    let fixture = Fixture::new(RuntimePolicy::PersonalDesktop).await;
    let mut host = fixture.host().await;

    // 1. Data before MediaReady fails the media stream.
    let relay = fixture.relay.clone();
    let owner = fixture.owner.clone();
    let computer = fixture.auth.node_id.clone();
    let opener = tokio::spawn(async move {
        relay
            .open_media(
                &owner,
                &computer,
                "media-early-data".into(),
                "ticket-early".into(),
                RelayMediaKind::Desktop,
            )
            .await
    });
    let open = next_media_open(&mut host).await;
    send(
        &mut host,
        HostToRelay::Data {
            stream_id: open.stream_id,
            sequence: 1,
            data: b"too-early".to_vec(),
        },
    )
    .await;
    let err = tokio::time::timeout(Duration::from_secs(5), opener)
        .await
        .unwrap()
        .unwrap()
        .err()
        .unwrap();
    assert_eq!(err.error_code(), ErrorCode::InvalidRequest);

    // 2. ResponseHead on a Media stream is rejected.
    let relay = fixture.relay.clone();
    let owner = fixture.owner.clone();
    let computer = fixture.auth.node_id.clone();
    let opener = tokio::spawn(async move {
        relay
            .open_media(
                &owner,
                &computer,
                "media-wrong-head".into(),
                "ticket-head".into(),
                RelayMediaKind::Desktop,
            )
            .await
    });
    let open = next_media_open(&mut host).await;
    send(
        &mut host,
        HostToRelay::ResponseHead {
            head: RelayResponseHead {
                stream_id: open.stream_id,
                status: 200,
                headers: vec![],
                route_registration: None,
            },
        },
    )
    .await;
    let err = tokio::time::timeout(Duration::from_secs(5), opener)
        .await
        .unwrap()
        .unwrap()
        .err()
        .unwrap();
    assert_eq!(err.error_code(), ErrorCode::InvalidRequest);

    // 3. MediaReady on an HTTP stream is rejected.
    let http = fixture.request("/v1/session", Body::empty());
    let http_id = next_request(&mut host).await;
    send(&mut host, HostToRelay::MediaReady { stream_id: http_id }).await;
    let err = tokio::time::timeout(Duration::from_secs(5), http)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(err.error_code(), ErrorCode::InvalidRequest);
}
