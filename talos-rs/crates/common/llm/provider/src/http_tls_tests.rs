use super::{ProviderHttpClients, TlsVerification};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

#[tokio::test]
async fn untrusted_certificate_requires_explicit_opt_in_for_both_response_modes() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let certificate = rcgen::generate_simple_self_signed(vec!["other.invalid".into()]).unwrap();
    let server_config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            vec![certificate.cert.der().clone()],
            certificate.signing_key.into(),
        )
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(server_config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("https://{}/", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        for _ in 0..4 {
            let (socket, _) = listener.accept().await.unwrap();
            if let Ok(mut stream) = acceptor.accept(socket).await {
                let mut request = [0; 1024];
                assert_ne!(stream.read(&mut request).await.unwrap(), 0);
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK",
                    )
                    .await
                    .unwrap();
            }
        }
    });
    let verified = ProviderHttpClients::new(
        || reqwest::Client::builder().no_proxy(),
        None,
        TlsVerification::Verify,
    )
    .unwrap();
    let unverified = ProviderHttpClients::new(
        || reqwest::Client::builder().no_proxy(),
        None,
        TlsVerification::Insecure {
            provider: "fixture",
        },
    )
    .unwrap();
    for (secure, insecure) in [
        (&verified.response, &unverified.response),
        (&verified.stream, &unverified.stream),
    ] {
        assert!(secure.get(&url).send().await.is_err());
        assert_eq!(
            insecure
                .get(&url)
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap(),
            "OK"
        );
    }
    server.await.unwrap();
}
