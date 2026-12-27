use super::*;
use tokio::sync::mpsc;

fn update() -> Incoming {
    Incoming::Update(Box::new(
        serde_json::from_str(r#"{"sessionUpdate":"usage_update","used":1,"size":100}"#).unwrap(),
    ))
}

#[tokio::test]
async fn missing_ack_is_a_noop_and_late_ack_drains_synchronously() {
    let mut prompt = Prompt::default();
    tokio::time::timeout(std::time::Duration::from_secs(1), prompt.acknowledge())
        .await
        .unwrap()
        .unwrap();
    let (tx, ack) = oneshot::channel();
    let (_updates, mut rx) = mpsc::channel(1);
    prompt.state = PromptState::V2(V2Prompt {
        receipt: Receipt::Initial(ack),
        terminal: Some(schema::IdleStateUpdate::new()),
        require_echo: true,
        echoes: BTreeSet::new(),
    });
    prompt.abandon();
    assert!(prompt.try_next_from(&mut rx).is_none());
    assert!(prompt.check_steering().is_err());
    tx.send(Ok(schema::PromptResponse::new(schema::MessageId::new(
        "late",
    ))))
    .unwrap();
    assert!(matches!(
        prompt.try_next_from(&mut rx),
        Some(Ok(Event::Acknowledged))
    ));
    assert!(matches!(
        prompt.try_next_from(&mut rx),
        Some(Ok(Event::Completed(_)))
    ));
    assert!(prompt.is_idle());
}

#[test]
fn only_a_matching_steering_echo_supersedes_idle() {
    for steering in [false, true] {
        let mut v2 = V2Prompt {
            receipt: Receipt::Accepted {
                awaiting_echo: Some(ExpectedEcho {
                    id: "new".into(),
                    steering,
                }),
            },
            terminal: Some(schema::IdleStateUpdate::new()),
            require_echo: true,
            echoes: BTreeSet::new(),
        };
        v2.echo("old".into());
        assert!(v2.terminal.is_some());
        v2.echo("new".into());
        assert_eq!(v2.terminal.is_none(), steering);
        v2.terminal = Some(schema::IdleStateUpdate::new());
        v2.echo("new".into());
        assert!(v2.terminal.is_some());
    }
}

#[tokio::test]
async fn overflow_preserves_every_admitted_reply() {
    use super::super::routing::{register, reserve_reply, route, Routes};
    let routes = Routes::default();
    let id = schema::SessionId::new("concurrent");
    let (mut rx, _, _guard) = register(&routes, &id, vec![], None, None).unwrap();
    let first = reserve_reply(&routes, &id).unwrap();
    let second = reserve_reply(&routes, &id).unwrap();
    let mut prompt = Prompt {
        state: PromptState::V1(V1Prompt {
            outstanding: 2,
            terminal: None,
        }),
        ..Default::default()
    };
    for _ in 0..rx.max_capacity() {
        route(&routes, &id, update()).await.unwrap();
    }
    assert!(reserve_reply(&routes, &id).is_err());
    for reply in [first, second] {
        let idle = schema::IdleStateUpdate::new();
        reply.send(Incoming::V1End(Box::new(Ok(idle))));
    }
    rx.close();
    while let Ok(Event::Update(_)) = prompt.next_from(&mut rx).await {}
    assert!(matches!(
        prompt.state,
        PromptState::V1(V1Prompt { outstanding: 2, .. })
    ));
    prompt.abandon();
    assert!(matches!(
        prompt.next_from(&mut rx).await,
        Ok(Event::Completed(_))
    ));
    assert!(prompt.is_idle());
}

#[tokio::test]
async fn only_the_last_reply_closes_steering() {
    let (tx, mut rx) = mpsc::channel(3);
    let mut prompt = Prompt {
        state: PromptState::V1(V1Prompt {
            outstanding: 2,
            terminal: None,
        }),
        ..Default::default()
    };
    for reason in [schema::StopReason::Cancelled, schema::StopReason::EndTurn] {
        tx.try_send(Incoming::V1End(Box::new(Ok(schema::IdleStateUpdate::new(
        )
        .stop_reason(reason)))))
            .unwrap();
        if matches!(
            prompt.state,
            PromptState::V1(V1Prompt { outstanding: 2, .. })
        ) {
            tx.try_send(update()).unwrap();
            assert!(matches!(
                prompt.next_from(&mut rx).await,
                Ok(Event::Update(_))
            ));
            prompt.check_steering().unwrap();
        }
    }
    let Ok(Event::Completed(idle)) = prompt.next_from(&mut rx).await else {
        panic!("expected completion")
    };
    assert_eq!(idle.stop_reason, Some(schema::StopReason::Cancelled));
    assert!(prompt.check_steering().is_err());
    assert!(prompt.is_idle());
}

#[tokio::test]
async fn unrelated_updates_do_not_block_steering() {
    let (tx, mut rx) = mpsc::channel(2);
    let mut prompt = Prompt {
        state: PromptState::V2(V2Prompt {
            receipt: Receipt::Accepted {
                awaiting_echo: None,
            },
            terminal: None,
            require_echo: true,
            echoes: BTreeSet::new(),
        }),
        ..Default::default()
    };
    tx.try_send(update()).unwrap();
    tx.try_send(update()).unwrap();
    assert!(matches!(
        prompt.next_from(&mut rx).await,
        Ok(Event::Update(_))
    ));
    prompt.check_steering().unwrap();
}
