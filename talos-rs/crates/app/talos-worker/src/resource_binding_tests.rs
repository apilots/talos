use super::*;
use crate::execution_history::tests::{admit_turn, scope};
use crate::rpc_host::tests::UnusedFiles;
use talos_agent::{SessionHistoryReadParams, SessionHistoryWindow};

impl ResourceBindings {
    pub(crate) fn set_test_local(&self, swarm: Arc<dyn talos_tools::SwarmControl>) {
        *self.local.write().unwrap() = Some(Arc::new(|_| {
            Box::pin(async {
                Ok(TalosWorkerResources {
                    attachment_reader: Arc::new(UnusedFiles),
                    tool_image_store: Arc::new(UnusedFiles),
                    agent_control: None,
                    automation_control: None,
                })
            })
        }));
        *self.swarm_control.write().unwrap() = Some(swarm);
    }

    pub(crate) async fn bind_for_test(
        &self,
        auth: &NodeAuth,
        context: &AgentSessionContext,
    ) -> TalosResult<Box<dyn Send>> {
        self.bind(auth, context, None).await
    }
}

#[tokio::test]
async fn bound_sources_resolve_their_identity_and_share_evolving_worker_history() {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(
        talos_agent_store::WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
            .await
            .unwrap(),
    );
    let context = scope();
    admit_turn(&store, &context, 0, 16, true).await;
    let bindings = ResourceBindings::new(Arc::new(
        crate::execution_history::WorkerExecutionHistory(store.clone()),
    ));
    *bindings.local.write().unwrap() = Some(Arc::new(|_| {
        Box::pin(async {
            Ok(TalosWorkerResources {
                attachment_reader: Arc::new(UnusedFiles),
                tool_image_store: Arc::new(UnusedFiles),
                agent_control: None,
                automation_control: None,
            })
        })
    }));
    let resolve = bindings.resolver(Arc::new(talos_tools::ToolRegistry::default()));
    let read = SessionHistoryReadParams {
        session_id: context.session_id.clone(),
        window: SessionHistoryWindow::Latest,
        limit: 10,
        message_limit: 64,
    };
    let embedded_guard = bindings
        .bind(
            &NodeAuth {
                node_id: "embedded".into(),
                token: "embedded-boundary".into(),
            },
            &context,
            None,
        )
        .await
        .unwrap();
    let embedded = resolve(&context).unwrap().unwrap();
    assert_eq!(
        embedded.session_history_reader.source_node_id().as_deref(),
        Some("embedded")
    );
    let initial = embedded
        .session_history_reader
        .read(read.clone())
        .await
        .unwrap();
    assert_eq!(initial.len(), 1);
    assert_eq!(
        initial[0].turn.identity,
        talos_agent_api::AgentTurnRef::new(&context.session_id, "turn-0")
    );
    let first_end = initial[0].turn.completed_event_seq as u64;
    let talos_agent_api::AgentRunResult::Completed(output) = &initial[0].turn.result else {
        panic!("expected the seeded completed Turn")
    };
    assert_eq!(
        output
            .messages
            .iter()
            .map(|message| message.message_id.as_str())
            .collect::<Vec<_>>(),
        ["message-0", "tool-message-0"]
    );
    assert_eq!(
        output.messages,
        store
            .checkpoint(&initial[0].turn.identity)
            .await
            .unwrap()
            .unwrap()
            .messages
    );
    embedded
        .memory_progress_store
        .advance_processed_until_event_seq(&context.session_id, 0, first_end)
        .await
        .unwrap();
    drop(embedded_guard);
    assert!(resolve(&context).unwrap().is_none());

    let registered_guard = bindings
        .bind(
            &NodeAuth {
                node_id: "registered-worker".into(),
                token: "registered-boundary".into(),
            },
            &context,
            None,
        )
        .await
        .unwrap();
    let registered = resolve(&context).unwrap().unwrap();
    assert_eq!(
        registered
            .session_history_reader
            .source_node_id()
            .as_deref(),
        Some("registered-worker")
    );
    assert_eq!(
        registered
            .session_history_reader
            .read(read.clone())
            .await
            .unwrap(),
        initial
    );
    assert_eq!(
        registered
            .memory_progress_store
            .processed_until_event_seq(&context.session_id)
            .await
            .unwrap(),
        first_end
    );
    admit_turn(&store, &context, 1, 24, true).await;
    let evolved = registered
        .session_history_reader
        .read(read.clone())
        .await
        .unwrap();
    assert_eq!(evolved.len(), 2);
    assert_eq!(
        evolved[1].turn.identity,
        talos_agent_api::AgentTurnRef::new(&context.session_id, "turn-1")
    );
    let second_end = evolved[1].turn.completed_event_seq as u64;
    assert!(second_end > first_end);
    registered
        .memory_progress_store
        .advance_processed_until_event_seq(&context.session_id, first_end, second_end)
        .await
        .unwrap();
    assert_eq!(
        embedded.session_history_reader.read(read).await.unwrap(),
        evolved
    );
    assert_eq!(
        embedded
            .memory_progress_store
            .processed_until_event_seq(&context.session_id)
            .await
            .unwrap(),
        second_end
    );
    assert_eq!(
        embedded.session_history_reader.source_node_id().as_deref(),
        Some("embedded")
    );
    drop(registered_guard);
    assert!(resolve(&context).unwrap().is_none());
}
