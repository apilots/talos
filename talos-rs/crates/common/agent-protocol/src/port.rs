use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use talos_agent_api::AgentInterruptOutcome;

use crate::{
    AgentAdmission, AgentContext, AgentInputParams, AgentInterruptParams, AgentResult,
    AgentRunExecution, AgentRunParams, AgentSessionContext,
};

/// Object-safe future used only by the outer Agent Harness port.
pub type AgentFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Records model usage before Provider commits a formed memory batch.
pub type MemoryUsageObserver =
    Box<dyn FnOnce(crate::AgentMemoryModelUsage) -> AgentFuture<'static, AgentResult<()>> + Send>;

/// Provider-neutral execution host for Turn admission, invocation, and Provider lifecycle.
///
/// Implementations own live admission, event settlement, input delivery, and
/// bounded Provider lifecycle. They must not own product persistence,
/// complete Session aggregates, transport DTOs, or business operations.
pub trait AgentHarness: Send + Sync {
    /// Capabilities exposed by the bound Provider.
    fn capabilities(&self) -> &crate::AgentCapabilities;

    /// Query native Session activity for an already bound Provider session.
    fn session_activity(
        &self,
        session: AgentSessionContext,
        action: talos_types::SessionActivityAction,
    ) -> AgentFuture<'_, AgentResult<talos_types::SessionActivityResponse>>;

    fn provider_accounts(
        &self,
        _workspace: talos_config::EffectiveWorkspace,
        _refresh: bool,
    ) -> AgentFuture<'_, AgentResult<talos_types::AgentProviderAccountStatusResponse>> {
        Box::pin(async { Err(talos_error::TalosError::authorization_denied()) })
    }

    /// Query selectors for this Agent's bound conversation without creating a Session.
    fn model_catalog(
        &self,
        workspace: talos_config::EffectiveWorkspace,
        refresh: bool,
    ) -> AgentFuture<'_, AgentResult<Option<talos_types::ModelListResponse>>>;

    /// Complete any needed catalog discovery before releasing the prefetch slot.
    fn prefetch_model_catalog(
        &self,
        _workspace: talos_config::EffectiveWorkspace,
    ) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(async { Ok(()) })
    }

    /// Schedule a server-controlled speculative Standard Session prewarm for a new-chat draft.
    fn prewarm_standard_session(
        &self,
        _workspace: talos_config::EffectiveWorkspace,
    ) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(async { Ok(()) })
    }

    /// Discard any pending or ready speculative Standard Session for this workspace.
    fn discard_prewarm_standard_session(
        &self,
        _workspace: talos_config::EffectiveWorkspace,
    ) -> AgentFuture<'_, ()> {
        Box::pin(async {})
    }

    /// Only idle checkout management may prepare a native relocation.
    fn relocate_native_session(
        &self,
        _session: AgentSessionContext,
        _placement: crate::acp_binding::NativePlacement,
    ) -> AgentFuture<'_, AgentResult<Option<crate::acp_binding::NativeMove>>> {
        Box::pin(async { Err(talos_error::TalosError::authorization_denied()) })
    }

    /// Create the native Provider counterpart of a verified canonical Fork.
    fn fork_native_session(
        &self,
        source: AgentSessionContext,
        target: AgentSessionContext,
        at_turn_id: String,
    ) -> AgentFuture<'_, AgentResult<()>>;

    /// Admit one fresh or continued logical Turn.
    fn start(&self, params: AgentRunParams) -> AgentFuture<'_, AgentResult<AgentRunExecution>>;

    /// Admit one typed User message for the exact live invocation.
    fn submit_input(
        &self,
        params: AgentInputParams,
    ) -> AgentFuture<'_, AgentResult<AgentAdmission>>;

    /// Subscribe to reports that the live invocation has yet to consume.
    fn pending_reports(
        &self,
        _identity: &talos_agent_api::AgentTurnRef,
    ) -> Option<tokio::sync::watch::Receiver<usize>> {
        None
    }

    /// Interrupt one exact live invocation and settle its resources.
    fn interrupt(
        &self,
        params: AgentInterruptParams,
    ) -> AgentFuture<'_, AgentResult<AgentInterruptOutcome>>;

    /// Admit one explicit context compaction through canonical event delivery.
    fn compact_session(
        &self,
        context: AgentContext,
    ) -> AgentFuture<'_, AgentResult<AgentRunExecution>>;

    /// Delete reconstructable Provider-owned state for one idle Session.
    fn clear_session(
        &self,
        params: AgentSessionContext,
        expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, AgentResult<()>>;

    /// Release the live Provider handle for one idle Session without changing history.
    fn close_session(
        &self,
        session: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, AgentResult<()>>;

    /// Permanently retire a deleted Session after confirmed idle Provider cleanup.
    fn retire_session(
        &self,
        session: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, AgentResult<()>>;

    /// Read a native Session title maintained by the bound Provider, if supported.
    fn native_session_title(
        &self,
        session: AgentSessionContext,
    ) -> AgentFuture<'_, AgentResult<Option<String>>>;

    /// Form one idle Session's memory through the Provider when `capabilities().dream_memory` is true.
    fn form_session_memory(
        &self,
        session: AgentSessionContext,
        observe: MemoryUsageObserver,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> AgentFuture<'_, AgentResult<Option<u64>>>;

    /// Stop admission and settle active execution while retaining Provider resources.
    fn stop_execution(&self, timeout: Duration) -> AgentFuture<'_, AgentResult<()>>;

    /// Stop admitting new runs while allowing already-active runs to finish,
    /// then release Provider resources once.
    fn drain(&self, timeout: Duration) -> AgentFuture<'_, AgentResult<()>>;

    /// Stop admission and release all Harness/Provider process resources.
    fn shutdown(&self, timeout: Duration) -> AgentFuture<'_, AgentResult<()>>;
}
