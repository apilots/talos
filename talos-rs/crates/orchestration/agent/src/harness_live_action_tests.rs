use super::test_support::{
    live_question, run_params, user_message, FakeMode, FakeProvider, TEST_AGENT_ID,
};
use super::*;
use crate::{AgentCapabilities, AgentInputParams, AgentInterruptParams, AgentUserActionKind};
use talos_agent_api::{
    AgentEventPayload, AgentMessage, AgentMessageBlockContent, AgentUserContent,
};
use talos_types::{QuestionAnswer, UserActionResponse, UserActionState};

pub(super) fn reply(identity: &AgentTurnRef, action_id: &str) -> AgentMessage {
    let mut message = user_message(identity, &format!("reply-{action_id}"));
    message.blocks.push(talos_agent_api::AgentMessageBlock {
        block_id: format!("response-{action_id}"),
        status: talos_agent_api::AgentMessageBlockStatus::Completed,
        started_at: 1,
        completed_at: Some(1),
        content: AgentMessageBlockContent::UserContent(AgentUserContent::UserActionResponse {
            action_id: action_id.into(),
            response: UserActionResponse::Question(QuestionAnswer::FreeForm { text: "Yes".into() }),
        }),
    });
    message
}

async fn start_live_actions() -> (
    tempfile::TempDir,
    Harness<FakeProvider>,
    crate::AgentProgressEventReceiver,
    crate::AgentRunSettlementReceiver,
    AgentTurnRef,
) {
    let (directory, journal) = super::test_support::execution_store().await;
    let provider = FakeProvider::new(FakeMode::LiveActions).with_capabilities(AgentCapabilities {
        user_actions: vec![AgentUserActionKind::Question],
        ..Default::default()
    });
    let harness = Harness::new(TEST_AGENT_ID.into(), provider, journal);
    let identity = AgentTurnRef::new("session-1", "turn-live-actions");
    let mut execution = harness
        .start(run_params(identity.clone(), "message-1"))
        .await
        .unwrap();
    execution.admission.permit.consume().await.unwrap();
    for _ in 0..3 {
        execution.events.recv().await.unwrap();
    }
    (
        directory,
        harness,
        execution.events,
        execution.settlement,
        identity,
    )
}

#[tokio::test]
async fn concurrent_live_replies_use_exact_actions_without_dynamic_text_or_continuation() {
    let (_directory, harness, mut events, settlement, identity) = start_live_actions().await;
    for action_id in ["action-2", "action-1"] {
        let admission = harness
            .submit_input(AgentInputParams {
                command: None,
                agent_id: TEST_AGENT_ID.into(),
                identity: identity.clone(),
                input: reply(&identity, action_id),
            })
            .await
            .unwrap();
        admission.permit.consume().await.unwrap();
    }
    let mut finished = Vec::new();
    while let Some(event) = events.recv().await {
        if let AgentEventPayload::MessageBlockCompleted(completed) = event.payload {
            if let AgentMessageBlockContent::UserAction(action) = completed.block.content {
                finished.push(action);
            }
        }
    }
    let settlement = settlement.recv().await.unwrap();
    assert_eq!(
        (
            finished
                .iter()
                .map(|action| (&*action.action_id, action.state))
                .collect::<Vec<_>>(),
            matches!(
                settlement,
                crate::AgentRunSettlement::Finished { result: Ok(_), .. }
            )
        ),
        (
            vec![
                ("action-2", UserActionState::Resolved),
                ("action-1", UserActionState::Resolved)
            ],
            true
        ),
    );
}

#[tokio::test]
async fn interruption_closes_every_live_action_in_canonical_history() {
    let (_directory, harness, mut events, settlement, identity) = start_live_actions().await;
    harness
        .interrupt(AgentInterruptParams {
            agent_id: TEST_AGENT_ID.into(),
            identity,
        })
        .await
        .unwrap();
    let mut actions = Vec::new();
    while let Some(event) = events.recv().await {
        if let AgentEventPayload::MessageCompleted(message) = event.payload {
            actions.extend(
                message
                    .blocks
                    .into_iter()
                    .filter_map(|block| match block.content {
                        AgentMessageBlockContent::UserAction(action) => Some(action),
                        _ => None,
                    }),
            );
        }
    }
    settlement.recv().await.unwrap();
    let expected = ["action-1", "action-2"].map(|id| {
        let mut action = live_question(id);
        action.state = UserActionState::Cancelled;
        action
    });
    assert_eq!(actions, expected);
}

#[tokio::test]
async fn live_action_replies_cannot_cross_turn_ownership() {
    let (_directory, harness, mut events, settlement, identity) = start_live_actions().await;
    let other = AgentTurnRef::new(&identity.session_id, "other-turn");
    let error = match harness
        .submit_input(AgentInputParams {
            command: None,
            agent_id: TEST_AGENT_ID.into(),
            identity: other.clone(),
            input: reply(&other, "action-1"),
        })
        .await
    {
        Ok(_) => panic!("another Turn must not own this action"),
        Err(error) => error,
    };
    harness
        .interrupt(AgentInterruptParams {
            agent_id: TEST_AGENT_ID.into(),
            identity,
        })
        .await
        .unwrap();
    while events.recv().await.is_some() {}
    settlement.recv().await.unwrap();
    assert_eq!(error.error_code(), talos_error::ErrorCode::ResourceNotFound);
}

#[tokio::test]
async fn overlapping_live_replies_wait_for_the_existing_admission() {
    use std::future::Future;
    use std::task::Poll;

    let (_directory, harness, mut events, settlement, identity) = start_live_actions().await;
    let first = harness
        .submit_input(AgentInputParams {
            command: None,
            agent_id: TEST_AGENT_ID.into(),
            identity: identity.clone(),
            input: reply(&identity, "action-1"),
        })
        .await
        .unwrap();
    let mut second = Box::pin(harness.submit_input(AgentInputParams {
        command: None,
        agent_id: TEST_AGENT_ID.into(),
        identity: identity.clone(),
        input: reply(&identity, "action-2"),
    }));
    let waits = std::future::poll_fn(|cx| Poll::Ready(second.as_mut().poll(cx).is_pending())).await;
    first.permit.consume().await.unwrap();
    assert!(
        waits,
        "another action must wait for durable admission instead of failing"
    );
    second.await.unwrap().permit.consume().await.unwrap();
    while events.recv().await.is_some() {}
    assert!(matches!(
        settlement.recv().await.unwrap(),
        crate::AgentRunSettlement::Finished { result: Ok(_), .. }
    ));
}
