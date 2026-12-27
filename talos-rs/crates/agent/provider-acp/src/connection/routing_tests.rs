use super::*;

fn update() -> Incoming {
    Incoming::Update(Box::new(
        serde_json::from_str(r#"{"sessionUpdate":"usage_update","used":1,"size":100}"#).unwrap(),
    ))
}

fn assert_full(error: Error) {
    assert_eq!(error.code, Error::internal_error().code);
    assert_eq!(
        error.data,
        Some(serde_json::json!("ACP Session event queue full"))
    );
}

#[tokio::test]
async fn update_and_reply_compete_for_one_slot_without_losing_overflow_or_idle() {
    let routes = Routes::default();
    let id = schema::SessionId::new("last-slot");
    let (mut rx, _, _guard) = register(&routes, &id, vec![], None, None).unwrap();
    let permits: Vec<_> = (1..SESSION_EVENT_CAPACITY)
        .map(|_| reserve_reply(&routes, &id).unwrap())
        .collect();
    assert_eq!(rx.capacity(), CONTROL_SLOTS + 1);

    let barrier = Arc::new(std::sync::Barrier::new(2));
    let reply = tokio::task::spawn_blocking({
        let (routes, id, barrier) = (routes.clone(), id.clone(), barrier.clone());
        move || {
            barrier.wait();
            reserve_reply(&routes, &id)
        }
    });
    let event = update();
    barrier.wait();
    route(&routes, &id, event).await.unwrap();
    let reply = reply.await.unwrap();
    let update_won = reply.is_err();
    let last = match reply {
        Ok(permit) => Some(permit),
        Err(error) => {
            assert_full(error);
            None
        }
    };
    // Force overflow if the update won; otherwise it must not be duplicated.
    route(&routes, &id, update()).await.unwrap();
    assert_eq!(rx.capacity(), 1);
    assert_full(reserve_reply(&routes, &id).err().unwrap());
    let idle = schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(
        schema::IdleStateUpdate::new(),
    ));
    route(&routes, &id, Incoming::Update(Box::new(idle)))
        .await
        .unwrap();
    assert_eq!(rx.capacity(), 0);
    assert_full(reserve_reply(&routes, &id).err().unwrap());
    if update_won {
        assert!(matches!(rx.try_recv(), Ok(Incoming::Update(_))));
    }
    assert!(matches!(rx.try_recv(), Ok(Incoming::Overflow)));
    assert!(matches!(rx.try_recv(), Ok(Incoming::Update(event))
        if matches!(*event, schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(_)))));
    for permit in permits.into_iter().chain(last) {
        permit.send(Incoming::V1End(Box::new(
            Ok(schema::IdleStateUpdate::new()),
        )));
        assert!(matches!(rx.try_recv(), Ok(Incoming::V1End(_))));
    }
}

#[test]
fn closed_receiver_is_not_queue_pressure() {
    let routes = Routes::default();
    let id = schema::SessionId::new("closed");
    let (rx, _, _guard) = register(&routes, &id, vec![], None, None).unwrap();
    drop(rx);
    let error = reserve_reply(&routes, &id).err().unwrap();
    assert_eq!(error.code, Error::invalid_request().code);
    assert_eq!(
        error.data,
        Some(serde_json::json!("ACP Session event queue closed"))
    );
}
