use super::*;

// Simulate withdrawals between final-answer admission and dispatch.
#[derive(Debug)]
struct Steering {
    ids: std::sync::Mutex<Option<Vec<String>>>,
    withdraw_all: bool,
    withdraw_on_compaction: bool,
}

#[async_trait]
impl crate::TurnInputs for Steering {
    async fn take(&self, boundary: crate::InputBoundary) -> TalosResult<(Vec<UserInput>, bool)> {
        let mut ids = self.ids.lock().unwrap();
        let pending = boundary == crate::InputBoundary::FinalAnswer
            && !ids
                .get_or_insert_with(|| vec!["discard".into(), "keep".into()])
                .is_empty();
        Ok((vec![], pending))
    }
    async fn prepare(&self, input: UserInput) -> TalosResult<crate::ActiveTurnInput> {
        Ok(test_active_input(input))
    }
    async fn pending(&self) -> TalosResult<Vec<(String, UserInput)>> {
        Ok(self
            .ids
            .lock()
            .unwrap()
            .as_deref()
            .unwrap_or_default()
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
            assert_eq!(ids.replace(vec![]).unwrap().len(), 2);
        }
    }
    async fn dispatch(
        &self,
        ids: &[String],
        _: Option<&tokio::sync::mpsc::Sender<crate::AgentKernelEvent>>,
    ) -> TalosResult<bool> {
        let mut pending = self.ids.lock().unwrap();
        assert_eq!(ids, pending.as_deref().unwrap_or_default());
        if ids.len() == 2 {
            assert!(
                !self.withdraw_on_compaction,
                "oversized input should trigger trimming"
            );
            *pending = Some(if self.withdraw_all {
                vec![]
            } else {
                vec!["keep".into()]
            });
            return Ok(false);
        }
        if let Some(ids) = pending.as_mut() {
            ids.clear();
        }
        Ok(true)
    }
}

#[tokio::test]
async fn withdrawal_rebuilds_the_candidate_or_finishes_without_an_extra_model_call() {
    for (withdraw_all, withdraw_on_compaction) in [(true, false), (false, false), (true, true)] {
        let provider = Arc::new(ScriptedModelBlockProvider::with_rounds(
            "steering",
            ["First", "Updated"]
                .map(|text| answer_events(text, ModelOutputPhase::Unknown, None))
                .into(),
        ));
        let mut prepared = prepared_general_turn(
            "steering",
            "turn",
            vec![ChatMessage::user("Begin")],
            "steering",
            None,
        );
        let (tx, mut rx) = mpsc::channel(64);
        prepared.stream_tx = Some(tx);
        prepared.inputs = Some(Arc::new(Steering {
            ids: Default::default(),
            withdraw_all,
            withdraw_on_compaction,
        }));
        if withdraw_on_compaction {
            prepared.prompt_diagnostics.window_usage.window_resolved = true;
            prepared
                .prompt_diagnostics
                .window_usage
                .effective_prompt_budget = 100;
        }
        let result = execute_general_turn_loop(
            prepared,
            provider.clone(),
            Arc::new(ToolRegistry::new()),
            &AgentKernelConfig::default(),
        )
        .await
        .unwrap();
        while let Ok(event) = rx.try_recv() {
            assert!(
                !matches!(
                    event.payload,
                    AgentKernelEventPayload::ContextCompaction(_)
                        | AgentKernelEventPayload::UserInput(_)
                ),
                "no speculative trim notices or duplicate user boundaries"
            );
        }
        let delivered: Vec<_> = result
            .output_items
            .iter()
            .filter_map(|item| match item {
                KernelRunItem::UserInput { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let requests = provider.requests.lock().unwrap();
        if withdraw_all {
            assert_eq!(result.output_text, "First");
            assert!(delivered.is_empty());
            assert_eq!(requests.len(), 1);
        } else {
            assert_eq!(result.output_text, "Updated");
            assert_eq!(delivered, ["keep"]);
            assert_eq!(requests.len(), 2);
            let messages: Vec<_> = requests[1]
                .messages
                .iter()
                .map(|m| m.content.as_str())
                .collect();
            assert!(!messages.contains(&"discard"));
            assert!(messages.ends_with(&["First", "keep"]), "{messages:?}");
        }
    }
}
