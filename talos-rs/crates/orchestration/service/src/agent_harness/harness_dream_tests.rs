use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

use agent_protocol::{AgentMemoryModelUsage, DreamMemoryParams};
use talos_error::{ErrorCode, TalosError};

use super::{
    test_support::{
        run_params, session_params, FakeMode, FakeProvider, FakeSession, TEST_AGENT_ID,
    },
    DefaultAgentHarness,
};
use talos_agent::{
    AgentCapabilities, AgentOperationControl, AgentProvider, AgentResult, AgentSessionContext,
    MemoryUsageObserver,
};

#[derive(Clone)]
struct MemoryProvider {
    inner: FakeProvider,
    calls: Arc<AtomicUsize>,
    fail_after_usage: bool,
    block_after_usage: Option<Arc<tokio::sync::Notify>>,
}

impl AgentProvider for MemoryProvider {
    type Session = FakeSession;

    fn capabilities(&self) -> &AgentCapabilities {
        self.inner.capabilities()
    }

    async fn session(
        &self,
        context: AgentSessionContext,
        control: AgentOperationControl,
    ) -> AgentResult<Self::Session> {
        self.inner.session(context, control).await
    }

    async fn form_dream_memory(
        &self,
        _session: AgentSessionContext,
        observe: MemoryUsageObserver,
        _control: AgentOperationControl,
    ) -> AgentResult<Option<u64>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        observe(AgentMemoryModelUsage {
            request_id: "memory-model-call".into(),
            model_ref: talos_types::ModelRef {
                provider: "test".into(),
                id: "memory".into(),
            },
            usage: talos_types::TokenUsage {
                input_tokens: 2,
                output_tokens: 1,
                total_tokens: 3,
                ..Default::default()
            },
            completed_at: 100,
            timezone: "UTC".into(),
        })
        .await?;
        if let Some(started) = &self.block_after_usage {
            started.notify_one();
            std::future::pending::<()>().await;
        }
        if self.fail_after_usage {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Memory persistence failed.",
            ));
        }
        Ok(Some(2))
    }

    async fn shutdown(&self, control: AgentOperationControl) -> AgentResult<()> {
        self.inner.shutdown(control).await
    }
}

#[tokio::test]
async fn memory_formation_retains_usage_and_replays_without_another_provider_call() {
    for fail_after_usage in [false, true] {
        let (_directory, journal) = super::test_support::execution_store().await;
        let inner = FakeProvider::new(FakeMode::Release);
        let calls = Arc::new(AtomicUsize::new(0));
        let harness = DefaultAgentHarness::new(
            talos_agent::ProviderInstanceKey::Agent(TEST_AGENT_ID.into()),
            MemoryProvider {
                inner: inner.clone(),
                calls: calls.clone(),
                fail_after_usage,
                block_after_usage: None,
            },
            journal.clone(),
        );
        let harness = Arc::new(harness);
        let execution = harness
            .start(run_params(
                talos_agent_api::AgentTurnRef::new("session-1", "memory-turn"),
                "message-1",
            ))
            .await
            .unwrap();
        execution.admission.permit.consume().await.unwrap();
        inner.release.notify_one();
        execution.settlement.recv().await.unwrap();
        let params = DreamMemoryParams {
            session: session_params(),
            after_cursor: None,
            managed: false,
            acknowledge: false,
        };
        let result = harness.form_dream_memory(params.clone()).await.unwrap();
        let formation = result.formation.as_ref().unwrap();
        assert_eq!(formation.model_usage.request_id, "memory-model-call");
        assert_eq!(formation.model_usage.usage.total_tokens, 3);
        assert_eq!(
            formation.covers_until_seq,
            if fail_after_usage { None } else { Some(2) }
        );
        assert_eq!(
            formation.failure.as_ref().map(|failure| failure.code),
            if fail_after_usage {
                Some(ErrorCode::ServiceUnavailable)
            } else {
                None
            }
        );
        assert_eq!(harness.form_dream_memory(params).await.unwrap(), result);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn memory_cancellation_keeps_usage_and_excludes_session_maintenance() {
    for shutdown in [false, true] {
        let (_directory, journal) = super::test_support::execution_store().await;
        let inner = FakeProvider::new(FakeMode::Release);
        let started = Arc::new(tokio::sync::Notify::new());
        let raw = DefaultAgentHarness::new(
            talos_agent::ProviderInstanceKey::Agent(TEST_AGENT_ID.into()),
            MemoryProvider {
                inner: inner.clone(),
                calls: Default::default(),
                fail_after_usage: false,
                block_after_usage: Some(started.clone()),
            },
            journal.clone(),
        );
        let harness = Arc::new(raw.clone());
        let execution = harness
            .start(run_params(
                talos_agent_api::AgentTurnRef::new("session-1", "memory-turn"),
                "message-1",
            ))
            .await
            .unwrap();
        execution.admission.permit.consume().await.unwrap();
        inner.release.notify_one();
        execution.settlement.recv().await.unwrap();
        let params = DreamMemoryParams {
            session: session_params(),
            after_cursor: None,
            managed: false,
            acknowledge: false,
        };
        let operation = tokio::spawn({
            let harness = harness.clone();
            let params = params.clone();
            async move { harness.form_dream_memory(params).await }
        });
        started.notified().await;
        assert!(raw
            .clear_session(session_params())
            .await
            .unwrap_err()
            .is_code(ErrorCode::ActiveTurnRunning));
        assert!(raw
            .close_session(session_params())
            .await
            .unwrap_err()
            .is_code(ErrorCode::ActiveTurnRunning));
        let result = if shutdown {
            raw.shutdown(std::time::Duration::from_secs(2))
                .await
                .unwrap();
            operation.await.unwrap().unwrap()
        } else {
            operation.abort();
            assert!(operation.await.unwrap_err().is_cancelled());
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                loop {
                    let changed = raw.inner.active_changed.notified();
                    if raw.inner.active.is_empty() {
                        break;
                    }
                    changed.await;
                }
            })
            .await
            .unwrap();
            journal.read_dream_formation(&params).await.unwrap()
        };
        assert_eq!(
            result
                .formation
                .as_ref()
                .unwrap()
                .failure
                .as_ref()
                .unwrap()
                .code,
            ErrorCode::Cancelled
        );
        assert_eq!(journal.read_dream_formation(&params).await.unwrap(), result);
        assert!(raw.inner.active.is_empty());
    }
}
