use std::future::Future;

use talos_run_control::{ActiveRunControl, Cancellation, InputBoundary, RunTaskGroup};
use talos_types::TokenUsage;
use tokio::sync::{mpsc, watch};

use talos_agent_api::{AgentContinuationRef, AgentMessage, AgentPendingInput, AgentStopReason};

use crate::{
    AgentCapabilities, AgentContext, AgentEventSink, AgentResult, AgentSessionContext,
    MemoryUsageObserver,
};

const SESSION_TURN_INPUT_CAPACITY: usize = 32;

/// One admitted Turn execution delivered by Harness to an Agent Session.
///
/// This is the single Turn boundary object: immutable input and the live
/// capabilities required by the running Turn travel together. It does not
/// expose Harness settlement, product persistence, or transport objects.
pub struct SessionTurnParams {
    pub context: AgentContext,
    pub initial_input: AgentMessage,
    pub continuation: Option<AgentContinuationRef>,
    pub input: SessionTurnInputReceiver,
    pub events: AgentEventSink,
    pub control: AgentOperationControl,
}

/// One admitted context-compaction execution inside an Agent Session.
#[derive(Clone)]
pub struct SessionCompactionParams {
    pub context: AgentContext,
    pub events: AgentEventSink,
    pub control: AgentOperationControl,
}

/// Typed result of one Agent Session context compaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionCompactionResult {
    pub usage: TokenUsage,
}

impl std::fmt::Debug for SessionTurnParams {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SessionTurnParams")
            .field("context", &self.context)
            .field("initial_input", &self.initial_input)
            .field("continuation", &self.continuation)
            .field("input", &self.input)
            .field("events", &"AgentEventSink")
            .field("control", &self.control)
            .finish()
    }
}

impl std::fmt::Debug for SessionCompactionParams {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SessionCompactionParams")
            .field("context", &self.context)
            .field("events", &"AgentEventSink")
            .field("control", &self.control)
            .finish()
    }
}

/// Restricted cancellation and task-registration capabilities for one scope.
///
/// Harness creates this value from one `ActiveRunControl`. Provider and Session
/// may observe cancellation and register owned work, but cannot settle or
/// force-abort the scope or combine capabilities from different controls.
#[derive(Clone)]
pub struct AgentOperationControl {
    cancellation: Cancellation,
    tasks: RunTaskGroup,
}

impl AgentOperationControl {
    /// Borrow restricted Provider capabilities from one Harness lifecycle owner.
    pub fn from_run_control(control: &ActiveRunControl) -> Self {
        Self {
            cancellation: control.cancellation(),
            tasks: control.tasks(),
        }
    }

    /// Return the cooperative cancellation signal for this Provider call.
    pub fn cancellation(&self) -> Cancellation {
        self.cancellation.clone()
    }

    /// Return the task group that must own every spawned task or process.
    pub fn tasks(&self) -> RunTaskGroup {
        self.tasks.clone()
    }
}

impl std::fmt::Debug for AgentOperationControl {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("AgentOperationControl")
    }
}

/// Harness-owned sender for accepted input targeting one live invocation.
#[derive(Clone)]
pub struct SessionTurnInputSender {
    sender: mpsc::Sender<SessionTurnInputDelivery>,
    pending_reports: watch::Sender<usize>,
}

impl SessionTurnInputSender {
    pub fn pending_reports(&self) -> watch::Receiver<usize> {
        self.pending_reports.subscribe()
    }

    pub fn is_closed(&self) -> bool {
        self.sender.is_closed()
    }

