use super::*;

#[test]
fn registration_and_data_round_trip_without_losing_credentials_or_binary_content() {
    let encoded = serde_json::to_vec(&HostToRelay::hello(
        "host",
        ConnectionAuth {
            node_id: "computer-a".into(),
            token: "test-lease".into(),
        },
    ))
    .unwrap();
    let decoded: HostToRelay = serde_json::from_slice(&encoded).unwrap();
    decoded.validate().unwrap();
    let HostToRelay::Hello {
        version,
        min_version,
        auth,
        supported_capabilities,
        required_capabilities,
        ..
    } = decoded
    else {
        panic!("expected Hello")
    };
    assert_eq!(
        (version, min_version, auth.node_id, auth.token),
        (
            RELAY_VERSION,
            Some(RELAY_MIN_VERSION),
            "computer-a".into(),
            "test-lease".into()
        )
    );
    assert!(supported_capabilities.contains(&RelayCapability::ResponseRouteRegistration));
    assert!(required_capabilities.is_empty());
    let bytes = vec![0, 255, 4, 17];
    let encoded = serde_json::to_vec(&RelayToHost::Data {
        stream_id: 1,
        sequence: 1,
        data: bytes.clone(),
    })
    .unwrap();
    let decoded: RelayToHost = serde_json::from_slice(&encoded).unwrap();
    let RelayToHost::Data {
        stream_id,
        sequence,
        data,
    } = decoded
    else {
        panic!("expected Data")
    };
    assert_eq!((stream_id, sequence, data), (1, 1, bytes));
}
#[test]
fn credit_is_returned_only_for_data_consumed_in_order() {
    let mut sent = SendWindow::default();
    let mut received = ReceiveWindow::default();
    for seq in 1..=RELAY_WINDOW_FRAMES {
        assert_eq!(sent.reserve(), Some(seq));
        received.receive(seq).unwrap();
    }
    assert_eq!(sent.reserve(), None);
    assert!(received.receive(RELAY_WINDOW_FRAMES + 1).is_err());
    assert!(received.consume(2).is_err());
    let acknowledged = received.consume(1).unwrap();
    sent.acknowledge(acknowledged).unwrap();
    assert_eq!(sent.reserve(), Some(RELAY_WINDOW_FRAMES + 1));
    received.receive(RELAY_WINDOW_FRAMES + 1).unwrap();
    assert!(sent.acknowledge(RELAY_WINDOW_FRAMES + 2).is_err());
}
#[test]
fn malformed_targets_and_oversized_frames_fail_at_the_transport_boundary() {
    let mut head = RelayRequestHead {
        stream_id: 1,
        identity: RelayRequestIdentity(talos_auth::Actor::regular("owner")),
        method: "GET".into(),
        path_and_query: "/v1/session".into(),
        headers: vec![],
        lane: RelayLane::Interactive,
        callback_origin: None,
        preview_origin: None,
    };
    head.validate().unwrap();
    for invalid in [
        "https://another-host/private",
        "//another-host/private",
        "/private#fragment",
    ] {
        head.path_and_query = invalid.into();
        assert!(head.validate().is_err());
    }
    assert!(RelayToHost::Data {
        stream_id: 1,
        sequence: 1,
        data: vec![0; RELAY_CHUNK_BYTES + 1]
    }
    .validate()
    .is_err());
    let raw = serde_json::to_vec(&RelayToHost::Data {
        stream_id: 1,
        sequence: 1,
        data: vec![0; RELAY_CHUNK_BYTES + 4],
    })
    .unwrap();
    assert!(serde_json::from_slice::<RelayToHost>(&raw).is_err());
}

