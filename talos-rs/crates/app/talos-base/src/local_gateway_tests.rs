use super::*;
use std::time::Duration;
use tokio::time::timeout;

#[tokio::test]
async fn draining_unpublishes_before_an_admitted_request_finishes() {
    let home = tempfile::tempdir().unwrap();
    let drain = CancellationToken::new();
    let started = CancellationToken::new();
    let release = CancellationToken::new();
    let router = axum::Router::new().route(
        "/v1/app/request",
        axum::routing::post({
            let started = started.clone();
            let release = release.clone();
            move || async move {
                started.cancel();
                release.cancelled().await;
                "finished"
            }
        }),
    );
    let (_, listener) = listen(
        home.path(),
        false,
        router,
        drain.clone(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    let record = std::fs::read_dir(home.path().join("run/gateways"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "json"))
        .unwrap();
    let endpoint: serde_json::Value = talos_fs::read_json(&record).unwrap();
    let ca = reqwest::Certificate::from_pem(endpoint["certificate"].as_str().unwrap().as_bytes())
        .unwrap();
    let url = format!("https://127.0.0.1:{}/v1/app/request", endpoint["port"]);
    let client = reqwest::Client::builder()
        .no_proxy()
        .use_rustls_tls()
        .tls_built_in_root_certs(false)
        .add_root_certificate(ca)
        .build()
        .unwrap();
    let pending = tokio::spawn(client.post(&url).send());
    timeout(Duration::from_secs(10), async {
        started.cancelled().await;
        drain.cancel();
        while record.exists() {
            tokio::task::yield_now().await;
        }
        assert!(!record.with_extension("lock").exists());
        assert!(client.post(&url).send().await.is_err());
        release.cancel();
        let response = pending.await.unwrap().unwrap();
        assert_eq!(response.text().await.unwrap(), "finished");
        listener.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn local_gateway_slot_retains_server_system_token_for_host_access() {
    let slot = LocalGatewaySlot::default();
    let first = slot.system_token().await.unwrap();
    let retained = slot.system_token().await.unwrap();
    assert!(std::ptr::eq(first, retained));
    let restarted = LocalGatewaySlot::default();
    let rotated = restarted.system_token().await.unwrap();
    assert_ne!(first.expose_secret(), rotated.expose_secret());
}

#[test]
fn restricted_worktree_reparses_only_local_current_session_commands() {
    let parse = |args: &str| {
        local_worktree(
            args.split_whitespace().map(str::to_owned).collect(),
            "current",
        )
    };
    assert!(matches!(
        parse("worktree create --session current --name fix --defer --continue"),
        Ok(talos_types::GitWorktreeRequest::Defer {
            continue_task: true,
            ..
        })
    ));
    let remote = "--gateway https://example.org --token-stdin worktree status --session current";
    assert!(matches!(
        talos_cli::parse(std::iter::once("talos").chain(remote.split_whitespace())),
        Ok(talos_cli::Mode::Gateway(_))
    ));
    for args in [
        "worktree unbind --session other --defer",
        "worktree status",
        "worktree status --session current --session other",
        remote,
        "status",
    ] {
        assert!(parse(args)
            .unwrap_err()
            .is_code(talos_error::ErrorCode::PermissionDenied));
    }
}
