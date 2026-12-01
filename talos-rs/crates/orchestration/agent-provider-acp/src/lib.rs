//! Worker-side ACP execution behind the Talos Agent Provider SPI.

mod activity;
mod binding;
mod configuration;
mod entities;
mod input;
mod interaction;
mod output;
mod permission;
mod presentation;
mod protocol;
mod resources;
pub use resources::{
    AcpResourceResolver, AcpToolResources, AcpTrustedContext, AcpTrustedContextSource,
};
mod terminals;
mod tools;
mod turn;

use std::marker::PhantomData;
use std::path::PathBuf;

use talos_agent::{
    AgentCapabilities, AgentOperationControl, AgentProvider, AgentResult, AgentSession,
    AgentSessionContext, SessionCompactionParams, SessionCompactionResult, SessionTurnParams,
    SessionTurnResult,
};
use talos_error::{ErrorCode, TalosError};
use tokio::sync::Mutex;

use binding::Binding;
use protocol::Peer;

#[cfg(test)]
#[path = "protocol_tests.rs"]
mod tests;

/// Fixed argv provided by a vendor integration. Commands are launched directly over stdio.
pub trait AcpLaunch: Clone + Send + Sync + 'static {
    const EXECUTABLE: &'static str;
    const ARGUMENTS: &'static [&'static str];
}

/// TAP adapter sharing the ACP session implementation across launch profiles.
#[derive(Clone)]
pub struct AcpProvider<P> {
    launch: PhantomData<P>,
    capabilities: AgentCapabilities,
    state_root: PathBuf,
    attachment_reader: Option<std::sync::Arc<dyn talos_agent::AttachmentReader>>,
    output_store: Option<std::sync::Arc<dyn talos_tools::ToolImageStore>>,
    resource_resolver: Option<AcpResourceResolver>,
    trusted_context_source: Option<AcpTrustedContextSource>,
}

impl<P: AcpLaunch> AcpProvider<P> {
    /// Keep vendor session bindings in the owning Worker's private state directory.
    pub fn new(state_root: PathBuf) -> Self {
        Self {
            launch: PhantomData,
            capabilities: AgentCapabilities {
                rich_input: vec![
                    talos_agent::AgentUserContentKind::File,
                    talos_agent::AgentUserContentKind::Audio,
                    talos_agent::AgentUserContentKind::SkillSelection,
                ],
                dynamic_input: true,
                user_actions: vec![
                    talos_agent::AgentUserActionKind::ExternalPermission,
                    talos_agent::AgentUserActionKind::ExternalForm,
                    talos_agent::AgentUserActionKind::ExternalUrl,
                ],
                durable_continuation: false,
                ..Default::default()
            },
            state_root,
            attachment_reader: None,
            output_store: None,
            resource_resolver: None,
            trusted_context_source: None,
        }
    }
    /// Read trusted Worker context without importing Kernel execution policy.
    pub fn with_trusted_context_source(mut self, source: AcpTrustedContextSource) -> Self {
        self.trusted_context_source = Some(source);
        self
    }

    /// Loan only resources admitted by the existing Worker invocation owner.
    pub fn with_resource_resolver(mut self, resolver: AcpResourceResolver) -> Self {
        self.resource_resolver = Some(resolver);
        self
    }

    /// Persist external output with the authenticated Worker's existing file owner.
    pub fn with_output_store(
        mut self,
        store: std::sync::Arc<dyn talos_tools::ToolImageStore>,
    ) -> Self {
        self.output_store = Some(store);
        self
    }

    /// Resolve file inputs through the existing authorized Worker attachment port.
    pub fn with_attachment_reader(
        mut self,
        reader: std::sync::Arc<dyn talos_agent::AttachmentReader>,
    ) -> Self {
        self.attachment_reader = Some(reader);
        self
    }
}

impl<P: AcpLaunch> AgentProvider for AcpProvider<P> {
    type Session = AcpSession<P>;

    fn capabilities(&self) -> &AgentCapabilities {
        &self.capabilities
    }

    async fn session(
        &self,
        context: AgentSessionContext,
        control: AgentOperationControl,
        activity: talos_agent::AgentSessionActivitySink,
    ) -> AgentResult<Self::Session> {
        Ok(AcpSession {
            launch: PhantomData,
            control,
            binding_file: binding::path(&self.state_root, P::EXECUTABLE, &context),
            live: Mutex::new(None),
            interactions: Mutex::new(None),
            activity,
            attachment_reader: self.attachment_reader.clone(),
            output_store: self.output_store.clone(),
            resource_resolver: self.resource_resolver.clone(),
            trusted_context_source: self.trusted_context_source.clone(),
        })
    }

    async fn shutdown(&self, _: AgentOperationControl) -> AgentResult<()> {
        Ok(())
    }
}

struct LiveSession {
    cwd: PathBuf,
    peer: std::sync::Arc<Peer>,
}

