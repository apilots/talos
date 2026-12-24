use std::sync::atomic::Ordering;

use talos_agent_api::{AgentMessageBlockContent, AgentTurnRef};

use super::{context, user_message, FakeProvider, TEST_AGENT_ID};
use talos_agent::{
    AgentHarness, AgentInputParams, AgentInterruptParams, AgentProgressEventReceiver,
    AgentRunExecution, AgentRunParams, AgentRunSettlementReceiver,
};

pub fn run_params(identity: AgentTurnRef, message_id: &str) -> AgentRunParams {
    AgentRunParams {
        session_input: None,
        subagent_limit: None,
        command: None,
        automation_origin: None,
        context: context(identity.clone()),
        input: user_message(&identity, message_id),
        intent: agent_protocol::AgentRunIntent::Start,
    }
}

pub fn input_params(identity: &AgentTurnRef, message_id: &str) -> AgentInputParams {
    AgentInputParams {
        session_input: None,
        command: None,
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: Some(TEST_AGENT_ID.into()),
        identity: identity.clone(),
        input: user_message(identity, message_id),
    }
}

pub fn interrupt_params(identity: AgentTurnRef) -> AgentInterruptParams {
    AgentInterruptParams {
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: Some(TEST_AGENT_ID.into()),
        identity,
    }
}

async fn commit(
    run: AgentRunExecution,
) -> (AgentProgressEventReceiver, AgentRunSettlementReceiver) {
    run.admission
        .permit
        .consume()
        .await
        .expect("start Provider");
    (run.events, run.settlement)
}

#[cfg(test)]
impl super::super::DefaultAgentHarness<FakeProvider> {
    /// Exercise the direct Harness path, including cases that never enter a Provider.
    pub async fn begin_turn(
        &self,
        identity: AgentTurnRef,
    ) -> (AgentProgressEventReceiver, AgentRunSettlementReceiver) {
        let run = self
            .start(run_params(identity, "message-1"))
            .await
            .expect("admit run");
        commit(run).await
    }
}

/// Drive the same admission boundary over the library, TLS and reverse Connect.
pub async fn start_live(
    client: &dyn AgentHarness,
    provider: &FakeProvider,
    params: AgentRunParams,
) -> (AgentProgressEventReceiver, AgentRunSettlementReceiver) {
    let run = client.start(params).await.expect("admit run");
    assert!(!provider.started.load(Ordering::Acquire));
    let streams = commit(run).await;
    provider.wait_started().await;
    streams
}

pub async fn deliver_input(
    client: &dyn AgentHarness,
    provider: &FakeProvider,
    params: AgentInputParams,
) {
    let input = client.submit_input(params).await.expect("admit input");
    assert!(!provider.input_received.load(Ordering::Acquire));
    input
        .permit
        .consume()
        .await
        .expect("commit input admission");
}

pub fn response_params(
    identity: AgentTurnRef,
    message_id: &str,
    action_id: &str,
) -> AgentRunParams {
    let mut params = run_params(identity, message_id);
    params.intent = agent_protocol::AgentRunIntent::RespondUserAction;
    params
        .input
        .blocks
        .push(talos_agent_api::AgentMessageBlock {
            block_id: format!("{message_id}-response"),
            status: talos_agent_api::AgentMessageBlockStatus::Completed,
            started_at: 1,
            completed_at: Some(1),
            content: AgentMessageBlockContent::UserContent(
                talos_agent_api::AgentUserContent::UserActionResponse {
                    action_id: action_id.into(),
                    response: talos_types::UserActionResponse::Question(
                        talos_types::QuestionAnswer::FreeForm {
                            text: "Continue".into(),
                        },
                    ),
                },
            ),
        });
    params
}
