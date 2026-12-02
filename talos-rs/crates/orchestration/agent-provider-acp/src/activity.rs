mod interactions;
mod legacy;
mod messages;
mod native_cursors;
mod native_management;
mod ownership;

use agent_client_protocol::{schema::MaybeUndefined, v2::schema::*};
use interactions::PendingInteraction;
use messages::{trim as trim_messages, update as messages};
use talos_agent::{AgentResult, AgentSessionActivitySink};
use talos_agent_api::*;
use tokio::sync::Mutex;

use crate::entities::Entities;

pub(crate) struct Activity {
    state: Mutex<State>,
    sink: AgentSessionActivitySink,
    root: std::sync::OnceLock<String>,
    control: talos_agent::AgentOperationControl,
    pub(crate) output: std::sync::Arc<crate::output::Output>,
}

#[derive(Default)]
struct State {
    snapshot: AgentSessionActivity,
    ownership: ownership::Ownership,
    dirty_messages: bool,
    native_cursors: native_cursors::NativeCursors,
    entities: Entities,
    legacy_tools: std::collections::HashMap<String, agent_client_protocol::v1::schema::ToolCall>,
    children: std::collections::HashMap<String, Entities>,
    interactions: std::collections::HashMap<String, PendingInteraction>,
}

impl Activity {
    pub(crate) async fn begin_turn(&self, turn_id: &str) {
        self.state.lock().await.ownership.begin_turn(turn_id);
    }

    pub(crate) async fn begin_replay(&self) {
        self.state.lock().await.ownership.begin_replay();
    }

    pub(crate) async fn end_turn(&self) -> AgentResult<()> {
        let mut state = self.state.lock().await;
        state.ownership.end_turn();
        if state.dirty_messages {
            self.sink.record(state.snapshot.clone()).await?;
            state.dirty_messages = false;
        }
        Ok(())
    }

    pub(crate) async fn should_forward(&self, notification: &UpdateSessionNotification) -> bool {
        let Some(root) = self.root.get() else {
            return false;
        };
        self.state
            .lock()
            .await
            .ownership
            .should_forward(notification, root)
    }

    pub(crate) async fn require_tool_context(
        &self,
        session_id: &str,
        tool_call_id: Option<&str>,
        current_turn_id: &str,
    ) -> AgentResult<()> {
        let root = self.root.get().ok_or_else(|| {
            talos_error::TalosError::new(
                talos_error::ErrorCode::PermissionDenied,
                "External tool scope has no active session",
            )
        })?;
        self.state.lock().await.ownership.require_tool_context(
            root,
            session_id,
            tool_call_id,
            current_turn_id,
        )
    }

    pub(crate) fn new(
        sink: AgentSessionActivitySink,
        control: talos_agent::AgentOperationControl,
        output: std::sync::Arc<crate::output::Output>,
    ) -> Self {
        Self {
            state: Mutex::new(State::default()),
            sink,
            root: std::sync::OnceLock::new(),
            control,
            output,
        }
    }

