use super::*;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[derive(Clone, Default)]
struct Issuer {
    calls: Arc<AtomicUsize>,
    claims: Arc<Mutex<(crate::UserRole, crate::UserType)>>,
    blocked: Arc<AtomicBool>,
    revoked: Arc<AtomicBool>,
    fail_next: Arc<AtomicBool>,
    entered: Arc<tokio::sync::Notify>,
    resume: Arc<tokio::sync::Notify>,
}

async fn issuer() -> (Arc<AuthContexts>, TalosCloudClient, Issuer, JoinHandle<()>) {
    use axum::{extract::State, response::IntoResponse, routing::post, Json, Router};
    let issuer = Issuer::default();
    let app = Router::new().route("/v1/auth/introspect", post(|State(issuer): State<Issuer>| async move {
        issuer.calls.fetch_add(1, Ordering::SeqCst);
        let resumed = issuer.resume.notified();
        if issuer.blocked.load(Ordering::SeqCst) {
            issuer.entered.notify_one();
            resumed.await;
        }
        if issuer.fail_next.swap(false, Ordering::SeqCst) { return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response(); }
        let (role, user_type) = *issuer.claims.lock().unwrap();
        Json(serde_json::json!({"active": !issuer.revoked.load(Ordering::SeqCst),
            "user":{"user_id":"account-a","username":"test","email":"test@example.invalid","role":role,"type":user_type,"status":"active"},
            "capabilities":{"is_admin":false,"role":"user","scopes":[]},
            "entitlement":{"can_use":true,"plan":"free","reason":null},"expires_at_ms":null})).into_response()
    })).with_state(issuer.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = TalosCloudClient::new(format!("http://{}", listener.local_addr().unwrap()));
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (Arc::new(AuthContexts::default()), client, issuer, task)
}

#[tokio::test]
async fn full_cache_reclaims_idle_contexts_but_preserves_retained_and_recent_users() {
    let (service, client, issuer, server) = issuer().await;
    let oldest_token = format!("token-{}", MAX_CONTEXTS - 1);
    for index in 0..MAX_CONTEXTS {
        service
            .verify(&client, &format!("token-{index}"))
            .await
            .unwrap();
    }
    let lease = service.retain("token-0").unwrap();
    assert_eq!(
        service
            .verify(&client, "new-token")
            .await
            .unwrap_err()
            .error_code(),
        ErrorCode::ServiceUnavailable
    );
    let old_task = {
        let contexts = service.sessions.lock().unwrap();
        for context in contexts.values() {
            *context.last_used.lock().unwrap() = Instant::now() - VALIDITY;
        }
        // The retained connection is oldest; a more recent local request also
        // keeps its context while another unused credential is reclaimed.
        *contexts[&fingerprint("token-0")].last_used.lock().unwrap() -= Duration::from_secs(1);
        *contexts[&fingerprint(&oldest_token)]
            .last_used
            .lock()
            .unwrap() -= Duration::from_millis(1);
        let task = contexts[&fingerprint(&oldest_token)]
            .task
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .abort_handle();
        task
    };
    service.identity("token-1").unwrap();
    assert_eq!(
        service.verify(&client, "new-token").await.unwrap().user_id,
        "account-a"
    );
    assert_eq!(service.identity("token-0").unwrap().user_id, "account-a");
    assert!(service.identity("token-1").is_ok());
    assert!(service.identity(&oldest_token).is_err());
    assert_eq!(issuer.calls.load(Ordering::SeqCst), MAX_CONTEXTS + 1);
    tokio::time::timeout(Duration::from_secs(1), async {
        while !old_task.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    drop(lease);
    service.shutdown().await;
    server.abort();
}

#[tokio::test]
async fn local_context_is_network_free_during_shared_refresh_and_rejects_revocation() {
    let (service, client, issuer, server) = issuer().await;
    assert_eq!(
        service.identity("unknown").unwrap_err().error_code(),
        ErrorCode::Unauthenticated
    );
    let (first, concurrent) = tokio::join!(
        service.verify(&client, "token"),
        service.verify(&client, "token")
    );
    assert_eq!(first.unwrap(), concurrent.unwrap());
    assert_eq!(issuer.calls.load(Ordering::SeqCst), 1);
    issuer.blocked.store(true, Ordering::SeqCst);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(70)).await;
    // Resume the clock before waiting for actual network I/O.
    tokio::time::resume();
    tokio::time::timeout(Duration::from_secs(1), issuer.entered.notified())
        .await
        .unwrap();
    for _ in 0..100 {
        assert_eq!(service.identity("token").unwrap().user_id, "account-a");
    }
    assert_eq!(issuer.calls.load(Ordering::SeqCst), 2);
    issuer.revoked.store(true, Ordering::SeqCst);
    issuer.blocked.store(false, Ordering::SeqCst);
    let context = service
        .sessions
        .lock()
        .unwrap()
        .get(&fingerprint("token"))
        .unwrap()
        .clone();
    let mut changes = context.state.subscribe();
    issuer.resume.notify_waiters();
    tokio::time::timeout(Duration::from_secs(1), changes.changed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        service.identity("token").unwrap_err().error_code(),
        ErrorCode::Unauthenticated
    );
    server.abort();
}

#[tokio::test]
async fn logout_invalidates_inflight_admission_and_cancellation_allows_retry() {
    let (service, client, issuer, server) = issuer().await;
    issuer.blocked.store(true, Ordering::SeqCst);
    let admission = {
        let service = service.clone();
        let client = client.clone();
        tokio::spawn(async move { service.verify(&client, "token").await })
    };
    tokio::time::timeout(Duration::from_secs(1), issuer.entered.notified())
        .await
        .unwrap();
    service.invalidate("token");
    issuer.blocked.store(false, Ordering::SeqCst);
    issuer.resume.notify_waiters();
    assert_eq!(
        admission.await.unwrap().unwrap_err().error_code(),
        ErrorCode::Unauthenticated
    );
    assert!(service.identity("token").is_err());
    issuer.blocked.store(true, Ordering::SeqCst);
    let cancelled = {
        let service = service.clone();
        let client = client.clone();
        tokio::spawn(async move { service.verify(&client, "token").await })
    };
    tokio::time::timeout(Duration::from_secs(1), issuer.entered.notified())
        .await
        .unwrap();
    cancelled.abort();
    let _ = cancelled.await;
    issuer.blocked.store(false, Ordering::SeqCst);
    issuer.resume.notify_waiters();
    assert_eq!(
        service.verify(&client, "token").await.unwrap().user_id,
        "account-a"
    );
    server.abort();
}

#[tokio::test]
async fn hard_deadline_and_token_expiry_fail_locally_without_network_fallback() {
    let (service, client, issuer, server) = issuer().await;
    service.verify(&client, "token").await.unwrap();
    let context = service
        .sessions
        .lock()
        .unwrap()
        .get(&fingerprint("token"))
        .unwrap()
        .clone();
    let mut snapshot = context.state.borrow().clone().unwrap();
    snapshot.verified_at = Instant::now() - VALIDITY;
    let _ = context.state.send_replace(Ok(snapshot.clone()));
    assert_eq!(
        service.identity("token").unwrap_err().error_code(),
        ErrorCode::ServiceUnavailable
    );
    snapshot.verified_at = Instant::now();
    snapshot.expires_at_ms = Some(CloudSessionCache::now_ms() - 1);
    let _ = context.state.send_replace(Ok(snapshot));
    assert_eq!(
        service.identity("token").unwrap_err().error_code(),
        ErrorCode::Unauthenticated
    );
    assert_eq!(issuer.calls.load(Ordering::SeqCst), 1);
    // Pruning must stop maintenance even while an external owner retains Context.
    service.verify(&client, "other-token").await.unwrap();
    assert!(context.task.lock().unwrap().is_none());
    let other = service.sessions.lock().unwrap()[&fingerprint("other-token")].clone();
    service.invalidate("other-token");
    assert!(other.task.lock().unwrap().is_none());
    server.abort();
}

#[tokio::test]
async fn shutdown_joins_held_refresh_and_prevents_restart() {
    let (service, client, issuer, server) = issuer().await;
    service.verify(&client, "token").await.unwrap();
    issuer.blocked.store(true, Ordering::SeqCst);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(70)).await;
    tokio::time::resume();
    tokio::time::timeout(Duration::from_secs(1), issuer.entered.notified())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(1), service.shutdown())
        .await
        .unwrap();
    assert!(service.tasks.is_empty());
    assert!(service.identity("token").is_err());
    assert!(service.verify(&client, "new-token").await.is_err());
    assert_eq!(issuer.calls.load(Ordering::SeqCst), 2);
    issuer.blocked.store(false, Ordering::SeqCst);
    issuer.resume.notify_waiters();
    server.abort();
}