#[test]
fn delegated_identity_excludes_credentials_and_always_restores_remote_provenance() {
    let mut actor = talos_auth::Actor::regular("owner")
        .with_access_token("never-forward-token")
        .with_auth_disabled(true);
    actor.selected_computer = Some("not-forwarded".into());
    let encoded = serde_json::to_string(&RelayRequestIdentity(actor)).unwrap();
    assert!(!encoded.contains("never-forward-token"));
    assert!(!encoded.contains("auth_disabled"));
    assert!(!encoded.contains("request_origin"));
    let decoded: RelayRequestIdentity = serde_json::from_str(&encoded).unwrap();
    assert!(decoded.0.selected_computer.is_none());
    assert!(decoded.0.access_token.is_none());
    assert!(!decoded.0.auth_disabled);
    assert_eq!(
        decoded.0.request_origin,
        talos_auth::ProductRequestOrigin::RemoteProduct
    );
    assert!(serde_json::from_str::<RelayRequestIdentity>(r#"{"userId":"owner","username":null,"role":"user","userType":"free","requestOrigin":"LocalProduct"}"#).is_err());
}

#[test]
fn media_open_and_ready_round_trip_and_validate_bounds() {
    let open = RelayMediaOpen {
        stream_id: 7,
        identity: RelayRequestIdentity(talos_auth::Actor::regular("owner")),
        media_stream_id: "desktop-stream-1".into(),
        ticket: "one-time-ticket".into(),
        kind: RelayMediaKind::Desktop,
    };
    let encoded = serde_json::to_vec(&RelayToHost::MediaOpen { open }).unwrap();
    let decoded: RelayToHost = serde_json::from_slice(&encoded).unwrap();
    decoded.validate().unwrap();
    let RelayToHost::MediaOpen { open } = decoded else {
        panic!("expected MediaOpen");
    };
    assert_eq!(open.stream_id, 7);
    assert_eq!(open.media_stream_id, "desktop-stream-1");
    assert_eq!(open.ticket, "one-time-ticket");
    assert_eq!(open.kind, RelayMediaKind::Desktop);

    let ready = HostToRelay::MediaReady { stream_id: 7 };
    let ready_decoded: HostToRelay =
        serde_json::from_slice(&serde_json::to_vec(&ready).unwrap()).unwrap();
    ready_decoded.validate().unwrap();
    assert!(HostToRelay::MediaReady { stream_id: 0 }.validate().is_err());

    let mut bad = open;
    bad.ticket.clear();
    assert!(bad.validate().is_err());
}

#[test]
fn legacy_v1_hello_and_ready_wire_envelopes_round_trip_and_negotiate() {
    let legacy_hello = r#"{"type":"hello","data":{"version":1,"host_id":"legacy-host","auth":{"nodeId":"node-1","token":"secret-token"}}}"#;
    let decoded: HostToRelay = serde_json::from_str(legacy_hello).unwrap();
    decoded.validate().unwrap();
    let HostToRelay::Hello {
        version,
        min_version,
        supported_capabilities,
        required_capabilities,
        ..
    } = decoded
    else {
        panic!("expected Hello");
    };
    assert_eq!(version, 1);
    assert_eq!(min_version, None);
    assert!(supported_capabilities.is_empty());
    assert!(required_capabilities.is_empty());

    let negotiated = negotiate_relay_handshake(
        &RelayHandshakePolicy::default(),
        version,
        min_version,
        &supported_capabilities,
        &required_capabilities,
    )
    .unwrap();
    assert_eq!(negotiated.version, 1);
    assert!(negotiated.agreed_capabilities.is_empty());

    let ready_json = serde_json::to_string(&RelayToHost::Ready {
        version: negotiated.version,
        agreed_capabilities: negotiated.agreed_capabilities,
    })
    .unwrap();
    assert_eq!(ready_json, r#"{"type":"ready","data":{"version":1}}"#);

    let decoded_ready: RelayToHost = serde_json::from_str(&ready_json).unwrap();
    decoded_ready.validate().unwrap();
    let RelayToHost::Ready {
        version,
        agreed_capabilities,
    } = decoded_ready
    else {
        panic!("expected Ready");
    };
    let host_negotiated = validate_host_ready(
        &RelayHandshakePolicy::default(),
        version,
        &agreed_capabilities,
    )
    .unwrap();
    assert_eq!(host_negotiated.version, 1);
    assert!(host_negotiated.agreed_capabilities.is_empty());
}

#[test]
fn handshake_negotiation_rejects_disjoint_versions_and_missing_required_capabilities() {
    let server_v3 = RelayHandshakePolicy {
        min_version: 3,
        max_version: 4,
        ..Default::default()
    };
    let host_v2 = RelayHandshakePolicy::default();
    let err = negotiate_relay_handshake(
        &server_v3,
        host_v2.max_version,
        Some(host_v2.min_version),
        &host_v2.supported_capabilities,
        &host_v2.required_capabilities,
    )
    .unwrap_err();
    assert!(err.is_code(ErrorCode::InvalidRequest));
    assert!(err
        .to_api_error()
        .message
        .contains("Unsupported relay protocol version"));

    let mut host_requires = RelayHandshakePolicy::default();
    host_requires
        .required_capabilities
        .insert(RelayCapability::ResponseRouteRegistration);
    let err = negotiate_relay_handshake(
        &RelayHandshakePolicy::v1(),
        host_requires.max_version,
        Some(host_requires.min_version),
        &host_requires.supported_capabilities,
        &host_requires.required_capabilities,
    )
    .unwrap_err();
    assert!(err.is_code(ErrorCode::InvalidRequest));
    assert!(err
        .to_api_error()
        .message
        .contains("missing required host capabilities"));
}

#[test]
fn route_registration_redacts_digests_and_validates_fields() {
    let grant = talos_types::DesktopViewGrant {
        ticket: "raw-secret-ticket".into(),
        stream_id: "stream-1".into(),
        viewer_id: "viewer-1".into(),
        generation: "gen-1".into(),
        input_mode: talos_types::BrowserInputMode::Control,
        controller_id: Some("viewer-1".into()),
        input_epoch: Some(1),
        expires_at: 1_900_000_000,
    };
    let reg = RelayRouteRegistration::from_desktop_grant(&grant).unwrap();
    reg.validate().unwrap();
    let debug = format!("{reg:?}");
    assert!(!debug.contains("raw-secret-ticket"));
    assert!(debug.contains("<redacted>"));

    let req_head_json = serde_json::to_string(&RelayToHost::RequestHead {
        head: RelayRequestHead {
            stream_id: 1,
            identity: RelayRequestIdentity(talos_auth::Actor::regular("owner")),
            method: "GET".into(),
            path_and_query: "/v1/files".into(),
            headers: vec![],
            lane: RelayLane::Interactive,
            callback_origin: None,
            preview_origin: None,
        },
    })
    .unwrap();
    assert!(req_head_json.contains(r#""type":"requestHead""#));
    let resp_head_json = serde_json::to_string(&HostToRelay::ResponseHead {
        head: RelayResponseHead {
            stream_id: 1,
            status: 200,
            headers: vec![],
            route_registration: Some(reg),
        },
    })
    .unwrap();
    assert!(resp_head_json.contains(r#""type":"responseHead""#));

    let bad = RelayRouteRegistration::McpOAuthCallback {
        state_digest: "not-hex".into(),
        expires_at: 1_900_000_000,
    };
    assert!(bad.validate().is_err());
}
