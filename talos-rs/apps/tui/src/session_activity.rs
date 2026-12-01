//! Observe Session actions without changing input focus or creating a new Turn.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use talos_sdk::{AgentSessionActivityEvent, TalosResult, UserActionState};
use tokio::task::JoinHandle;

use crate::TuiApp;

#[derive(Default)]
pub(crate) struct SessionActivityState {
    session_id: Option<String>,
    pub(crate) latest: Option<AgentSessionActivityEvent>,
    pub(crate) picker: Option<crate::session_activity_controls::ActivityPickerState>,
    pub(crate) details: Option<crate::session_activity_details::ActivityDetailsState>,
    task: Option<JoinHandle<TalosResult<Option<AgentSessionActivityEvent>>>>,
    next_poll: Option<Instant>,
    last_error: Option<String>,
}

impl SessionActivityState {
    pub(crate) fn observation_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }
    fn fail_observation(&mut self, message: String) {
        self.last_error = Some(message.clone());
        if let Some(picker) = self.picker.as_mut() {
            picker.invalidate_observation(message);
        }
    }
    pub(crate) fn request_refresh(&mut self) {
        self.next_poll = None;
    }
}

impl Drop for SessionActivityState {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl TuiApp {
    pub(crate) fn handle_session_activity_shortcut(&mut self, key_event: KeyEvent) -> Option<bool> {
        if key_event.code == KeyCode::F(8) {
            self.open_session_activity_action();
            return Some(false);
        }
        if key_event.code == KeyCode::F(9) {
            self.toggle_session_activity_picker();
            return Some(false);
        }
        if key_event.code == KeyCode::F(10) {
            self.toggle_session_activity_details();
            return Some(false);
        }
        if self.session_activity.details.is_some() {
            use crate::session_activity_details::ActivityDetailsScroll;
            match key_event.code {
                KeyCode::Esc => self.session_activity.details = None,
                KeyCode::PageUp => {
                    self.scroll_session_activity_details(ActivityDetailsScroll::PageUp)
                }
                KeyCode::PageDown => {
                    self.scroll_session_activity_details(ActivityDetailsScroll::PageDown)
                }
                KeyCode::Up => self.scroll_session_activity_details(ActivityDetailsScroll::LineUp),
                KeyCode::Down => {
                    self.scroll_session_activity_details(ActivityDetailsScroll::LineDown)
                }
                KeyCode::Home => self.scroll_session_activity_details(ActivityDetailsScroll::Start),
                KeyCode::End => self.scroll_session_activity_details(ActivityDetailsScroll::End),
                KeyCode::Char('c') if key_event.modifiers.contains(KeyModifiers::CONTROL) => {
                    return Some(true);
                }
                _ => {}
            }
            return Some(false);
        }
        if key_event.code == KeyCode::Esc
            && self
                .pending_user_action
                .as_ref()
                .is_some_and(|action| action.activity_generation.is_some() && !action.submitting)
        {
            self.pending_user_action = None;
            self.show_status_hint(
                "Agent request remains pending. Press F8 to reopen it.",
                Duration::from_secs(3),
            );
            return Some(false);
        }
        None
    }

    pub(crate) fn pending_session_action_count(&self) -> usize {
        self.session_activity
            .latest
            .as_ref()
            .filter(|snapshot| {
                self.session_id.as_deref() == Some(snapshot.cursor.session_id.as_str())
            })
            .map_or(0, |snapshot| {
                snapshot
                    .activity
                    .pending_actions
                    .iter()
                    .filter(|action| action.state == UserActionState::Pending)
                    .count()
            })
    }
    pub(crate) async fn poll_session_activity(&mut self) {
        if self.session_activity.session_id != self.session_id {
            self.session_activity = Default::default();
            self.session_activity.session_id = self.session_id.clone();
            if self
                .pending_user_action
                .as_ref()
                .is_some_and(|action| action.activity_generation.is_some())
            {
                self.pending_user_action = None;
            }
        }
        if self
            .session_activity
            .task
            .as_ref()
            .is_some_and(JoinHandle::is_finished)
        {
            let result = self
                .session_activity
                .task
                .take()
                .expect("finished activity poll")
                .await;
            match result {
                Ok(Ok(snapshot)) => {
                    let previous = self
                        .session_activity
                        .latest
                        .as_ref()
                        .map(|snapshot| {
                            snapshot
                                .activity
                                .pending_actions
                                .iter()
                                .map(|action| action.action_id.clone())
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    let pending = snapshot
                        .as_ref()
                        .map(|snapshot| {
                            snapshot
                                .activity
                                .pending_actions
                                .iter()
                                .filter(|action| action.state == UserActionState::Pending)
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    if pending
                        .iter()
                        .any(|action| !previous.contains(&action.action_id))
                    {
                        self.show_status_hint(
                            "Agent requires input. Press F8 to review its requests.",
                            Duration::from_secs(8),
                        );
                    }
                    if self.pending_user_action.as_ref().is_some_and(|action| {
                        action.activity_generation.is_some()
                            && !pending
                                .iter()
                                .any(|pending| pending.action_id == action.action.action_id)
                    }) {
                        self.pending_user_action = None;
                    }
                    if let Some(picker) = self.session_activity.picker.as_mut() {
                        picker.refresh(snapshot.as_ref());
                    }
                    self.session_activity.latest = snapshot;
                    self.session_activity.last_error = None;
                }
                Ok(Err(error)) => {
                    if self.session_activity.last_error.is_none() {
                        tracing::warn!(error = ?error, "Session activity observation failed");
                    }
                    self.session_activity
                        .fail_observation(error.to_api_error().message);
                }
                Err(error) => {
                    tracing::error!(error = ?error, "Session activity observation task stopped");
                    self.session_activity
                        .fail_observation("Session activity observation stopped.".into());
                }
            }
        }
        if self.session_activity.task.is_some()
            || self
                .session_activity
                .next_poll
                .is_some_and(|next| Instant::now() < next)
        {
            return;
        }
        let (Some(client), Some(session_id)) =
            (self.gateway_client.clone(), self.session_id.clone())
        else {
            return;
        };
        self.session_activity.next_poll = Some(Instant::now() + Duration::from_secs(1));
        self.session_activity.task = Some(tokio::spawn(async move {
            client.read_session_activity(&session_id).await
        }));
    }

    pub(crate) fn open_session_activity_action(&mut self) {
        if self.session_activity.details.is_some()
            || self.session_activity.picker.is_some()
            || self.pending_user_action.is_some()
            || self.model_picker.is_some()
            || self.permission_picker.is_some()
            || self.session_picker.is_some()
        {
            return;
        }
        let Some(snapshot) = &self.session_activity.latest else {
            let message = self
                .session_activity
                .last_error
                .clone()
                .unwrap_or_else(|| "No pending Agent requests.".into());
            self.show_status_hint(message, Duration::from_secs(3));
            return;
        };
        if self.session_id.as_deref() != Some(snapshot.cursor.session_id.as_str()) {
            return;
        }
        let Some(action) = snapshot
            .activity
            .pending_actions
            .iter()
            .find(|action| action.state == UserActionState::Pending)
        else {
            self.show_status_hint("No pending Agent requests.", Duration::from_secs(3));
            return;
        };
        let mut state = crate::user_action::PendingActionState::new(String::new(), action.clone());
        state.activity_generation = Some(snapshot.cursor.generation);
        self.pending_user_action = Some(state);
    }
}

#[cfg(test)]
#[path = "session_activity_tests.rs"]
mod tests;
