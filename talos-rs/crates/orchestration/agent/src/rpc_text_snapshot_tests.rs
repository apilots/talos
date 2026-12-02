use super::*;

#[tokio::test]
async fn rpc_text_snapshots_preserve_empty_replacements_and_canonical_history() {
    let (_directory, journal) = crate::harness::test_support::execution_store().await;
    let harness = Arc::new(Harness::new(
        TEST_AGENT_ID.into(),
        FakeProvider::new(FakeMode::TextSnapshots),
        journal.clone(),
    ));
    let (client, _, _, _, stop, server) = server(harness).await;
    let identity = AgentTurnRef::new("session-1", "rpc-text-snapshots");
    let mut run = client
        .start(run_params(identity.clone(), "message-1"))
        .await
        .unwrap();
    run.admission.permit.consume().await.unwrap();
    let mut snapshots = Vec::new();
    while let Some(event) = run.events.recv().await {
        if let talos_agent_api::AgentEventPayload::MessageBlockDelta(delta) = event.payload {
            if let talos_agent_api::AgentMessageBlockDeltaContent::TextSnapshot(text) = delta.delta
            {
                snapshots.push(text);
            }
        }
    }
    commit_received_settlement(&client, run.settlement.recv().await.unwrap()).await;
    let checkpoint = journal.checkpoint(&identity).await.unwrap().unwrap();
    let answer = checkpoint
        .messages
        .iter()
        .flat_map(|message| &message.blocks)
        .find_map(|block| match &block.content {
            talos_agent_api::AgentMessageBlockContent::AssistantText(answer) => {
                Some(answer.text.clone())
            }
            _ => None,
        })
        .unwrap();
    stop.cancel();
    server.await.unwrap();
    assert_eq!(
        (snapshots, answer),
        (vec!["edited".to_owned(), String::new()], "final".to_owned())
    );
}
