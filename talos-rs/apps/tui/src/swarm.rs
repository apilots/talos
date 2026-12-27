//! Explicit composer commands only. A Talos start must never also send a Turn.
use crate::TuiApp;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::time::Duration;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::swarm::{
    OwnerAction, PlanDecision, SwarmDecideRequest, SwarmListRequest, SwarmStartRequest,
    TaskSnapshot, TaskStatus,
};
use uuid::Uuid;

#[derive(Default)]
pub(crate) struct SwarmState {
    draft: Option<SwarmDraft>,
    review: Option<SwarmDecideRequest>,
}

enum SwarmDraft {
    ChooseRoute,
    Objective,
    Retry(SwarmStartRequest),
}

impl SwarmState {
    pub(super) fn reset_draft(&mut self) {
        self.draft = None;
    }
}

impl TuiApp {
    pub(super) fn is_swarm_input(&self) -> bool {
        self.editing_queue_message_id.is_none()
            && self.automation_edit.is_none()
            && self.selected_skills.is_empty()
            && self.pasted_image_attachments.is_empty()
            && self.input_history.selected_position().is_none()
            && matches!(
                self.input_buffer.split_whitespace().next(),
                Some("/swarm" | "/swarms")
            )
    }

    pub(super) async fn submit_swarm(&mut self) -> TalosResult<()> {
        let text = self.compose_user_input_text()?;
        let Some(session_id) = self.session_id.clone() else {
            return self.swarm_unavailable(text).await;
        };
        let Some(client) = self.gateway_client.clone() else {
            return self.swarm_unavailable(text).await;
        };
        let (command, args) = text.split_once(char::is_whitespace).unwrap_or((&text, ""));
        let args = args.trim();
        if command == "/swarm" {
            match &self.swarm.draft {
                Some(SwarmDraft::Objective) => return self.start_swarm_plan(args).await,
                Some(SwarmDraft::Retry(request))
                    if request.session_id == session_id && request.objective == args =>
                {
                    return self.start_swarm_plan(args).await;
                }
                _ => {}
            }
        }
        let catalog = client
            .list_swarms(SwarmListRequest {
                session_id: session_id.clone(),
            })
            .await?;
        if !catalog.enabled {
            return self.swarm_unavailable(text).await;
        }
        if command == "/swarms" {
            self.reset_input();
            self.swarm.review = None;
            if args.is_empty() {
                let mut lines = vec!["Swarm tasks · /swarms <task ID> to review".to_string()];
                lines.extend(catalog.tasks.iter().map(|task| {
                    format!("{} · {:?} · {}", task.task_id, task.status, task.objective)
                }));
                self.push_system_notice(lines.join("\n"));
            } else if let Some(task) = catalog.tasks.iter().find(|t| t.task_id == args) {
                if task.latest_seq > 0 {
                    let page = client
                        .list_swarm_board(talos_sdk::SwarmBoardListRequest {
                            session_id: session_id.clone(),
                            task_id: task.task_id.clone(),
                            page: talos_types::swarm::BoardPageRequest {
                                limit: Some(5),
                                ..Default::default()
                            },
                        })
                        .await?;
                    for post in page.posts {
                        self.push_system_notice(format!(
                            "Board #{} · {} · {}",
                            post.seq,
                            post.sender,
                            post.body.replace(char::is_control, " ")
                        ));
                    }
                }
                self.preview_swarm(session_id, task, true);
            } else {
                self.push_system_notice("Unknown task. Run /swarms to list this Session's tasks.");
            }
        } else if self.native_session {
            // Native Sessions expose no authoritative slash catalog. Always disambiguate.
            self.swarm.draft = Some(SwarmDraft::ChooseRoute);
            self.show_status_hint(
                "Swarm · T for Talos, P for Provider, Esc to cancel",
                Duration::from_secs(30),
            );
        } else {
            self.start_swarm_plan(args).await?;
        }
        Ok(())
    }

    async fn swarm_unavailable(&mut self, text: String) -> TalosResult<()> {
        if self.native_session {
            self.submit_composed_message(text, Vec::new(), Vec::new())
                .await?;
        } else {
            self.push_system_notice("Swarm is unavailable. Choose an eligible Standard Session.");
        }
        Ok(())
    }

    async fn start_swarm_plan(&mut self, objective: &str) -> TalosResult<()> {
        if objective.is_empty() {
            self.reset_input();
            self.swarm.draft = Some(SwarmDraft::Objective);
            self.insert_text("/swarm ");
            self.show_status_hint(
                "Enter a Swarm objective · Esc to cancel",
                Duration::from_secs(30),
            );
            return Ok(());
        }
        let session_id = self
            .session_id
            .clone()
            .ok_or_else(|| TalosError::new(ErrorCode::InvalidRequest, "Choose a Session first."))?;
        let client = self
            .gateway_client
            .clone()
            .ok_or_else(|| TalosError::new(ErrorCode::ServiceUnavailable, "Gateway unavailable"))?;
        let request = match &self.swarm.draft {
            Some(SwarmDraft::Retry(request))
                if request.session_id == session_id && request.objective == objective =>
            {
                request.clone()
            }
            _ => SwarmStartRequest {
                session_id: session_id.clone(),
                objective: objective.to_owned(),
                client_request_id: Uuid::new_v4().to_string(),
            },
        };
        self.swarm.draft = Some(SwarmDraft::Retry(request.clone()));
        self.status_hint = None;
        let task = client.start_swarm(request).await?;
        self.reset_input();
        self.preview_swarm(session_id, &task, false);
        Ok(())
    }

