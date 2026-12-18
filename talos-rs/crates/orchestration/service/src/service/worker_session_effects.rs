//! Operations on lease-authorized product records. These are storage, admission
//! and projection effects only; the Worker owns every decision to call them.
use super::TalosService;
use std::path::PathBuf;
use talos_agent_api::{AgentInterruptOutcome, SystemNoticeContent, TimelineSystemNotice};
use talos_error::{TalosError, TalosResult};
use talos_store::session::{AgentActiveTurnRecord, SessionRecord};
use talos_types::{
    AgentUserContent, AgentUserInput, ModelSelection, SessionConfigOverridePolicy, SessionPatch,
    SessionTreeIdentity, StartTurnRequest,
};

pub enum WorkerSessionEffect {
    CountChildren(u32),
    DeleteChild,
    SetChildModel(ModelSelection),
    ResolveDirectory,
    RefreshActiveTurn,
    SettleIdleTurn,
    StartTurn(String),
    MessageTurn { turn_id: String, text: String },
    InterruptTurn(String),
    PublishNotice(TimelineSystemNotice),
}
pub enum WorkerSessionEffectResult {
    Done,
    ChildCount(u32),
    Binding(Option<Box<SessionRecord>>),
    Directory(Option<PathBuf>),
    ActiveTurn(Option<AgentActiveTurnRecord>),
    StartedTurnId(String),
    Interrupted(AgentInterruptOutcome),
}

impl TalosService {
    /// The caller has verified the live Worker lease against the saved Session.
    pub async fn apply_worker_session_effect(
        &self,
        record: SessionRecord,
        operation: WorkerSessionEffect,
    ) -> TalosResult<WorkerSessionEffectResult> {
        use WorkerSessionEffect as E;
        use WorkerSessionEffectResult as R;
        let id = &record.id;
        Ok(match operation {
            E::CountChildren(limit) => R::ChildCount(
                self.sessions
                    .list_subagent_tree_records(id.clone(), Some(limit.min(1024) as usize))
                    .await?
                    .len() as u32,
            ),
            E::DeleteChild => {
                let _pin = self.turns.pin_session(id)?;
                if self.turns.refresh_active_turn(&record).await?.is_some() {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::ActiveTurnRunning,
                        "Cannot delete an active child Session.",
                    ));
                }
                self.turns.settle_pending_if_idle(id).await?;
                self.sessions.delete_subagent_session(record).await?;
                R::Done
            }
            E::SetChildModel(model) => {
                if !matches!(&record.tree_identity, SessionTreeIdentity::Subagent { .. }) {
                    return Err(TalosError::authorization_denied());
                }
                R::Binding(
                    self.sessions
                        .patch_session(
                            record,
                            SessionPatch {
                                conf: Some(
                                    SessionConfigOverridePolicy::single_model_selection_conf(
                                        &model,
                                    ),
                                ),
                                ..Default::default()
                            },
                        )
                        .await?
                        .map(Box::new),
                )
            }
            E::ResolveDirectory => {
                R::Directory(self.sessions.resolve_unbound_directory(&record).await?)
            }
            E::RefreshActiveTurn => R::ActiveTurn(self.turns.refresh_active_turn(&record).await?),
            E::SettleIdleTurn => {
                self.turns.settle_pending_if_idle(id).await?;
                R::Done
            }
            E::StartTurn(text) => {
                let request = StartTurnRequest {
                    agent_id: None,
                    git_placement: None,
                    node_id: None,
                    session_id: id.clone(),
                    input: AgentUserInput {
                        content: vec![AgentUserContent::Text { text }],
                    },
                    model_selection: None,
                    user_permission_mode: None,
                    project_id: None,
                    current_directory: None,
                    client_request_id: None,
                };
                let agent_id = record.agent_id.clone();
                let owner = self.turns.clone();
                let accepted =
                    crate::turn::await_admission(self.turns.track_admission()?, async move {
                        owner
                            .submit_subagent_turn_owned(record, request, agent_id)
                            .await
                    })
                    .await?;
                R::StartedTurnId(accepted.turn_id)
            }
            E::MessageTurn { turn_id, text } => {
                let agent_id = record.agent_id.clone();
                self.turns
                    .submit_subagent_message(record, turn_id, agent_id, text)
                    .await?;
                R::Done
            }
            E::InterruptTurn(turn_id) => R::Interrupted(
                self.turns
                    .interrupt_canonical_turn(&record, &turn_id)
                    .await?,
            ),
            E::PublishNotice(notice) => {
                // Only allow the Worker-produced card here, not arbitrary product notices.
                if notice.identity.session_id != *id
                    || !matches!(&record.tree_identity, SessionTreeIdentity::Primary)
                    || !matches!(&notice.notice.content, SystemNoticeContent::SwarmCard(_))
                {
                    return Err(TalosError::authorization_denied());
                }
                self.events
                    .event_service_arc()
                    .publish_notice(notice)
                    .await?;
                R::Done
            }
        })
    }
}
