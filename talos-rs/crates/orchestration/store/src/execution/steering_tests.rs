use super::*;
use crate::execution::test_fixtures::{checkpoint, command, event, session};
use crate::execution::tests::admitted_store;
use talos_agent_api::{AgentEventPayload, AgentTurnRef};

fn withdrawal(id: &str, key: &str) -> WithdrawTurnInputRequest {
    WithdrawTurnInputRequest {
        identity: AgentTurnRef::new("session", "turn"),
        message_id: id.to_owned(),
        client_request_id: key.to_owned(),
    }
}

#[tokio::test]
async fn steering_withdrawal_and_dispatch_are_ordered_and_replayable() {
    let (_dir, store) = admitted_store().await;
    let scope = session();
    let turns = ["turn".to_owned()];
    let mut inputs = vec![];
    for (seq, id) in [(2, "a"), (3, "b")] {
        let mut cmd = command();
        let AgentExecutionCommand::Input { params } = &mut cmd else {
            unreachable!()
        };
        params.input.message_id = id.into();
        let message = params.input.clone();
        inputs.push(message.clone());
        store
            .admit(
                &scope,
                &cmd,
                vec![event(seq, AgentEventPayload::SteeringSubmitted(message))],
                &checkpoint(seq),
            )
            .await
            .unwrap();
    }
    let pending = |through| store.pending_steering(&scope, &turns, through);
    assert_eq!(pending(i64::MAX).await.unwrap(), inputs);
    let mut other = scope.clone();
    other.workspace.user_id = "other".into();
    assert!(store
        .withdraw_turn_input(&other, withdrawal("a", "one"))
        .await
        .is_err());
    assert!(store
        .withdraw_turn_input(&scope, withdrawal("message", "one"))
        .await
        .is_err());
    let mut gateway = scope.clone();
    gateway.workspace.root.clear();
    let (receipt, notice) = store
        .withdraw_turn_input(&gateway, withdrawal("a", "one"))
        .await
        .unwrap();
    assert_eq!(receipt.outcome, Outcome::Withdrawn);
    assert_eq!(notice.unwrap().event_seq, receipt.revision);
    assert_eq!(pending(receipt.revision - 1).await.unwrap(), inputs);
    assert_eq!(pending(receipt.revision).await.unwrap(), &inputs[1..]);
    let (replay, notice) = store
        .withdraw_turn_input(&scope, withdrawal("a", "one"))
        .await
        .unwrap();
    assert!(notice.is_none());
    assert_eq!(replay, receipt);
    assert!(store
        .withdraw_turn_input(&scope, withdrawal("b", "one"))
        .await
        .unwrap_err()
        .is_code(ErrorCode::IdempotencyConflict));
    assert_eq!(
        store
            .withdraw_turn_input(&scope, withdrawal("a", "two"))
            .await
            .unwrap()
            .0
            .outcome,
        Outcome::AlreadyWithdrawn
    );
    let completed = |i: usize| event(4, AgentEventPayload::MessageCompleted(inputs[i].clone()));
    assert!(!store
        .dispatch_steering(&scope, vec![completed(0)], &checkpoint(4))
        .await
        .unwrap());
    assert!(store
        .dispatch_steering(&scope, vec![completed(1)], &checkpoint(4))
        .await
        .unwrap());
    assert!(pending(i64::MAX).await.unwrap().is_empty());
    let (late, notice) = store
        .withdraw_turn_input(&scope, withdrawal("b", "three"))
        .await
        .unwrap();
    assert!(notice.is_none());
    assert_eq!(late.outcome, Outcome::AlreadyDelivered);

    crate::execution::tests::finish_turn(&store, &scope, "turn", 5).await;
    let child = AgentSessionContext {
        session_id: "fork".into(),
        ..scope.clone()
    };
    let crate::SessionFork::Prepared(fork) = store
        .prepare_session_fork(&scope, &child, "turn")
        .await
        .unwrap()
    else {
        panic!("expected a new fork");
    };
    fork.commit().await.unwrap();
    store.retire(&scope).await.unwrap();
    assert!(store
        .withdraw_turn_input(&gateway, withdrawal("a", "one"))
        .await
        .is_err());
    assert!(store
        .pending_steering(&child, &turns, i64::MAX)
        .await
        .unwrap()
        .is_empty());
    let (outcome, _) = store
        .withdraw_turn_input(
            &child,
            WithdrawTurnInputRequest {
                identity: AgentTurnRef::new("fork", "turn"),
                ..withdrawal("a", "one")
            },
        )
        .await
        .unwrap();
    assert_eq!(outcome.outcome, Outcome::AlreadyWithdrawn);
}
