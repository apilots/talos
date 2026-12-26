//! Bind host resources to a Provider without owning its admission or retirement.
use super::factory::DefinitionFactory;
use std::sync::Arc;
use talos_service::agents::ProviderBinder;
use talos_types::AgentProviderKind;

impl DefinitionFactory {
    pub(super) fn install_host_hooks(&self, kind: AgentProviderKind, binder: &mut ProviderBinder) {
        let locks = self.worktrees.clone();
        let worktrees = self.worktrees.clone();
        let browser = self.browser.clone();
        // Native transcripts must never enter the built-in model or workspace memory.
        let observer = (kind == AgentProviderKind::Kernel).then(|| {
            talos_service::turns::kernel_memory_observer(
                self.config.clone(),
                self.llm_provider_router.clone(),
                self.execution_store.clone(),
                self.user_workspace_memory.clone(),
            )
        });
        binder.install_host_hooks(
            Arc::new(move || {
                let locks = locks.clone();
                Box::pin(async move { locks.execution_guard().await })
            }),
            Arc::new(move |context| {
                let worktrees = worktrees.clone();
                Box::pin(async move { worktrees.prepare_admission(&context, kind).await })
            }),
            Arc::new(move |identity| browser.finish_turn(&identity.session_id, &identity.turn_id)),
            observer,
        );
    }
}