    pub(crate) async fn require_session(&self, session_id: Option<&str>) -> AgentResult<()> {
        let session_id = session_id.ok_or_else(|| {
            talos_error::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "External tools require a Session scope",
            )
        })?;
        if self.root.get().is_none() {
            self.bind(session_id.to_owned())?;
        }
        if self.root.get().is_some_and(|root| root == session_id)
            || self
                .state
                .lock()
                .await
                .snapshot
                .children
                .iter()
                .any(|child| child.session_id == session_id)
        {
            return Ok(());
        }
        Err(talos_error::TalosError::new(
            talos_error::ErrorCode::PermissionDenied,
            "External tool scope does not belong to this Session",
        ))
    }

    pub(crate) async fn is_child(&self, session: &SessionId) -> bool {
        self.state
            .lock()
            .await
            .snapshot
            .children
            .iter()
            .any(|child| child.session_id == session.0.as_ref())
    }

    pub(crate) async fn require_quiescent(&self) -> AgentResult<()> {
        native_management::require_quiescent(&self.state.lock().await.snapshot)
    }

    pub(crate) async fn is_foreground_running(&self) -> bool {
        matches!(
            self.state.lock().await.snapshot.foreground,
            AgentForegroundState::Running | AgentForegroundState::RequiresAction
        )
    }

    pub(crate) async fn connected(&self) -> AgentResult<()> {
        let mut state = self.state.lock().await;
        state.snapshot.connection = AgentSessionConnectionState::Connected;
        self.sink.record(state.snapshot.clone()).await.map(|_| ())
    }

    pub(crate) fn is_root(&self, session: &SessionId) -> bool {
        self.root
            .get()
            .is_some_and(|root| root == session.0.as_ref())
    }

    pub(crate) fn bind(&self, root: String) -> AgentResult<()> {
        if self.root.get_or_init(|| root.clone()) != &root {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::ProviderUnavailable,
                "The external Agent changed its active session identity",
            ));
        }
        Ok(())
    }

    pub(crate) async fn update(&self, notification: &UpdateSessionNotification) -> AgentResult<()> {
        if self.root.get().is_none() {
            self.bind(notification.session_id.0.to_string())?;
        }
        let root = self.root.get().expect("bound ACP session");
        let mut state = self.state.lock().await;
        state.snapshot.connection = AgentSessionConnectionState::Connected;
        let parent = (notification.session_id.0.as_ref() != root)
            .then(|| notification.session_id.0.to_string());
        if let Some(parent) = &parent {
            if !state
                .snapshot
                .children
                .iter()
                .any(|child| child.session_id == *parent)
            {
                return Err(talos_error::TalosError::new(
                    talos_error::ErrorCode::ProviderUnavailable,
                    "The external Agent sent an update for an unannounced child session",
                ));
            }
        }
        state.ownership.observe(notification, root)?;
        if parent.is_none() {
            if let SessionUpdate::CursorUpdate(update) = &notification.update {
                state.native_cursors.update(update)?;
            }
        }
        let defer_text_chunk = parent.is_none()
            && state.ownership.should_forward(notification, root)
            && matches!(
                &notification.update,
                SessionUpdate::AgentMessageChunk(ContentChunk {
                    content: ContentBlock::Text(_),
                    ..
                }) | SessionUpdate::AgentThoughtChunk(ContentChunk {
                    content: ContentBlock::Text(_),
                    ..
                })
            );
        if let SessionUpdate::SubagentUpdate(update) = &notification.update {
            let id = update.session_id.0.to_string();
            if &id == root {
                return Err(talos_error::TalosError::new(
                    talos_error::ErrorCode::ProviderUnavailable,
                    "The external Agent announced its root session as a child",
                ));
            }
            let index = match state
                .snapshot
                .children
                .iter()
                .position(|child| child.session_id == id)
            {
                Some(index) => index,
                None => {
                    state.snapshot.children.push(AgentSessionChild {
                        session_id: id,
                        parent_session_id: parent.clone(),
                        messages: Vec::new(),
                        messages_truncated: false,
                        tools: Vec::new(),
                        terminals: Vec::new(),
                        background: None,
                        presentation: Default::default(),
                        title: None,
                        foreground: AgentForegroundState::Unknown,
                        background_running: None,
                        cancellable: false,
                    });
                    state.snapshot.children.len() - 1
                }
            };
            let child = &mut state.snapshot.children[index];
            if child.parent_session_id != parent {
                return Err(talos_error::TalosError::new(
                    talos_error::ErrorCode::ProviderUnavailable,
                    "The external Agent changed a child session's parent",
                ));
            }
            patch(&mut child.title, &update.title);
            match &update.state {
                MaybeUndefined::Value(update) => {
                    child.foreground = foreground(update);
                    child.background = background(update);
                    child.background_running = child
                        .background
                        .as_ref()
                        .map(|background| !background.is_empty());
                }
                MaybeUndefined::Null => {
                    child.foreground = AgentForegroundState::Unknown;
                    child.background = None;
                    child.background_running = None;
                }
                MaybeUndefined::Undefined => {}
            }
            match &update.capabilities {
                MaybeUndefined::Value(capabilities) => {
                    child.cancellable = capabilities.cancel.is_some()
                }
                MaybeUndefined::Null => child.cancellable = false,
                MaybeUndefined::Undefined => {}
            }
        } else if let Some(parent) = parent {
            let State {
                snapshot, children, ..
            } = &mut *state;
            let child = snapshot
                .children
                .iter_mut()
                .find(|child| child.session_id == parent)
                .expect("announced child");
            crate::presentation::update(
                &notification.update,
                &mut child.presentation,
                &self.output,
            )
            .await?;
            if let SessionUpdate::StateUpdate(update) = &notification.update {
                child.foreground = foreground(update);
                child.background = background(update);
                child.background_running = child.background.as_ref().map(|work| !work.is_empty());
            } else if !messages(&notification.update, &mut child.messages, &self.output).await? {
                children
                    .entry(parent)
                    .or_default()
                    .update(
                        &notification.update,
                        &mut child.tools,
                        &mut child.terminals,
                        &self.output,
                    )
                    .await?;
            }
        } else if let SessionUpdate::StateUpdate(update) = &notification.update {
            crate::presentation::update(
                &notification.update,
                &mut state.snapshot.presentation,
                &self.output,
            )
            .await?;
            state.snapshot.foreground = foreground(update);
            state.snapshot.background = background(update);
        } else {
            let State {
                snapshot, entities, ..
            } = &mut *state;
            let presented = crate::presentation::update(
                &notification.update,
                &mut snapshot.presentation,
                &self.output,
            )
            .await?;
            let messaged =
                messages(&notification.update, &mut snapshot.messages, &self.output).await?;
            if !entities
                .update(
                    &notification.update,
                    &mut snapshot.tools,
                    &mut snapshot.terminals,
                    &self.output,
                )
                .await?
                && !presented
                && !messaged
            {
                return Ok(());
            }
        }
        if defer_text_chunk {
            messages::trim_root(&mut state.snapshot);
            state.dirty_messages = true;
            return Ok(());
        }
        state.trim_finished();
        self.sink.record(state.snapshot.clone()).await?;
        state.dirty_messages = false;
        Ok(())
    }
}

