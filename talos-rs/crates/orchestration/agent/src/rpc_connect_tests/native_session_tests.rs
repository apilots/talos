use super::*;
use crate::harness::rpc_tests::native_session::{native_result, params, verify_native_management};

#[tokio::test]
async fn native_management_reverse_preserves_typed_values_and_fences_active_owner() {
    let (_directory, journal) = crate::harness::test_support::execution_store().await;
    let provider = FakeProvider::new(FakeMode::Release).with_native_management(native_result());
    let fixture = Connected::new(Arc::new(Harness::new(
        TEST_AGENT_ID.into(),
        provider.clone(),
        journal,
    )))
    .await;
    let wrong = RemoteAgentClient::from_connection(
        fixture.connection.clone(),
        TEST_AGENT_ID.into(),
        NodeAuth {
            node_id: "node-1".into(),
            token: "wrong-lease".into(),
        },
    );
    verify_native_management(&fixture.client, &provider).await;
    let calls_before = provider.native_calls.lock().unwrap().clone();
    // A wrong lease is rejected at Connect frame ingress and terminates that carrier.
    let lease_error = wrong
        .manage_native_session(params(Default::default()))
        .await
        .unwrap_err();
    assert!(
        lease_error.is_code(talos_error::ErrorCode::ServiceUnavailable),
        "{:?}",
        lease_error.to_api_error()
    );
    let worker_error = fixture.worker.await.unwrap().unwrap_err();
    assert!(
        worker_error.is_code(talos_error::ErrorCode::Unauthenticated),
        "{:?}",
        worker_error.to_api_error()
    );
    assert_eq!(*provider.native_calls.lock().unwrap(), calls_before);
    fixture.connection.close();
    fixture.stop.cancel();
    fixture.adapter.clear_registration();
    fixture.adapter.drain_disconnected().await.unwrap();
    fixture.server.await.unwrap();
}