#[tokio::test]
async fn transient_outage_preserves_classification_and_recovers_after_the_proof_deadline() {
    let (service, client, issuer, server) = issuer().await;
    let token = "test-token-a";
    service.verify(&client, token).await.unwrap();
    let context = service
        .sessions
        .lock()
        .unwrap()
        .get(&fingerprint(token))
        .unwrap()
        .clone();
    let original = context.state.borrow().as_ref().unwrap().verified_at;
    let mut changes = context.state.subscribe();
    issuer.fail_next.store(true, Ordering::SeqCst);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(70)).await;
    tokio::time::resume();
    tokio::time::timeout(Duration::from_secs(3), changes.changed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(issuer.calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        context.state.borrow().as_ref().unwrap().verified_at,
        original
    );
    issuer.blocked.store(true, Ordering::SeqCst);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(70)).await;
    tokio::time::resume();
    tokio::time::timeout(Duration::from_secs(3), issuer.entered.notified())
        .await
        .unwrap();
    assert!(Instant::now() >= original + VALIDITY);
    assert_eq!(
        service
            .verify(&client, token)
            .await
            .unwrap_err()
            .error_code(),
        ErrorCode::ServiceUnavailable
    );
    issuer.blocked.store(false, Ordering::SeqCst);
    service.verify(&client, "other-token").await.unwrap();
    assert_eq!(
        service.identity(token).unwrap_err().error_code(),
        ErrorCode::ServiceUnavailable
    );
    // An unrelated admission must not stop the original refresh. Only a fresh
    // Cloud proof may restore access, including when no caller retries verify.
    issuer.resume.notify_waiters();
    tokio::time::timeout(Duration::from_secs(3), changes.changed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(issuer.calls.load(Ordering::SeqCst), 4);
    assert!(context.state.borrow().as_ref().unwrap().verified_at > original);
    assert!(service.identity(token).is_ok());
    service.shutdown().await;
    server.abort();
}