/// One lazy ACP session handle. The owning Harness serializes Turn and maintenance operations.
pub struct AcpSession<P> {
    launch: PhantomData<P>,
    control: AgentOperationControl,
    binding_file: PathBuf,
    live: Mutex<Option<LiveSession>>,
    interactions: Mutex<Option<std::sync::Arc<activity::Activity>>>,
    activity: talos_agent::AgentSessionActivitySink,
    attachment_reader: Option<std::sync::Arc<dyn talos_agent::AttachmentReader>>,
    output_store: Option<std::sync::Arc<dyn talos_tools::ToolImageStore>>,
    resource_resolver: Option<AcpResourceResolver>,
    trusted_context_source: Option<AcpTrustedContextSource>,
}

impl<P: AcpLaunch> AgentSession for AcpSession<P> {
    async fn turn(&self, params: SessionTurnParams) -> AgentResult<SessionTurnResult> {
        let cwd = params
            .context
            .working_directory
            .clone()
            .unwrap_or_else(|| params.context.session.workspace.root.clone());
        if !cwd.is_absolute() {
            return Err(TalosError::new(
                ErrorCode::InvalidPath,
                "External Agent working directory must be absolute",
            ));
        }

        let mut live = self.live.lock().await;
        if live
            .as_ref()
            .is_some_and(|session| session.peer.is_terminated())
        {
            live.take();
        }
        if let Some(session) = live.as_ref() {
            binding::require_same_cwd(&session.cwd, &cwd)?;
        }
        let session = match live.take() {
            Some(session) => session,
            None => {
                if params.context.working_directory.is_none() {
                    talos_fs::create_directory(&cwd, /*recursive*/ true)?;
                }
                let stored = Binding::load(&self.binding_file)?;
                if let Some(binding) = &stored {
                    binding::require_same_cwd(&binding.cwd, &cwd)?;
                } else if params
                    .context
                    .history_cursor
                    .as_ref()
                    .is_some_and(|cursor| cursor.completed_turn_id.is_some())
                {
                    return Err(TalosError::new(
                        ErrorCode::ProviderUnavailable,
                        "The external Agent session binding is missing",
                    ));
                }
                let activity = std::sync::Arc::new(activity::Activity::new(
                    self.activity.clone(),
                    self.control.clone(),
                    std::sync::Arc::new(output::Output::new(
                        self.output_store.clone(),
                        params.context.session.workspace.user_id.clone(),
                    )),
                ));
                *self.interactions.lock().await = Some(activity.clone());
                activity.begin_turn(&params.context.turn_id).await;
                let trusted_context = match &self.trusted_context_source {
                    Some(source) => source(params.context.clone()).await?,
                    None => AcpTrustedContext {
                        system_prompt_append: None,
                        additional_directories: Vec::new(),
                    },
                };
                let cancellation = params.control.cancellation();
                let peer = tokio::select! {
                    biased;
                    _ = cancellation.requested() => return Err(cancelled()),
                    result = Peer::start::<P>(cwd.clone(), stored.as_ref().map(|binding| binding.session.clone()), &self.control, activity, params.context.clone(), self.resource_resolver.clone(), trusted_context) => result?,
                };
                if stored.is_none() {
                    Binding {
                        cwd: cwd.clone(),
                        session: peer.session_id(),
                    }
                    .save(&self.binding_file)?;
                }
                LiveSession {
                    cwd,
                    peer: std::sync::Arc::new(peer),
                }
            }
        };
        let peer = session.peer.clone();
        *live = Some(session);
        drop(live);
        let (result, reusable) =
            turn::execute(&peer, params, self.attachment_reader.as_deref()).await;
        if !reusable {
            self.live.lock().await.take();
        }
        result
    }

    async fn respond_activity(
        &self,
        action_id: String,
        response: talos_types::UserActionResponse,
    ) -> AgentResult<()> {
        let activity = self.interactions.lock().await.clone().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "External Agent interaction connection is unavailable",
            )
        })?;
        activity.respond(action_id, response).await
    }

    async fn cancel_activity(
        &self,
        target: talos_agent_api::AgentActivityTarget,
    ) -> AgentResult<()> {
        let peer = self
            .live
            .lock()
            .await
            .as_ref()
            .map(|session| session.peer.clone())
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "External Agent activity connection is unavailable",
                )
            })?;
        peer.cancel_activity(target).await
    }

    async fn compact(&self, _: SessionCompactionParams) -> AgentResult<SessionCompactionResult> {
        Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "External Agent sessions do not support Talos context compaction",
        ))
    }

    async fn clear(&self, _: AgentOperationControl) -> AgentResult<()> {
        self.close_live().await?;
        talos_fs::remove_file(&self.binding_file)
    }

    async fn close(&self, _: AgentOperationControl) -> AgentResult<()> {
        self.close_live().await
    }
}

impl<P> AcpSession<P> {
    async fn close_live(&self) -> AgentResult<()> {
        if let Some(session) = self.live.lock().await.take() {
            self.interactions.lock().await.take();
            match std::sync::Arc::try_unwrap(session.peer) {
                Ok(peer) => peer.close().await?,
                Err(_) => {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "External Agent activity is still in use",
                    ))
                }
            }
        }
        Ok(())
    }
}

fn cancelled() -> TalosError {
    TalosError::new(
        ErrorCode::Cancelled,
        "The external Agent turn was cancelled",
    )
}