fn foreground(state: &StateUpdate) -> AgentForegroundState {
    match state {
        StateUpdate::Running(_) => AgentForegroundState::Running,
        StateUpdate::Idle(_) => AgentForegroundState::Idle,
        StateUpdate::RequiresAction(_) => AgentForegroundState::RequiresAction,
        _ => AgentForegroundState::Unknown,
    }
}

pub(crate) fn patch<T: Clone>(current: &mut Option<T>, patch: &MaybeUndefined<T>) {
    match patch {
        MaybeUndefined::Value(value) => *current = Some(value.clone()),
        MaybeUndefined::Null => *current = None,
        MaybeUndefined::Undefined => {}
    }
}

impl State {
    fn trim_finished(&mut self) {
        messages::trim_root(&mut self.snapshot);
        let text_blocks = self
            .snapshot
            .children
            .iter()
            .flat_map(|child| &child.messages)
            .flat_map(|message| &message.blocks)
            .filter(|block| {
                matches!(
                    block,
                    AgentMessageBlockContent::AssistantText(_)
                        | AgentMessageBlockContent::Reasoning(_)
                        | AgentMessageBlockContent::UserContent(
                            talos_types::AgentUserContent::Text { .. }
                        )
                )
            })
            .count();
        let text_limit = (256 * 1024 / text_blocks.max(1)).clamp(1024, 64 * 1024);
        for child in &mut self.snapshot.children {
            trim_messages(
                &mut child.messages,
                &mut child.messages_truncated,
                16,
                text_limit,
            );
        }
        if self.snapshot.pending_actions.len() > 64 {
            self.snapshot.pending_actions.retain(|action| {
                matches!(
                    action.state,
                    talos_types::UserActionState::Pending
                        | talos_types::UserActionState::ResponseAccepted
                )
            });
        }
        let background = self.snapshot.background.as_deref().unwrap_or_default();
        let related = self
            .snapshot
            .children
            .iter()
            .flat_map(|child| {
                child.parent_session_id.iter().cloned().chain(
                    child
                        .background
                        .iter()
                        .flatten()
                        .filter_map(|work| match work {
                            AgentBackgroundWork::Child { session_id } => Some(session_id.clone()),
                            _ => None,
                        }),
                )
            })
            .collect::<std::collections::HashSet<_>>();
        while self.snapshot.tools.len()
            + self.snapshot.terminals.len()
            + self.snapshot.children.len()
            > 128
            || serde_json::to_vec(&self.snapshot).is_ok_and(|bytes| bytes.len() > 1024 * 1024)
        {
            if let Some(index) = self.snapshot.tools.iter().position(|tool| tool.status.is_terminal() && !background.iter().any(|work| matches!(work, AgentBackgroundWork::ToolCall { tool_call_id } if *tool_call_id == tool.tool_call_id))) {
                self.snapshot.tools.remove(index);
            } else if let Some(index) = self.snapshot.terminals.iter().position(|terminal| terminal.exit_status.is_some() && !background.iter().any(|work| matches!(work, AgentBackgroundWork::Terminal { terminal_id } if *terminal_id == terminal.terminal_id))) {
                self.snapshot.terminals.remove(index);
            } else if let Some(index) = self.snapshot.children.iter().position(|child| !related.contains(&child.session_id) && child.foreground == AgentForegroundState::Idle && child.background_running == Some(false) && !background.iter().any(|work| matches!(work, AgentBackgroundWork::Child { session_id } if *session_id == child.session_id))) {
                self.snapshot.children.remove(index);
            } else { break; }
        }
        self.entities
            .retain(&self.snapshot.tools, &self.snapshot.terminals);
        self.legacy_tools.retain(|id, _| {
            self.snapshot
                .tools
                .iter()
                .any(|tool| &tool.tool_call_id == id)
        });
        self.children.retain(|id, entities| {
            if let Some(child) = self
                .snapshot
                .children
                .iter()
                .find(|child| child.session_id == *id)
            {
                entities.retain(&child.tools, &child.terminals);
                true
            } else {
                false
            }
        });
    }
}

pub(crate) fn background(state: &StateUpdate) -> Option<Vec<AgentBackgroundWork>> {
    state.background().map(|work| {
        work.iter()
            .map(|work| match work {
                BackgroundWork::ToolCall(work) => AgentBackgroundWork::ToolCall {
                    tool_call_id: work.tool_call_id.0.to_string(),
                },
                BackgroundWork::Terminal(work) => AgentBackgroundWork::Terminal {
                    terminal_id: work.terminal_id.0.to_string(),
                },
                BackgroundWork::Subagent(work) => AgentBackgroundWork::Child {
                    session_id: work.session_id.0.to_string(),
                },
                BackgroundWork::Other(work) => AgentBackgroundWork::Other {
                    kind: work.kind.clone(),
                },
                _ => AgentBackgroundWork::Other {
                    kind: "unknown".into(),
                },
            })
            .collect()
    })
}
