use super::*;

// Publish both inputs between the first delta and model completion. Simulate a
// concurrent withdrawal after preparing the candidate, before dispatch commits.
#[derive(Debug, Default)]
struct Steering {
    ids: Arc<std::sync::Mutex<Vec<String>>>,
    withdraw_all: bool,
    withdraw_on_compaction: bool,
    calls: AtomicUsize,
}

#[async_trait]
impl crate::TurnInputs for Steering {
    async fn take(&self, _: crate::InputBoundary) -> TalosResult<Vec<UserInput>> {
        Ok(vec![])
    }
    async fn prepare(&self, input: UserInput) -> TalosResult<crate::ActiveTurnInput> {
        Ok(test_active_input(input))
    }
    async fn pending(&self) -> TalosResult<Vec<(String, UserInput)>> {
        Ok(self
            .ids
            .lock()
            .unwrap()
            .iter()
            .map(|id| {
                (
                    id.clone(),
                    UserInput {
                        text: if self.withdraw_on_compaction {
                            id.repeat(500)
                        } else {
                            id.clone()
                        },
                        ..Default::default()
                    },
                )
            })
            .collect())
    }
    async fn set_compacting(&self, active: bool) {
        if active && self.withdraw_on_compaction {
            let mut ids = self.ids.lock().unwrap();
            assert_eq!(ids.len(), 2);
            ids.clear();
        }
    }
    async fn dispatch(
        &self,
        ids: &[String],
        _: Option<&tokio::sync::mpsc::Sender<crate::AgentKernelEvent>>,
    ) -> TalosResult<bool> {
        let mut pending = self.ids.lock().unwrap();
        assert_eq!(ids, pending.as_slice());
        if ids.len() == 2 {
            assert!(
                !self.withdraw_on_compaction,
                "oversized input should trigger trimming"
            );
            pending.remove(0);
            if self.withdraw_all {
                pending.clear();
            }
            return Ok(false);
        }
        pending.clear();
        Ok(true)
    }
}

#[async_trait]
impl LlmProvider for Steering {
    fn name(&self) -> &str {
        "steering"
    }
    fn default_model(&self) -> String {
        self.name().into()
    }
    async fn chat(&self, _: ChatRequest) -> TalosResult<ChatResponse> {
        unreachable!()
    }
    async fn stream(&self, _: ChatRequest) -> TalosResult<ChatStream> {
        unreachable!()
    }
    async fn stream_model_blocks(&self, request: ChatRequest) -> TalosResult<ModelBlockStream> {
        let round = self.calls.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel(1);
        let ids = self.ids.clone();
        tokio::spawn(async move {
            let text = if round == 0 { "Fir" } else { "Updated" };
            for (index, event) in answer_events(text, ModelOutputPhase::Unknown, None)
                .into_iter()
                .enumerate()
            {
                tx.send(Ok(event)).await.unwrap();
                if round == 0 && index == 1 {
                    // Capacity one guarantees the Kernel has received the first delta.
                    let permit = tx.reserve().await.unwrap();
                    *ids.lock().unwrap() = vec!["discard".into(), "keep".into()];
                    permit.send(Ok(assistant_delta("assistant_text", "st")));
                }
            }
        });
        if round > 0 {
            assert_eq!(round, 1);
            assert!(!self.withdraw_all);
            let messages: Vec<_> = request
                .messages
                .iter()
                .map(|m| m.content.as_str())
                .collect();
            assert!(!messages.contains(&"discard"));
            assert!(messages.ends_with(&["First", "keep"]), "{messages:?}");
        }
        Ok(ModelBlockStream::new(rx))
    }
}

#[tokio::test]
async fn steering_during_output_continues_the_same_turn_unless_all_inputs_are_withdrawn() {
    for (withdraw_all, withdraw_on_compaction) in [(true, false), (false, false), (true, true)] {
        let steering = Arc::new(Steering {
            withdraw_all,
            withdraw_on_compaction,
            ..Default::default()
        });
        let mut prepared = prepared_general_turn(
            "steering",
            "turn",
            vec![ChatMessage::user("Begin")],
            "steering",
            None,
        );
        let (tx, mut rx) = mpsc::channel(64);
        prepared.stream_tx = Some(tx);
        prepared.inputs = Some(steering.clone());
        if withdraw_on_compaction {
            prepared.prompt_diagnostics.window_usage.window_resolved = true;
            prepared
                .prompt_diagnostics
                .window_usage
                .effective_prompt_budget = 100;
        }
        let result = execute_general_turn_loop(
            prepared,
            steering.clone(),
            Arc::new(ToolRegistry::new()),
            &AgentKernelConfig::default(),
        )
        .await
        .unwrap();
        let mut delivered = vec![];
        while let Ok(event) = rx.try_recv() {
            assert!(
                !matches!(event.payload, AgentKernelEventPayload::ContextCompaction(_)),
                "withdrawal must discard speculative compaction notices"
            );
            if let AgentKernelEventPayload::UserInput(input) = event.payload {
                delivered.push(input.text);
            }
        }
        if withdraw_all {
            assert_eq!(result.output_text, "First");
            assert!(delivered.is_empty());
            assert_eq!(steering.calls.load(Ordering::SeqCst), 1);
        } else {
            assert_eq!(result.output_text, "Updated");
            assert_eq!(delivered, ["keep"]);
            assert_eq!(steering.calls.load(Ordering::SeqCst), 2);
        }
    }
}
