use super::*;
use std::net::SocketAddr;

#[tokio::test]
async fn default_empty_allowed_origins_denies_cross_origin_and_strips_upstream_wildcard() {
    let h = TestHarness::start(ConnectionsConfig {
        preview_base_url: Some("https://preview.example.test/".into()),
        callback_origin: None,
        cloud_auth_url: None,
        allowed_origins: vec![],
        ..Default::default()
    })
    .await;

    let comp = h.create_computer("alice-token", "CorsBox").await;
    let node_id = comp.node.node_id.clone();
    let lease = h
        .register_computer(&node_id, &comp.credential.token, None)
        .await;
    let host = connect_host_with_upstream_cors(
        h.addr,
        ConnectionAuth {
            node_id: node_id.clone(),
            token: lease.lease_token,
        },
    )
    .await;

    // 1. Cross-origin preflight is explicitly denied (403) with no ACAO header.
    let preflight = h
        .client
        .request(Method::OPTIONS, format!("{}/v1/computers", h.base_url))
        .header(reqwest::header::ORIGIN, "https://evil.example")
        .header(reqwest::header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
        .send()
        .await
        .unwrap();
    assert_eq!(preflight.status(), StatusCode::FORBIDDEN);
    assert!(preflight
        .headers()
        .get(reqwest::header::ACCESS_CONTROL_ALLOW_ORIGIN)
        .is_none());

    // 2. Relayed product response attempting `Access-Control-Allow-Origin: *` has CORS stripped.
    let relayed_cross = h
        .client
        .get(format!("{}/v1/sessions", h.base_url))
        .bearer_auth("alice-token")
        .header("x-talos-computer", &node_id)
        .header(reqwest::header::ORIGIN, "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(relayed_cross.status(), StatusCode::OK);
    assert!(relayed_cross
        .headers()
        .get(reqwest::header::ACCESS_CONTROL_ALLOW_ORIGIN)
        .is_none());
    assert!(relayed_cross
        .headers()
        .get(reqwest::header::ACCESS_CONTROL_ALLOW_CREDENTIALS)
        .is_none());

    // 3. Same-origin request works cleanly without emitting wildcard CORS.
    let same_origin_resp = h
        .client
        .get(format!("{}/v1/computers", h.base_url))
        .bearer_auth("alice-token")
        .header(reqwest::header::ORIGIN, format!("http://{}", h.addr))
        .send()
        .await
        .unwrap();
    assert_eq!(same_origin_resp.status(), StatusCode::OK);
    assert!(same_origin_resp
        .headers()
        .get(reqwest::header::ACCESS_CONTROL_ALLOW_ORIGIN)
        .is_none());

    // 4. Native client without Origin header continues working untouched (and upstream * stripped).
    let native_resp = h
        .client
        .get(format!("{}/v1/sessions", h.base_url))
        .bearer_auth("alice-token")
        .header("x-talos-computer", &node_id)
        .send()
        .await
        .unwrap();
    assert_eq!(native_resp.status(), StatusCode::OK);
    assert!(native_resp
        .headers()
        .get(reqwest::header::ACCESS_CONTROL_ALLOW_ORIGIN)
        .is_none());

    host.cancel();
}

#[tokio::test]
async fn configured_allowed_origins_normalize_echo_exact_origin_and_enforce_ws_policies() {
    let h = TestHarness::start(ConnectionsConfig {
        preview_base_url: Some("https://preview.example.test/".into()),
        callback_origin: None,
        cloud_auth_url: None,
        allowed_origins: vec![
            "https://App.Example.Test:443/".into(),
            "http://localhost:3000".into(),
        ],
        ..Default::default()
    })
    .await;

    let comp = h.create_computer("alice-token", "AllowBox").await;
    let node_id = comp.node.node_id.clone();
    let lease = h
        .register_computer(&node_id, &comp.credential.token, None)
        .await;
    let host = connect_host_with_upstream_cors(
        h.addr,
        ConnectionAuth {
            node_id: node_id.clone(),
            token: lease.lease_token,
        },
    )
    .await;

    // 1. Allowed normalized cross-origin gets exact origin + Vary: Origin, overriding upstream *.
    let allowed = h
        .client
        .get(format!("{}/v1/sessions", h.base_url))
        .bearer_auth("alice-token")
        .header("x-talos-computer", &node_id)
        .header(reqwest::header::ORIGIN, "https://app.example.test")
        .send()
        .await
        .unwrap();
    assert_eq!(allowed.status(), StatusCode::OK);
    assert_eq!(
        allowed
            .headers()
            .get(reqwest::header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|v| v.to_str().ok()),
        Some("https://app.example.test")
    );
    assert!(allowed
        .headers()
        .get_all(reqwest::header::VARY)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| v.eq_ignore_ascii_case("Origin") || v.contains("Origin")));

    // 2. Null / unlisted origin preflight is denied (403).
    for bad_origin in [
        "null",
        "https://attacker.example",
        "https://app.example.test/sub",
    ] {
        let denied = h
            .client
            .request(Method::OPTIONS, format!("{}/v1/computers", h.base_url))
            .header(reqwest::header::ORIGIN, bad_origin)
            .header(reqwest::header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        assert!(denied
            .headers()
            .get(reqwest::header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none());
    }

    // 3. Desktop WebSocket origin policy: allowed origin & same-origin upgrade; unlisted origin rejected.
    for (origin, expect_ok) in [
        (Some(format!("http://{}", h.addr)), true),
        (Some("https://app.example.test".to_string()), true),
        (Some("https://evil.example".to_string()), false),
        (Some("null".to_string()), false),
        (None, true),
    ] {
        let mut req = format!("ws://{}/v1/desktop/stream?streamId=ds-1", h.addr)
            .into_client_request()
            .unwrap();
        if let Some(origin) = origin {
            req.headers_mut().insert("origin", origin.parse().unwrap());
        }
        let res = tokio_tungstenite::connect_async(req).await;
        if expect_ok {
            assert!(res.is_ok(), "desktop WS should upgrade");
        } else {
            let err = res.expect_err("desktop WS must reject unlisted origin");
            let tokio_tungstenite::tungstenite::Error::Http(resp) = err else {
                panic!("expected HTTP 403, got {err:?}");
            };
            assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        }
    }

    // 4. Host WSS (/talos/product/connect) rejects ANY Origin header (even an allowed one!).
    for origin in [
        format!("http://{}", h.addr),
        "https://app.example.test".to_string(),
        "https://evil.example".to_string(),
    ] {
        let mut req = format!("ws://{}/talos/product/connect", h.addr)
            .into_client_request()
            .unwrap();
        req.headers_mut().insert("origin", origin.parse().unwrap());
        let err = tokio_tungstenite::connect_async(req)
            .await
            .expect_err("host WSS must reject browser Origin");
        let tokio_tungstenite::tungstenite::Error::Http(resp) = err else {
            panic!("expected HTTP 403, got {err:?}");
        };
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    // 5. Preview subdomain strips upstream * and denies unlisted cross-origin preflights.
    let preview_id = uuid::Uuid::new_v4().to_string();
    let route = PreviewSubdomainRoute::new(&node_id, &preview_id).unwrap();
    let preview_host = format!("{}.preview.example.test", route.host_label());
    let preview_unlisted = h
        .client
        .get(format!("{}/index.html", h.base_url))
        .header(reqwest::header::HOST, &preview_host)
        .header(reqwest::header::ORIGIN, "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(preview_unlisted.status(), StatusCode::OK);
    assert!(preview_unlisted
        .headers()
        .get(reqwest::header::ACCESS_CONTROL_ALLOW_ORIGIN)
        .is_none());

    let preview_preflight = h
        .client
        .request(Method::OPTIONS, format!("{}/index.html", h.base_url))
        .header(reqwest::header::HOST, &preview_host)
        .header(reqwest::header::ORIGIN, "https://evil.example")
        .header(reqwest::header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
        .send()
        .await
        .unwrap();
    assert_eq!(preview_preflight.status(), StatusCode::FORBIDDEN);

    // 6. Allowed origin on a valid preview subdomain gets ACAO + Expose-Headers + Range preflight.
    let preview_allowed_preflight = h
        .client
        .request(Method::OPTIONS, format!("{}/report.pdf", h.base_url))
        .header(reqwest::header::HOST, &preview_host)
        .header(reqwest::header::ORIGIN, "https://app.example.test")
        .header(reqwest::header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
        .header(reqwest::header::ACCESS_CONTROL_REQUEST_HEADERS, "Range")
        .send()
        .await
        .unwrap();
    assert_eq!(preview_allowed_preflight.status(), StatusCode::OK);
    assert_eq!(
        preview_allowed_preflight
            .headers()
            .get(reqwest::header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|v| v.to_str().ok()),
        Some("https://app.example.test")
    );
    assert_eq!(
        preview_allowed_preflight
            .headers()
            .get(reqwest::header::ACCESS_CONTROL_ALLOW_HEADERS)
            .and_then(|v| v.to_str().ok()),
        Some("Range")
    );

    let preview_allowed = h
        .client
        .get(format!("{}/report.pdf", h.base_url))
        .header(reqwest::header::HOST, &preview_host)
        .header(reqwest::header::ORIGIN, "https://app.example.test")
        .send()
        .await
        .unwrap();
    assert_eq!(preview_allowed.status(), StatusCode::OK);
    assert_eq!(
        preview_allowed
            .headers()
            .get(reqwest::header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|v| v.to_str().ok()),
        Some("https://app.example.test")
    );
    let exposed = preview_allowed
        .headers()
        .get(reqwest::header::ACCESS_CONTROL_EXPOSE_HEADERS)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert!(exposed.contains("Content-Length"), "exposed={exposed}");
    assert!(exposed.contains("Content-Range"), "exposed={exposed}");
    assert!(exposed.contains("Accept-Ranges"), "exposed={exposed}");

    host.cancel();
}

#[tokio::test]
async fn preview_subdomain_allows_callback_origin_when_allowed_origins_empty() {
    let h = TestHarness::start(ConnectionsConfig {
        preview_base_url: Some("https://preview.example.test/".into()),
        callback_origin: Some("https://Cloud.Example.Test:443/".into()),
        cloud_auth_url: None,
        allowed_origins: vec![],
        ..Default::default()
    })
    .await;

    let comp = h.create_computer("alice-token", "CallbackBox").await;
    let node_id = comp.node.node_id.clone();
    let lease = h
        .register_computer(&node_id, &comp.credential.token, None)
        .await;
    let host = connect_host_with_upstream_cors(
        h.addr,
        ConnectionAuth {
            node_id: node_id.clone(),
            token: lease.lease_token,
        },
    )
    .await;

    let preview_id = uuid::Uuid::new_v4().to_string();
    let route = PreviewSubdomainRoute::new(&node_id, &preview_id).unwrap();
    let preview_host = format!("{}.preview.example.test", route.host_label());

    let preflight = h
        .client
        .request(Method::OPTIONS, format!("{}/media.mp4", h.base_url))
        .header(reqwest::header::HOST, &preview_host)
        .header(reqwest::header::ORIGIN, "https://cloud.example.test")
        .header(reqwest::header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
        .header(reqwest::header::ACCESS_CONTROL_REQUEST_HEADERS, "Range")
        .send()
        .await
        .unwrap();
    assert_eq!(preflight.status(), StatusCode::OK);
    assert_eq!(
        preflight
            .headers()
            .get(reqwest::header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|v| v.to_str().ok()),
        Some("https://cloud.example.test")
    );
    assert_eq!(
        preflight
            .headers()
            .get(reqwest::header::ACCESS_CONTROL_ALLOW_HEADERS)
            .and_then(|v| v.to_str().ok()),
        Some("Range")
    );

    let allowed = h
        .client
        .get(format!("{}/media.mp4", h.base_url))
        .header(reqwest::header::HOST, &preview_host)
        .header(reqwest::header::ORIGIN, "https://cloud.example.test")
        .send()
        .await
        .unwrap();
    assert_eq!(allowed.status(), StatusCode::OK);
    assert_eq!(
        allowed
            .headers()
            .get(reqwest::header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|v| v.to_str().ok()),
        Some("https://cloud.example.test")
    );
    let exposed = allowed
        .headers()
        .get(reqwest::header::ACCESS_CONTROL_EXPOSE_HEADERS)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert!(exposed.contains("Content-Length"), "exposed={exposed}");
    assert!(exposed.contains("Content-Range"), "exposed={exposed}");
    assert!(exposed.contains("Accept-Ranges"), "exposed={exposed}");

    // Unlisted origin is still denied on preview subdomain.
    let denied = h
        .client
        .get(format!("{}/media.mp4", h.base_url))
        .header(reqwest::header::HOST, &preview_host)
        .header(reqwest::header::ORIGIN, "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::OK);
    assert!(denied
        .headers()
        .get(reqwest::header::ACCESS_CONTROL_ALLOW_ORIGIN)
        .is_none());
    assert!(denied
        .headers()
        .get(reqwest::header::ACCESS_CONTROL_EXPOSE_HEADERS)
        .is_none());

    // Malformed preview subdomain remains 400 with no ACAO even for callback_origin.
    let malformed = h
        .client
        .get(format!("{}/media.mp4", h.base_url))
        .header(reqwest::header::HOST, "evil.preview.example.test")
        .header(reqwest::header::ORIGIN, "https://cloud.example.test")
        .send()
        .await
        .unwrap();
    assert_eq!(malformed.status(), StatusCode::BAD_REQUEST);
    assert!(malformed
        .headers()
        .get(reqwest::header::ACCESS_CONTROL_ALLOW_ORIGIN)
        .is_none());

    // Non-preview endpoints still enforce allowed_origins (empty) rather than implicitly allowing callback_origin.
    let api_denied = h
        .client
        .get(format!("{}/v1/computers", h.base_url))
        .bearer_auth("alice-token")
        .header(reqwest::header::ORIGIN, "https://cloud.example.test")
        .send()
        .await
        .unwrap();
    assert_eq!(api_denied.status(), StatusCode::OK);
    assert!(api_denied
        .headers()
        .get(reqwest::header::ACCESS_CONTROL_ALLOW_ORIGIN)
        .is_none());

    host.cancel();
}

struct SimpleCorsHost {
    cancel: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}
impl SimpleCorsHost {
    fn cancel(self) {
        self.cancel.cancel();
        self.task.abort();
    }
}

async fn connect_host_with_upstream_cors(addr: SocketAddr, auth: ConnectionAuth) -> SimpleCorsHost {
    let (mut socket, _) =
        tokio_tungstenite::connect_async(format!("ws://{addr}/talos/product/connect"))
            .await
            .unwrap();
    send_host_frame(&mut socket, HostToRelay::hello("cors-host", auth)).await;
    assert!(matches!(
        next_relay_frame(&mut socket).await,
        Some(RelayToHost::Ready { .. })
    ));
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = stop.cancelled() => break,
                msg = socket.next() => {
                    let Some(Ok(frame)) = msg else { break; };
                    let raw = match frame {
                        Message::Text(t) => t.as_bytes().to_vec(),
                        Message::Binary(b) => b.to_vec(),
                        Message::Ping(p) => { let _ = socket.send(Message::Pong(p)).await; continue; }
                        _ => continue,
                    };
                    if let Ok(RelayToHost::RequestHead { head }) = serde_json::from_slice::<RelayToHost>(&raw) {
                        send_host_frame(&mut socket, HostToRelay::ResponseHead {
                            head: RelayResponseHead {
                                stream_id: head.stream_id,
                                status: 200,
                                headers: vec![
                                    RelayHeader { name: "content-type".into(), value: "application/json".into() },
                                    RelayHeader { name: "access-control-allow-origin".into(), value: "*".into() },
                                    RelayHeader { name: "access-control-allow-credentials".into(), value: "true".into() },
                                ],
                                route_registration: None,
                            },
                        }).await;
                        send_host_frame(&mut socket, HostToRelay::Data {
                            stream_id: head.stream_id,
                            sequence: 1,
                            data: b"{}".to_vec(),
                        }).await;
                        send_host_frame(&mut socket, HostToRelay::End { stream_id: head.stream_id }).await;
                    }
                }
            }
        }
    });
    SimpleCorsHost { cancel, task }
}
