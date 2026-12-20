use super::*;

#[tokio::test]
async fn legacy_title_is_available_for_worker_migration() {
    let (store, _directory) = store().await;
    store
        .storage
        .execute(
            "UPDATE sessions SET legacy_title=?,legacy_pinned=1 WHERE session_key='session-1'",
            &["Legacy title"],
        )
        .await
        .unwrap();
    let record = store
        .get_session_record("session-1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(record.title, "Legacy title");
    assert!(record.pinned);
    store.confirm_display_import(&record, 1).await.unwrap();
    assert!(
        store
            .get_session_record("session-1")
            .await
            .unwrap()
            .unwrap()
            .pinned
    );
    store.confirm_display_import(&record, 0).await.unwrap();
    let consumed = store
        .get_session_record("session-1")
        .await
        .unwrap()
        .unwrap();
    assert!(!consumed.pinned);
    assert!(!consumed.has_real_title());
}