    /// Reserve capacity before committing, then publish synchronously under
    /// the same reservation. Aborted admissions never create a delivery.
    pub fn reserve(
        &self,
        input: AgentMessage,
        receipt: impl FnOnce(AgentResult<()>) + Send + Sync + 'static,
    ) -> AgentResult<impl FnOnce() + Send + 'static> {
        let slot = self
            .sender
            .clone()
            .try_reserve_owned()
            .map_err(|error| match error {
                mpsc::error::TrySendError::Closed(_) => talos_error::TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "Turn input is closed",
                ),
                mpsc::error::TrySendError::Full(_) => talos_error::TalosError::new(
                    talos_error::ErrorCode::Conflict,
                    "Turn input capacity reached",
                ),
            })?;
        let pending_reports = input
            .is_subagent_report()
            .then(|| self.pending_reports.clone());
        Ok(move || {
            // Count only committed reports. All waits in the same tool batch must
            // yield until the Provider drains them at the next input boundary.
            if let Some(pending) = &pending_reports {
                pending.send_modify(|count| *count += 1);
            }
            slot.send(SessionTurnInputDelivery {
                input,
                receipt: Some(Box::new(move |result| {
                    if let Some(pending) = pending_reports {
                        pending.send_modify(|count| *count -= 1);
                    }
                    receipt(result);
                })),
            });
        })
    }
}

type InputReceipt = Box<dyn FnOnce(AgentResult<()>) + Send + Sync>;

/// One live input whose final acceptance must be acknowledged by Provider.
pub struct SessionTurnInputDelivery {
    input: AgentMessage,
    receipt: Option<InputReceipt>,
}

impl SessionTurnInputDelivery {
    /// Borrow the canonical User message while Provider validates it.
    pub fn input(&self) -> &AgentMessage {
        &self.input
    }

    /// Consume the delivery and confirm safe-boundary acceptance.
    pub fn accept(mut self) {
        self.finish(Ok(()));
    }

    /// Consume the delivery and report a typed rejection.
    pub fn reject(mut self, error: talos_error::TalosError) {
        self.finish(Err(error));
    }

    fn finish(&mut self, result: AgentResult<()>) {
        if let Some(receipt) = self.receipt.take() {
            receipt(result);
        }
    }
}

impl Drop for SessionTurnInputDelivery {
    fn drop(&mut self) {
        if self.receipt.is_some() {
            self.finish(Err(talos_error::TalosError::internal(
                "Provider dropped input without acknowledgement",
            )));
        }
    }
}

/// Session-owned receiver for typed input sent during one live Turn.
pub struct SessionTurnInputReceiver {
    receiver: mpsc::Receiver<SessionTurnInputDelivery>,
    pending_reports: watch::Sender<usize>,
    deferred_reports: usize,
}

impl SessionTurnInputReceiver {
    /// Create the bounded input channel shared by Harness and Provider.
    pub fn channel() -> (SessionTurnInputSender, Self) {
        let (sender, receiver) = mpsc::channel(SESSION_TURN_INPUT_CAPACITY);
        let pending_reports = watch::Sender::new(0);
        (
            SessionTurnInputSender {
                sender,
                pending_reports: pending_reports.clone(),
            },
            Self {
                receiver,
                pending_reports,
                deferred_reports: 0,
            },
        )
    }

    /// Replayed tools run before the first model boundary. Keep waits ready
    /// for reports saved with a pending user action until that first drain.
    pub fn restore_deferred_reports(&mut self, count: usize) {
        if count != 0 {
            self.pending_reports
                .send_modify(|pending| *pending += count);
            self.deferred_reports += count;
        }
    }

    /// At a final answer, seal only if both inboxes are empty under the admission lock.
    pub async fn drain_admitted(
        &mut self,
        events: &AgentEventSink,
        boundary: InputBoundary,
    ) -> AgentResult<(Vec<SessionTurnInputDelivery>, bool)> {
        events
            .with_admission_barrier(boundary, |pending| {
                if self.deferred_reports != 0 {
                    let count = std::mem::take(&mut self.deferred_reports);
                    self.pending_reports
                        .send_modify(|pending| *pending -= count);
                }
                let mut deliveries = Vec::new();
                while let Ok(delivery) = self.receiver.try_recv() {
                    deliveries.push(delivery);
                }
                if boundary == InputBoundary::Waiting
                    || (boundary == InputBoundary::FinalAnswer && !pending && deliveries.is_empty())
                {
                    self.receiver.close();
                }
                (deliveries, pending)
            })
            .await
    }

