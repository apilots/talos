//! Worker-side ACP execution behind the Talos Agent Provider SPI.

mod binding;
mod protocol;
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
}

impl<P: AcpLaunch> AcpProvider<P> {
    /// Keep vendor session bindings in the owning Worker's private state directory.
    pub fn new(state_root: PathBuf) -> Self {
        Self {
            launch: PhantomData,
            capabilities: AgentCapabilities::default(),
            state_root,
        }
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
    ) -> AgentResult<Self::Session> {
        Ok(AcpSession {
            launch: PhantomData,
            control,
            binding_file: binding::path(&self.state_root, P::EXECUTABLE, &context),
            live: Mutex::new(None),
        })
    }

    async fn shutdown(&self, _: AgentOperationControl) -> AgentResult<()> {
        Ok(())
    }
}

struct LiveSession {
    cwd: PathBuf,
    peer: Peer,
}

/// One lazy ACP session handle. The owning Harness serializes Turn and maintenance operations.
pub struct AcpSession<P> {
    launch: PhantomData<P>,
    control: AgentOperationControl,
    binding_file: PathBuf,
    live: Mutex<Option<LiveSession>>,
}

impl<P: AcpLaunch> AgentSession for AcpSession<P> {
    async fn turn(&self, params: SessionTurnParams) -> AgentResult<SessionTurnResult> {
        if params.context.permission_mode != talos_types::UserPermissionMode::FullAccess {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "This external Agent supports only the Full Access permission mode",
            ));
        }
        let contents = turn::prompt_text(&params.initial_input)?;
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
                let cancellation = params.control.cancellation();
                let peer = tokio::select! {
                    biased;
                    _ = cancellation.requested() => return Err(cancelled()),
                    result = Peer::start::<P>(cwd.clone(), stored.as_ref().map(|binding| binding.session.clone()), &self.control) => result?,
                };
                if stored.is_none() {
                    Binding {
                        cwd: cwd.clone(),
                        session: peer.session_id(),
                    }
                    .save(&self.binding_file)?;
                }
                LiveSession { cwd, peer }
            }
        };
        let (result, reusable) = turn::execute(&session.peer, params, contents).await;
        if reusable {
            *live = Some(session);
        }
        result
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
            session.peer.close().await?;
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
