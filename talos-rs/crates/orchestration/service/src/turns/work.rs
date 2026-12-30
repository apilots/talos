//! Consume the settled root only. Execution details stay in the Work timeline.
use super::TurnService;
use crate::timeline::delivery::PendingEffect;
use talos_agent_api::{PrimaryTurnOutcomeKind as Kind, PrimaryTurnOutcomeNotice as Notice};
use talos_agents::{Decision, DecisionContext, Purpose, WorkSummary};
use talos_error::{TalosError, TalosResult};
use talos_store::{
    session::SessionBinding,
    work::{Action, Collaboration, Terminal},
};
mod dispatch;

pub(crate) fn decision_context<'a>(
    agent: &'a str,
    scope: &'a Collaboration,
) -> DecisionContext<'a> {
    DecisionContext {
        agent_id: agent,
        question_from: scope.question_from.as_deref(),
        requester: scope.ancestors.first().map(String::as_str),
        peers: scope
            .peers
            .iter()
            .map(|(agent_id, name, role)| talos_agents::Peer {
                agent_id,
                name,
                role,
            })
            .collect(),
        ancestors: &scope.ancestors,
        recent_work: scope
            .recent
            .iter()
            .map(|w| WorkSummary {
                work_id: w.work_id.clone(),
                revision: w.revision as u64,
                title: w
                    .title
                    .as_deref()
                    .and_then(talos_types::normalize_session_title),
                project_id: w.project_id.clone(),
                reviewable: w.reviewable,
            })
            .collect(),
    }
}

fn outcome(kind: Kind, text: Option<String>) -> Notice {
    Notice {
        kind,
        request_id: None,
        agent_ids: vec![],
        file_ids: None,
        text,
        error: None,
    }
}

fn failed_effect(reason: &'static str, peer: bool) -> (Notice, Vec<Action>) {
    let mut failed = outcome(Kind::Failed, None);
    failed.error =
        Some(TalosError::new(talos_error::ErrorCode::InvalidRequest, reason).to_api_error());
    (
        failed,
        if peer {
            vec![Action::Fail(reason)]
        } else {
            vec![]
        },
    )
}

fn primary_effect(
    decision: Result<Decision, &'static str>,
    peer: bool,
    direct: bool,
) -> (Notice, Vec<Action>) {
    let (text, actions) = match decision {
        Ok(Decision::Reply { text, file_ids, .. }) => {
            return if peer {
                (
                    outcome(Kind::Activity, None),
                    vec![Action::Finish(text, file_ids)],
                )
            } else {
                let mut answer = outcome(Kind::Reply, Some(text));
                answer.file_ids = (!file_ids.is_empty()).then_some(file_ids);
                (answer, vec![])
            }
        }
        Ok(Decision::Assign { tasks, text }) => (
            text,
            tasks
                .into_iter()
                .map(|t| Action::Assign {
                    title: t
                        .title
                        .as_deref()
                        .and_then(talos_types::normalize_session_title),
                    objective: t.objective,
                    file_ids: t.file_ids,
                    project: t.project_id,
                })
                .collect(),
        ),
        Ok(Decision::Continue { tasks, text }) => (
            text,
            tasks
                .into_iter()
                .map(|t| Action::Continue {
                    work: t.work_id,
                    revision: t.revision,
                    objective: t.objective,
                    file_ids: t.file_ids,
                })
                .collect(),
        ),
        Ok(Decision::Message { requests, text }) => (
            text,
            requests
                .into_iter()
                .map(|m| Action::Send {
                    recipient: m.agent_id,
                    text: m.text,
                    file_ids: m.file_ids,
                    review: m.review.map(|r| (r.work_id, r.revision)),
                    purpose: match m.purpose {
                        Purpose::Request => "request",
                        Purpose::Clarification => "clarification",
                        Purpose::Answer => "answer",
                        Purpose::Update => "update",
                    },
                })
                .collect(),
        ),
        Err(reason) => return failed_effect(reason, peer),
    };
    // Only a direct handoff publishes the top-level model text. Returns can
    // start more Work without acknowledging the same user message again.
    if peer {
        return (outcome(Kind::Activity, None), actions);
    }
    let acknowledgement = if direct {
        let Some(text) = text.filter(|text| !text.trim().is_empty()) else {
            return failed_effect("Missing public acknowledgement.", false);
        };
        Some(text)
    } else {
        None
    };
    (outcome(Kind::Handoff, acknowledgement), actions)
}

