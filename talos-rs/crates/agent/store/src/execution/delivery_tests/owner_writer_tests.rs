use super::*;
use agent_protocol::{
    SessionQueueOwnerReconcile, SessionQueuePriorityEntry, SessionQueuePriorityUpdate,
};
use std::time::Duration;

#[derive(Debug, Clone, Copy)]
enum OwnerWrite {
    Publish,
    Reconcile,
    Release,
    Prune,
}

async fn owner_write_waits_for_writer(operation: OwnerWrite) {
    let (dir, store) = open_store().await;
    seed_primary(&store, "target", "agent-a", "seed", true).await;
    let epoch = store.claim_session_queue_owner("owner").await.unwrap();
    let live_epoch = store.claim_session_queue_owner("live").await.unwrap();
    for (owner_id, owner_epoch) in [("owner", epoch), ("live", live_epoch)] {
        store
            .publish_session_queue_priority(&SessionQueuePriorityUpdate {
                owner_id: owner_id.into(),
                owner_epoch,
                revision: 1,
                session_id: "target".into(),
                generation: 0,
                pending_user_count: 1,
                queue_held: true,
            })
            .await
            .unwrap();
    }
    let live_before = store
        .session_queue_priority_state("target", "live")
        .await
        .unwrap();
    let sibling = WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
        .await
        .unwrap();
    let mut writer = sibling.pool.begin().await.unwrap();
    sqlx::query("UPDATE session_queue_owners SET last_revision = 2 WHERE owner_id = 'owner'")
        .execute(&mut *writer)
        .await
        .unwrap();

    let pending_write = async {
        match operation {
            OwnerWrite::Publish => store
                .publish_session_queue_priority(&SessionQueuePriorityUpdate {
                    owner_id: "owner".into(),
                    owner_epoch: epoch,
                    revision: 3,
                    session_id: "target".into(),
                    generation: 0,
                    pending_user_count: 2,
                    queue_held: false,
                })
                .await
                .map(|_| ()),
            OwnerWrite::Reconcile => store
                .reconcile_session_queue_owner(&SessionQueueOwnerReconcile {
                    owner_id: "owner".into(),
                    owner_epoch: epoch,
                    revision: 3,
                    entries: vec![SessionQueuePriorityEntry {
                        session_id: "target".into(),
                        generation: 0,
                        pending_user_count: 2,
                        queue_held: false,
                    }],
                })
                .await
                .map(|_| ()),
            OwnerWrite::Release => store
                .release_session_queue_owner("owner", epoch)
                .await
                .map(|_| ()),
            OwnerWrite::Prune => store
                .prune_dead_queue_owners(&["owner".into()])
                .await
                .map(|_| ()),
        }
    };
    tokio::pin!(pending_write);
    // A deferred reader fails its write upgrade immediately. A writer reservation must wait.
    let before_commit = tokio::time::timeout(Duration::from_millis(50), &mut pending_write).await;
    assert!(
        before_commit.is_err(),
        "{operation:?} must wait for the sibling writer, got {before_commit:?}"
    );
    writer.commit().await.unwrap();
    pending_write.await.unwrap();

    assert_eq!(
        store
            .session_queue_priority_state("target", "live")
            .await
            .unwrap(),
        live_before
    );
    let state = store
        .session_queue_priority_state("target", "owner")
        .await
        .unwrap();
    match operation {
        OwnerWrite::Publish | OwnerWrite::Reconcile => {
            let state = state.unwrap();
            assert_eq!(state.pending_user_count, 2);
            assert_eq!(state.owner_revision, 3);
            assert!(!state.queue_held);
        }
        OwnerWrite::Release | OwnerWrite::Prune => assert_eq!(state, None),
    }
    assert_eq!(
        store.claim_session_queue_owner("next").await.unwrap(),
        live_epoch + 1
    );
}

#[tokio::test]
async fn publish_waits_for_writer_before_reading_owner_state() {
    owner_write_waits_for_writer(OwnerWrite::Publish).await;
}

#[tokio::test]
async fn reconcile_waits_for_writer_before_reading_owner_state() {
    owner_write_waits_for_writer(OwnerWrite::Reconcile).await;
}

#[tokio::test]
async fn release_waits_for_writer_before_reading_owner_state() {
    owner_write_waits_for_writer(OwnerWrite::Release).await;
}

#[tokio::test]
async fn prune_waits_for_writer_before_reading_owner_state() {
    owner_write_waits_for_writer(OwnerWrite::Prune).await;
}
