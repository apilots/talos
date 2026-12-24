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

    /// Query selectors for this Agent's bound conversation without creating a Session.
    fn model_catalog(
        &self,
        workspace: talos_config::EffectiveWorkspace,
        refresh: bool,
    ) -> AgentFuture<'_, AgentResult<Option<talos_types::ModelListResponse>>>;

    /// Copy a Session's completed prefix into a separately owned Session.
    fn fork_session_history(
        &self,
        params: crate::AgentSessionForkParams,
    ) -> AgentFuture<'_, AgentResult<i64>>;

    /// Read the execution causal boundary; no history or execution claim is returned.
    fn read_session_execution_state(
        &self,
        session: AgentSessionContext,
    ) -> AgentFuture<'_, AgentResult<Option<crate::SessionExecutionState>>>;

    /// Lookup an exact committed start request without reserving or starting Provider work.
    fn replay_admitted_run(
        &self,
        params: AgentRunParams,
    ) -> AgentFuture<'_, AgentResult<Option<AgentRunExecution>>>;

    /// Admit one fresh or continued logical Turn.
    fn start(&self, params: AgentRunParams) -> AgentFuture<'_, AgentResult<AgentRunExecution>>;

    /// Admit one typed User message for the exact live invocation.
    fn submit_input(
        &self,
        params: AgentInputParams,
    ) -> AgentFuture<'_, AgentResult<AgentAdmission>>;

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

    /// Permanently retire a deleted Session after confirmed idle Provider cleanup.
    fn retire_session(
        &self,
        session: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, AgentResult<()>>;

    /// Release Provider-owned live resources for one idle Session.
    fn close_session(
        &self,
        params: AgentSessionContext,
        expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, AgentResult<()>>;

    /// Propose a title from one successful local Turn, retaining its result and actual usage.
    fn generate_session_title(
        &self,
        params: crate::AgentSessionTitleParams,
    ) -> AgentFuture<'_, AgentResult<Option<crate::AgentSessionTitleResult>>>;

    /// Form one idle Session's memory using execution-node policy, date and files.
    fn form_dream_memory(
        &self,
        params: crate::DreamMemoryParams,
    ) -> AgentFuture<'_, AgentResult<crate::DreamMemoryResult>>;

    /// Stop admission and settle active execution while retaining Provider resources.
    fn stop_execution(&self, timeout: Duration) -> AgentFuture<'_, AgentResult<()>>;

    /// Stop admitting new runs while allowing already-active runs to finish,
    /// then release Provider resources once.
    fn drain(&self, timeout: Duration) -> AgentFuture<'_, AgentResult<()>>;

    /// Stop admission and release all Harness/Provider process resources.
    fn shutdown(&self, timeout: Duration) -> AgentFuture<'_, AgentResult<()>>;
}