impl TurnService {
    pub(super) async fn settle_agent_terminal(
        &self,
        session: &SessionBinding,
        fact: &PendingEffect,
    ) -> TalosResult<()> {
        let store = self.core.execution_store()?;
        let generation = fact.cursor.generation;
        let agent = session
            .bound_agent_id
            .as_deref()
            .ok_or_else(TalosError::authorization_denied)?;
        let turn = &fact.identity.turn_id;
        if store
            .skip_agent_decision(&session.id, turn, fact.cursor.offset)
            .await?
        {
            return self.complete_settlement(&fact.cursor).await;
        }
        let (request, user_input) = store
            .agent_turn_origin(&session.id, generation, turn)
            .await?;
        let terminal = Terminal {
            session: &session.id,
            generation,
            turn,
            agent,
            request: request.as_deref().unwrap_or(turn),
            offset: fact.cursor.offset,
            at: fact.occurred_at,
        };
        let incomplete = || {
            TalosError::new(
                talos_error::ErrorCode::Conflict,
                "The Agent terminal record is incomplete.",
            )
        };
        let mut files = vec![];
        let answer = if fact.completed {
            let checkpoint = store
                .checkpoint_for_generation(&fact.identity, generation)
                .await?
                .filter(|checkpoint| checkpoint.last_sequence == fact.sequence)
                .ok_or_else(incomplete)?;
            let answer = talos_agent_api::bounded_final_answer(&checkpoint.messages, 32 * 1024);
            files = referenced_files(&checkpoint.messages, turn, session.session_kind, &answer.0);
            (!answer.0.trim().is_empty()).then_some(answer)
        } else {
            None
        };
        let mut routine = (None, None);
        let mut peer = false;
        let (notice, actions) = if session.session_kind == talos_types::SessionKind::Primary {
            let scope = store
                .collaboration_for_turn(agent, request.as_deref(), &fact.identity)
                .await?;
            let context = decision_context(agent, &scope);
            let decision = match answer {
                None => Err("The Agent ended without a decision."),
                Some((_, true)) => Err("The Agent decision exceeded the size limit."),
                Some((text, false)) => match context.decide(&text) {
                    Ok(choice) if choice.files_allowed(&files) => Ok(choice),
                    Ok(_) => Err("The Agent selected an unavailable attachment."),
                    Err(_) => {
                        Err("The Agent could not complete this request due to an invalid decision.")
                    }
                },
            };
            // An unanswered clarification would leave the requesting branch suspended.
            let decision = match (decision, context.question_from) {
                (Err(_), Some(sender)) => Ok(Decision::Message {
                    text: None,
                    requests: vec![talos_agents::Message {
                        agent_id: sender.into(),
                        file_ids: vec![],
                        text: "Unable to clarify. Report the blocker to the requester.".into(),
                        purpose: Purpose::Answer,
                        review: None,
                    }],
                }),
                (decision, _) => decision,
            };
            if let Ok(Decision::Reply {
                goal_evidence,
                loop_decision,
                ..
            }) = &decision
            {
                routine = (goal_evidence.clone(), loop_decision.clone());
            }
            peer = context.requester.is_some() || context.question_from.is_some();
            // A direct Primary can be interrupted before any operation exists.
            let stopped = if !fact.completed && request.is_none() {
                let (_, event) = store
                    .terminal_events(&session.id, Some(fact.cursor.offset - 1), 1)
                    .await?
                    .pop()
                    .filter(|(offset, event)| {
                        *offset == fact.cursor.offset
                            && event.identity == fact.identity
                            && event.sequence == fact.sequence
                    })
                    .ok_or_else(incomplete)?;
                matches!(event.payload, talos_agent_api::AgentEventPayload::TurnFailed(failed)
                    if failed.error.code == talos_error::ErrorCode::Cancelled)
            } else {
                false
            };
            let (mut notice, actions) = if stopped {
                (outcome(Kind::Stopped, None), vec![])
            } else {
                primary_effect(decision, peer, user_input && request.is_none())
            };
            notice.request_id = Some(terminal.request.into());
            for action in &actions {
                let target = match action {
                    // An answer belongs to the existing exchange. Its branch ID cannot open a new one.
                    Action::Send {
                        purpose: "answer", ..
                    } => continue,
                    Action::Send { recipient, .. } => recipient.as_str(),
                    Action::Assign { .. } | Action::Continue { .. } => agent,
                    Action::Finish(..) | Action::Fail(..) => context.requester.unwrap_or(agent),
                };
                if !notice.agent_ids.iter().any(|id| id == target) {
                    notice.agent_ids.push(target.to_owned());
                }
            }
            (Some(notice), actions)
        } else {
            let action = match answer {
                Some((mut text, truncated)) => {
                    if truncated {
                        text.push_str("\n[Result truncated]");
                    }
                    Action::Finish(text, files)
                }
                None => Action::Fail("Work ended without a final answer."),
            };
            (None, vec![action])
        };
        // A changed revision or membership invalidates the whole action batch.
        // Settle the original request instead of retrying a stale decision forever.
        let saved = match store
            .commit_agent_terminal(&terminal, notice.as_ref(), actions)
            .await
        {
            Err(error)
                if notice.is_some()
                    && matches!(
                        error.error_code(),
                        talos_error::ErrorCode::Conflict | talos_error::ErrorCode::PermissionDenied
                    ) =>
            {
                let (mut failed, fallback) =
                    failed_effect("The Agent decision is no longer valid.", peer);
                failed.request_id = Some(terminal.request.into());
                routine = (None, None);
                store
                    .commit_agent_terminal(&terminal, Some(&failed), fallback)
                    .await?
            }
            other => other?,
        };
        if let Some(automation) = self.routine_service() {
            automation
                .settle_routine(&terminal, saved.as_ref(), routine.0, routine.1)
                .await?;
        }
        match saved {
            Some(saved) => self
                .publish_primary_outcome(
                    &fact.cursor,
                    fact.identity.clone(),
                    fact.occurred_at,
                    saved,
                )
                .await
                .map(|_| ()),
            None => self.complete_settlement(&fact.cursor).await,
        }
    }
}

// A file ID in model text is never authority. For Work only a successful typed
// output explicitly referenced in the final answer may accompany the result.
fn referenced_files(
    messages: &[talos_agent_api::AgentMessage],
    turn: &str,
    kind: talos_types::SessionKind,
    answer: &str,
) -> Vec<String> {
    use talos_agent_api::AgentMessageBlockContent as Block;
    use talos_types::{AgentUserContent, SessionKind, TalosContentItem};
    let mut files = vec![];
    for block in messages
        .iter()
        .filter(|m| m.turn_id == turn)
        .flat_map(|m| &m.blocks)
    {
        match (&block.content, kind) {
            (Block::UserContent(AgentUserContent::File { file_id }), SessionKind::Primary) => {
                files.push(file_id.clone())
            }
            (Block::ToolResult(result), SessionKind::Work) if !result.is_error => {
                for item in &result.content {
                    if let TalosContentItem::Image { file_id, .. } = item {
                        if !file_id.is_empty()
                            && answer
                                .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
                                .any(|token| token == file_id)
                        {
                            files.push(file_id.clone());
                        }
                    }
                }
            }
            _ => {}
        }
    }
    files.sort_unstable();
    files.dedup();
    files
}