    /// Receive the next accepted input, or `None` after Harness closes input.
    pub async fn receive(&mut self) -> Option<SessionTurnInputDelivery> {
        self.receiver.recv().await
    }
}

impl std::fmt::Debug for SessionTurnInputReceiver {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SessionTurnInputReceiver")
    }
}

impl std::fmt::Debug for SessionTurnInputDelivery {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SessionTurnInputDelivery")
    }
}

/// Agent Session outcome of one Turn invocation before Harness settlement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionTurnResult {
    Completed {
        stop_reason: AgentStopReason,
    },
    WaitingForInput {
        pending: Box<AgentPendingInput>,
        continuation: AgentContinuationRef,
    },
}

/// Pluggable Agent implementation contract hosted by Talos Agent Harness.
///
/// Implementations create in-process Agent Sessions and own Provider-wide
/// resources. Turn execution and Session state management belong to the
/// associated `AgentSession`; product admission, history, persistence, routing,
/// and terminal settlement remain in Talos.
pub trait AgentProvider: Clone + Send + Sync + 'static {
    fn supports_pending_steering(&self) -> bool {
        false
    }

    /// In-process Session handle created by this Provider.
    type Session: AgentSession;

    /// Return the operation gates supported by this Provider instance.
    fn capabilities(&self) -> &AgentCapabilities;

    /// Check provider-specific constraints before a selected Skill is admitted.
    fn validate_skill_selection(&self, _name: &str, _path: &str) -> AgentResult<()> {
        Ok(())
    }

    /// Optional idle timeout and maximum idle process count per Harness.
    fn idle_process_limits(&self) -> Option<(std::time::Duration, usize)> {
        None
    }

    /// Start resources shared by this Provider's Sessions under Harness ownership.
    /// In-process Providers without shared background resources need no startup work.
    fn start(
        &self,
        _control: AgentOperationControl,
    ) -> impl Future<Output = AgentResult<()>> + Send {
        async { Ok(()) }
    }

    /// None leaves permissions under native Provider control.
    fn default_permission_mode(&self) -> Option<talos_types::UserPermissionMode> {
        None
    }

    fn provider_accounts(
        &self,
        _workspace: &talos_config::EffectiveWorkspace,
        _kind: talos_types::AgentProviderKind,
        _refresh: bool,
    ) -> impl Future<Output = AgentResult<talos_types::AgentProviderAccountStatusResponse>> + Send
    {
        async { Err(talos_error::TalosError::authorization_denied()) }
    }

    /// Providers with their own model catalog can discover it without a prompt.
    fn model_catalog(
        &self,
        _workspace: &talos_config::EffectiveWorkspace,
        _provider_kind: talos_types::AgentProviderKind,
        _bound_agent_id: Option<&str>,
        _session_id: Option<&str>,
        _cached: Option<&Self::Session>,
        _refresh: bool,
    ) -> impl Future<Output = AgentResult<Option<talos_types::ModelListResponse>>> + Send {
        async { Ok(None) }
    }

    /// Fill a shared catalog and wait for discovery even if an older list exists.
    fn prefetch_model_catalog(
        &self,
        _workspace: &talos_config::EffectiveWorkspace,
    ) -> impl Future<Output = AgentResult<()>> + Send {
        async { Ok(()) }
    }

    /// Schedule a speculative Standard Session prewarm for a new-chat draft.
    fn prewarm_standard_session(
        &self,
        _workspace: &talos_config::EffectiveWorkspace,
    ) -> impl Future<Output = AgentResult<()>> + Send {
        async { Ok(()) }
    }

    /// Discard any pending or ready speculative Standard Session for this workspace.
    fn discard_prewarm_standard_session(
        &self,
        _workspace: &talos_config::EffectiveWorkspace,
    ) -> impl Future<Output = ()> + Send {
        async {}
    }

    /// Acquire or reconstruct one in-process Agent Session handle.
    ///
    /// The supplied control owns Session-lifetime work and remains valid until
    /// Harness closes the returned handle; it is not a Turn control.
    fn session(
        &self,
        context: AgentSessionContext,
        control: AgentOperationControl,
    ) -> impl Future<Output = AgentResult<Self::Session>> + Send;

    /// Form long-term Session memory and report usage before committing its result.
    fn form_dream_memory(
        &self,
        _session: AgentSessionContext,
        _observe: MemoryUsageObserver,
        _control: AgentOperationControl,
    ) -> impl Future<Output = AgentResult<Option<u64>>> + Send {
        async { Ok(None) }
    }

    /// Independent child processes must be torn down even when native close fails.
    /// Other Providers retain their handles for a retry.
    fn force_session_cleanup_on_shutdown(&self) -> bool {
        false
    }

    /// Release all idle process-wide Provider resources during shutdown.
    fn shutdown(
        &self,
        control: AgentOperationControl,
    ) -> impl Future<Output = AgentResult<()>> + Send;
}

