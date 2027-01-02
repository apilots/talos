//! Warm shared model catalogs after an authorized provider-list read has established
//! the user and workspace. Never start a conversation or query account status here.
use super::{AgentDefinitions, InstanceHarnesses};
use agent_protocol::EnvironmentContext;
use futures_util::{stream, StreamExt};
use std::time::Duration;
use talos_agent::ProviderInstanceKey;
use talos_config::EffectiveWorkspace;
use talos_error::TalosResult;
use talos_guard_task::{
    GuardTask, GuardTaskContext, GuardTaskHandle, GuardTaskReason, GuardTaskSpec, GuardTasks,
};
use talos_types::{AgentProviderKind, AgentProviderListResponse};
use tokio::sync::watch;

#[derive(Clone, PartialEq)]
struct Selection {
    workspace: EffectiveWorkspace,
    kinds: Vec<AgentProviderKind>,
}

pub(super) struct Prefetch {
    selection: watch::Sender<Option<Selection>>,
    handle: GuardTaskHandle,
}

struct Worker {
    selection: watch::Receiver<Option<Selection>>,
    harnesses: InstanceHarnesses,
}

impl AgentDefinitions {
    pub fn register_catalog_prefetch(&self, tasks: &GuardTasks) -> TalosResult<()> {
        let (selection, receiver) = watch::channel(None);
        let handle = tasks.register(
            GuardTaskSpec {
                name: "acp_catalog_prefetch",
                run_on_start: false,
                interval: Duration::from_secs(86400),
            },
            Worker {
                selection: receiver,
                harnesses: self.target_harnesses().clone(),
            },
        )?;
        let _ = self.catalog_prefetch.set(Prefetch { selection, handle });
        Ok(())
    }

    pub(crate) fn prefetch_catalogs(
        &self,
        context: &EnvironmentContext,
        providers: &AgentProviderListResponse,
    ) {
        let Some(prefetch) = self.catalog_prefetch.get() else {
            return;
        };
        let config = self.factory.config().read().expect("Execution config lock");
        if config.agent.acp.model_catalog_ttl_secs == 0 {
            return;
        }
        let Ok(workspace) = config.resolve_workspace(
            context
                .workspace_id
                .as_deref()
                .unwrap_or(config.default_workspace_id()),
            &context.user_id,
        ) else {
            return;
        };
        let kinds = providers
            .data
            .iter()
            .filter(|p| p.available && p.provider_kind != AgentProviderKind::Kernel)
            .map(|p| p.provider_kind)
            .collect();
        let next = Selection { workspace, kinds };
        // Reopening a picker also revalidates availability. Coalesce identical requests
        // and keep only the newest pending selection while another batch is running.
        if prefetch.selection.send_if_modified(|current| {
            if current.as_ref() == Some(&next) {
                return false;
            }
            *current = Some(next);
            true
        }) {
            prefetch.handle.wake();
        }
    }
}

impl GuardTask for Worker {
    async fn run(&self, context: GuardTaskContext) -> TalosResult<()> {
        if matches!(context.reason(), GuardTaskReason::Periodic) {
            return Ok(());
        }
        let Some(Selection { workspace, kinds }) = self.selection.borrow().clone() else {
            return Ok(());
        };
        // Limit speculative adapter processes, leaving foreground discovery independent.
        let (workspace, context) = (&workspace, &context);
        stream::iter(kinds)
            .for_each_concurrent(2, |kind| async move {
                if context.is_cancelled() {
                    return;
                }
                if let Ok(harness) = self.harnesses.harness(&ProviderInstanceKey::Shared(kind)) {
                    if let Err(error) = harness.prefetch_model_catalog(workspace.clone()).await {
                        tracing::warn!(provider = kind.as_str(), code = ?error.error_code(), "ACP catalog prefetch failed");
                    }
                }
            })
            .await;
        Ok(())
    }
}
