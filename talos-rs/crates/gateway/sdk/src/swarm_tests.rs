use super::*;
use talos_types::swarm::{BoardPageRequest, BoardReply, MAX_FRAME_BYTES};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

async fn with_reply(len: u32, bytes: &[u8]) -> TalosResult<BoardPage> {
    let (mut client, mut host) = UnixStream::pair().unwrap();
    let request = BoardRequest::Read(BoardPageRequest {
        after_seq: Some(1),
        before_seq: None,
        limit: Some(3),
    });
    let expected = serde_json::to_vec(&request).unwrap();
    let server = async {
        assert_eq!(host.read_u32().await.unwrap() as usize, expected.len());
        let mut frame = vec![0; expected.len()];
        host.read_exact(&mut frame).await.unwrap();
        assert_eq!(frame, expected);
        host.write_u32(len).await.unwrap();
        host.write_all(bytes).await.unwrap();
        host.shutdown().await.unwrap();
    };
    let ((), response) = tokio::join!(server, exchange(&mut client, request));
    response
}

#[tokio::test]
async fn role_channel_preserves_receipts_and_denials() {
    let reply = serde_json::to_vec(&BoardReply::Success(BoardPage {
        posts: Vec::new(),
        latest_seq: 42,
        has_more: false,
    }))
    .unwrap();
    assert_eq!(
        with_reply(reply.len() as u32, &reply)
            .await
            .unwrap()
            .latest_seq,
        42
    );
    let denial = serde_json::to_vec(&BoardReply::Error(talos_error::ApiError::new(
        ErrorCode::PermissionDenied,
    )))
    .unwrap();
    assert!(with_reply(denial.len() as u32, &denial)
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
}

#[tokio::test]
async fn role_channel_rejects_oversized_empty_truncated_and_invalid_replies() {
    for (len, payload) in [
        (0, &b""[..]),
        (MAX_FRAME_BYTES as u32 + 1, b""),
        (4, b"{}"),
        (6, b"secret"),
    ] {
        let error = with_reply(len, payload).await.unwrap_err();
        assert!(error.is_code(ErrorCode::ServiceUnavailable));
        assert!(!error.to_api_error().message.contains("secret"));
    }
}

#[test]
fn role_client_rejects_missing_socket_and_mixed_credentials() {
    let socket = (ROLE_SOCKET_ENV, "/private/board");
    for fields in [
        vec![],
        vec![(ROLE_SOCKET_ENV, "")],
        vec![(ROLE_SOCKET_ENV, "relative")],
        vec![socket, ("TALOS_SYSTEM_TOKEN", "token")],
        vec![socket, ("TALOS_GATEWAY_URL", "https://example.org")],
    ] {
        let client = SwarmBoardClient::from_lookup(|name| {
            fields
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).into())
        });
        assert!(matches!(client, Err(error) if error.is_code(ErrorCode::PermissionDenied)));
    }
}