/// In-process execution and management handle for one Talos Agent Session.
///
/// Implementations may own Provider-private transient or durable state, but
/// must not import Talos Session Records, Timeline, idempotency, or recovery
/// policy. Every spawned task or process must use the supplied control.
pub trait AgentSession: Send + Sync + 'static {
    /// Read a native Session title maintained by this Provider, if supported.
    fn native_session_title(&self) -> impl Future<Output = AgentResult<Option<String>>> + Send {
        async { Ok(None) }
    }

    /// Refine the Provider capability using this Session's negotiated connection.
    fn supports_dynamic_input(&self) -> impl Future<Output = bool> + Send {
        async { true }
    }

    /// Start of uninterrupted safe process idleness. Unknown or non-resumable means None.
    fn idle_since(&self) -> Option<tokio::time::Instant> {
        None
    }

    /// Revalidate the observed idle period before releasing transient resources.
    fn release_idle(
        &self,
        _since: tokio::time::Instant,
    ) -> impl Future<Output = AgentResult<()>> + Send {
        async { Ok(()) }
    }

    /// Execute or continue one logical Turn invocation.
    fn turn(
        &self,
        turn: SessionTurnParams,
    ) -> impl Future<Output = AgentResult<SessionTurnResult>> + Send;

    /// A cached Session may have been opened for inspection after a restart.
    fn has_live_continuation(
        &self,
        _continuation: &talos_agent_api::AgentContinuationRef,
    ) -> AgentResult<bool> {
        Ok(false)
    }

    /// Revoke live Provider work retained by a settled waiting invocation.
    /// Providers with only Talos-owned durable continuation state have no live work to stop.
    fn cancel_waiting(
        &self,
        _continuation: talos_agent_api::AgentContinuationRef,
        _control: AgentOperationControl,
    ) -> impl Future<Output = AgentResult<()>> + Send {
        async { Ok(()) }
    }

    fn activity(
        &self,
        _action: talos_types::SessionActivityAction,
    ) -> impl Future<Output = AgentResult<Option<talos_types::SessionActivityResponse>>> + Send
    {
        async { Ok(None) }
    }

    fn relocate(
        &self,
        _placement: agent_protocol::acp_binding::NativePlacement,
    ) -> impl Future<Output = AgentResult<Option<agent_protocol::acp_binding::NativeMove>>> + Send
    {
        async { Err(talos_error::TalosError::authorization_denied()) }
    }

    /// Create the native counterpart of a verified canonical fork.
    fn fork(
        &self,
        _target: &AgentSessionContext,
        _at_turn_id: &str,
    ) -> impl Future<Output = AgentResult<bool>> + Send {
        async { Ok(false) }
    }

    /// Compact Provider-owned context for this Session.
    fn compact(
        &self,
        params: SessionCompactionParams,
    ) -> impl Future<Output = AgentResult<SessionCompactionResult>> + Send;

    /// Delete reconstructable Provider-owned state while keeping the handle usable.
    fn clear(&self, control: AgentOperationControl)
        -> impl Future<Output = AgentResult<()>> + Send;

    /// Release this Session's live Provider resources without deleting resumable state.
    fn close(&self, control: AgentOperationControl)
        -> impl Future<Output = AgentResult<()>> + Send;
}