    fn preview_swarm(&mut self, session_id: String, task: &TaskSnapshot, reopened: bool) {
        self.swarm.review = None;
        let mut lines = vec![format!(
            "Swarm {} · {:?} · objective {} · plan {}\n{}",
            task.task_id,
            task.status,
            task.revision.objective_revision,
            task.revision.plan_revision,
            task.objective
        )];
        let plan = &task.plan;
        for member in &plan.members {
            let mut line = format!(
                "{} ({}, {:?}) · {}",
                member.name, member.member_id, member.role, member.responsibility
            );
            if !member.depends_on.is_empty() {
                line.push_str(&format!(" · after {}", member.depends_on.join(", ")));
            }
            if let Some(progress) = task
                .progress
                .iter()
                .find(|p| p.member_id == member.member_id)
            {
                line.push_str(&format!(" · {:?}", progress.state));
            }
            lines.push(line);
        }
        lines.push(format!(
            "Success criteria: {}",
            plan.success_criteria.join(" · ")
        ));
        lines.push(plan.cost_warning.clone());
        let action = match task.status {
            TaskStatus::PendingConfirmation => {
                lines.push("Ctrl+Y confirm this plan · Ctrl+N reject · Esc dismiss".into());
                Some(OwnerAction::Confirm)
            }
            TaskStatus::Active | TaskStatus::Cancelling if reopened => {
                lines.push("Ctrl+N cancel this Swarm · Esc dismiss".into());
                Some(OwnerAction::Cancel)
            }
            _ => None,
        };
        if let Some(action) = action {
            self.swarm.review = Some(SwarmDecideRequest {
                session_id,
                decision: PlanDecision {
                    task_id: task.task_id.clone(),
                    expected_revision: task.revision.clone(),
                    client_request_id: Uuid::new_v4().to_string(),
                    action,
                },
            });
        }
        self.push_system_notice(lines.join("\n"));
    }

    pub(super) async fn handle_swarm_key(&mut self, key: KeyEvent) -> TalosResult<bool> {
        if matches!(self.swarm.draft, Some(SwarmDraft::ChooseRoute)) && self.is_swarm_input() {
            let text = self.compose_user_input_text()?;
            match key.code {
                KeyCode::Char('t' | 'T')
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    self.swarm.reset_draft();
                    self.status_hint = None;
                    if let Some(objective) = text.strip_prefix("/swarm") {
                        self.start_swarm_plan(objective.trim()).await?;
                    }
                }
                KeyCode::Char('p' | 'P')
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    self.swarm.reset_draft();
                    self.status_hint = None;
                    self.submit_composed_message(text, Vec::new(), Vec::new())
                        .await?;
                }
                KeyCode::Esc => {
                    self.reset_input();
                    self.status_hint = None;
                }
                _ => self.show_status_hint(
                    "Choose T for Talos, P for Provider or Esc",
                    Duration::from_secs(30),
                ),
            }
            return Ok(true);
        }
        if key.code == KeyCode::Esc && self.swarm.draft.is_some() {
            self.reset_input();
            self.status_hint = None;
            return Ok(true);
        }
        let Some(review) = self.swarm.review.as_mut() else {
            return Ok(false);
        };
        if !self.input_buffer.is_empty() || self.session_id.as_ref() != Some(&review.session_id) {
            self.swarm.review = None;
            return Ok(false);
        }
        if key.code == KeyCode::Esc {
            self.swarm.review = None;
            self.push_system_notice("Review dismissed. Use /swarms to reopen.");
            return Ok(true);
        }
        if key.modifiers != KeyModifiers::CONTROL {
            return Ok(false);
        }
        let action = match key.code {
            KeyCode::Char('n') if review.decision.action == OwnerAction::Cancel => {
                OwnerAction::Cancel
            }
            KeyCode::Char('y') if review.decision.action != OwnerAction::Cancel => {
                OwnerAction::Confirm
            }
            KeyCode::Char('n') => OwnerAction::Reject,
            _ => return Ok(false),
        };
        if review.decision.action != action {
            review.decision.action = action;
            review.decision.client_request_id = Uuid::new_v4().to_string();
        }
        let session_id = review.session_id.clone();
        let request = review.clone();
        let client = self
            .gateway_client
            .clone()
            .ok_or_else(|| TalosError::new(ErrorCode::ServiceUnavailable, "Gateway unavailable"))?;
        let result = client.decide_swarm(request).await?;
        self.preview_swarm(session_id, &result, false);
        Ok(true)
    }
}