#[tokio::test]
async fn admin_access_uses_cloud_role_and_expires_with_its_proof() {
    use crate::{UserRole, UserType};
    let (contexts, client, issuer, server) = issuer().await;
    for (role, user_type, expected) in [
        (UserRole::User, UserType::Free, false),
        (UserRole::User, UserType::Plus, false),
        (UserRole::User, UserType::Pro, false),
        (UserRole::User, UserType::Max, false),
        (UserRole::Admin, UserType::Free, true),
    ] {
        *issuer.claims.lock().unwrap() = (role, user_type);
        let identity = contexts.verify(&client, "token").await.unwrap();
        assert_eq!((identity.role, identity.user_type), (role, user_type));
        let _ = expected;
        if expected {
            let context = contexts.sessions.lock().unwrap()[&fingerprint("token")].clone();
            context.state.send_modify(|state| {
                state.as_mut().unwrap().verified_at = Instant::now() - VALIDITY;
            });
            assert!(contexts.identity("token").is_err());
        }
        contexts.invalidate("token");
        assert!(contexts.identity("token").is_err());
    }
    contexts.shutdown().await;
    server.abort();
}

#[tokio::test]
async fn cloud_refresh_removes_admin_access_after_account_downgrade() {
    use crate::{UserRole, UserType};
    let (contexts, client, issuer, server) = issuer().await;
    *issuer.claims.lock().unwrap() = (UserRole::Admin, UserType::Free);
    contexts.verify(&client, "token").await.unwrap();
    let context = contexts.sessions.lock().unwrap()[&fingerprint("token")].clone();
    let mut changes = context.state.subscribe();
    *issuer.claims.lock().unwrap() = (UserRole::User, UserType::Free);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(70)).await;
    tokio::time::resume();
    tokio::time::timeout(Duration::from_secs(1), changes.changed())
        .await
        .unwrap()
        .unwrap();
    let identity = contexts.identity("token").unwrap();
    assert_eq!(identity.role, UserRole::User);
    contexts.shutdown().await;
    server.abort();
}

#[tokio::test]
async fn hosted_ttl_refreshes_the_shared_proof_before_expiry() {
    let (_, client, issuer, server) = issuer().await;
    let service = AuthContexts::with_ttl(20);
    let first = service.verify(&client, "hosted").await.unwrap();
    assert_eq!(service.verify(&client, "hosted").await.unwrap(), first);
    assert_eq!(issuer.calls.load(Ordering::SeqCst), 1);
    issuer.blocked.store(true, Ordering::SeqCst);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(11)).await;
    tokio::time::resume();
    tokio::time::timeout(Duration::from_secs(2), issuer.entered.notified())
        .await
        .unwrap();
    assert_eq!(service.identity("hosted").unwrap(), first);
    assert_eq!(issuer.calls.load(Ordering::SeqCst), 2);
    service.shutdown().await;
    server.abort();
}
