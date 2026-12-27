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
        peers: &scope.peers,
        ancestors: &scope.ancestors,
        confirmed_stop: None,
        recent_work: scope
            .recent
            .iter()
            .map(|w| WorkSummary {
                work_id: w.work_id.clone(),
                revision: w.revision as u64,
                objective: w.objective.clone(),
                project_id: w.project_id.clone(),
                outcome: w.outcome.clone(),
            })
            .collect(),
    }
}

fn outcome(kind: Kind, text: Option<String>) -> Notice {
    Notice {
        kind,
        text,
        error: None,
    }
}

fn primary_effect(decision: Option<Decision>, peer: bool) -> (Notice, Vec<Action>) {
    let actions = match decision {
        Some(Decision::Reply { text }) => {
            return if peer {
                (outcome(Kind::Activity, None), vec![Action::Finish(text)])
            } else {
                (outcome(Kind::Reply, Some(text)), vec![])
            }
        }
        Some(Decision::Assign { tasks }) => tasks
            .into_iter()
            .map(|t| Action::Assign {
                objective: t.objective,
                project: t.project_id,
            })
            .collect(),
        Some(Decision::Continue { tasks }) => tasks
            .into_iter()
            .map(|t| Action::Continue {
                work: t.work_id,
                revision: t.revision,
                objective: t.objective,
            })
            .collect(),
        Some(Decision::Message { requests }) => requests
            .into_iter()
            .map(|m| Action::Send {
                recipient: m.agent_id,
                text: m.text,
                purpose: match m.purpose {
                    Purpose::Request => "request",
                    Purpose::Clarification => "clarification",
                    Purpose::Answer => "answer",
                    Purpose::Update => "update",
                },
            })
            .collect(),
        Some(Decision::Cancel { .. }) | None => {
            let error = TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "The Agent could not complete this request.",
            );
            return (
                Notice {
                    kind: Kind::Failed,
                    text: None,
                    error: Some(error.to_api_error()),
                },
                if peer {
                    vec![Action::Finish(
                        "The requested Agent could not complete this request.".into(),
                    )]
                } else {
                    vec![]
                },
            );
        }
    };
    (
        outcome(if peer { Kind::Activity } else { Kind::Handoff }, None),
        actions,
    )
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
            .legacy_primary_event(&session.id, fact.cursor.offset)
            .await?
        {
            return self.complete_settlement(&fact.cursor).await;
        }
        let request = store.agent_request(&session.id, generation, turn).await?;
        let terminal = Terminal {
            session: &session.id,
            generation,
            turn,
            agent,
            request: request.as_deref().unwrap_or(turn),
            offset: fact.cursor.offset,
            at: fact.occurred_at,
        };
        let answer = if fact.completed {
            store
                .checkpoint_for_generation(&fact.identity, generation)
                .await?
                .filter(|checkpoint| checkpoint.last_sequence == fact.sequence)
                .map(|checkpoint| {
                    talos_agent_api::bounded_final_answer(&checkpoint.messages, 32 * 1024)
                })
                .filter(|(text, _)| !text.trim().is_empty())
        } else {
            None
        };
        let (notice, actions) = if session.session_kind == talos_types::SessionKind::Primary {
            let scope = store.collaboration(agent, request.as_deref()).await?;
            let context = decision_context(agent, &scope);
            let decision = answer.and_then(|(text, truncated)| {
                if truncated {
                    None
                } else {
                    context.decide(&text).ok()
                }
            });
            let decision = decision.or_else(|| {
                context.question_from.map(|sender| Decision::Message {
                    requests: vec![talos_agents::Message {
                        agent_id: sender.into(),
                        text: "Unable to clarify. Report the blocker to the requester.".into(),
                        purpose: Purpose::Answer,
                    }],
                })
            });
            let (notice, actions) = primary_effect(
                decision,
                context.requester.is_some() || context.question_from.is_some(),
            );
            (Some(notice), actions)
        } else {
            let evidence=match answer{
                Some((mut text,true))=>{text.push_str("\n[Result truncated]");text}
                Some((text,false))=>text,
                None=>"Work ended without a final answer. Report the blocker or choose a different approach.".into(),
            };
            (None, vec![Action::Finish(evidence)])
        };
        match store
            .commit_agent_terminal(&terminal, notice.as_ref(), actions)
            .await?
        {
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
