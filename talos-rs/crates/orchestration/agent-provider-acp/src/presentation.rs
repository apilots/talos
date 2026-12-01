use agent_client_protocol::{schema::MaybeUndefined, v2::schema::*};
use talos_agent_api::*;

pub(crate) async fn update(
    update: &SessionUpdate,
    state: &mut AgentSessionPresentation,
    output: &crate::output::Output,
) -> talos_agent::AgentResult<bool> {
    match update {
        SessionUpdate::PlanUpdate(update) => {
            let (id, content) = match &update.plan {
                PlanUpdateContent::Items(plan) => (
                    plan.plan_id.0.to_string(),
                    AgentSessionPlanContent::Items(
                        plan.entries
                            .iter()
                            .map(|entry| AgentSessionPlanEntry {
                                content: entry.content.clone(),
                                priority: match &entry.priority {
                                    PlanEntryPriority::High => AgentSessionPlanPriority::High,
                                    PlanEntryPriority::Medium => AgentSessionPlanPriority::Medium,
                                    PlanEntryPriority::Low => AgentSessionPlanPriority::Low,
                                    PlanEntryPriority::Other(value) => {
                                        AgentSessionPlanPriority::Other(value.clone())
                                    }
                                    _ => AgentSessionPlanPriority::Other("unknown".into()),
                                },
                                status: match &entry.status {
                                    PlanEntryStatus::Pending => AgentSessionPlanStatus::Pending,
                                    PlanEntryStatus::InProgress => AgentSessionPlanStatus::Running,
                                    PlanEntryStatus::Completed => AgentSessionPlanStatus::Completed,
                                    PlanEntryStatus::Cancelled => AgentSessionPlanStatus::Cancelled,
                                    PlanEntryStatus::Other(value) => {
                                        AgentSessionPlanStatus::Other(value.clone())
                                    }
                                    _ => AgentSessionPlanStatus::Other("unknown".into()),
                                },
                            })
                            .collect(),
                    ),
                ),
                PlanUpdateContent::Markdown(plan) => (
                    plan.plan_id.0.to_string(),
                    AgentSessionPlanContent::Markdown(plan.content.clone()),
                ),
                PlanUpdateContent::Other(plan) => (
                    plan.plan_id.0.to_string(),
                    AgentSessionPlanContent::Unsupported {
                        kind: plan.type_.clone(),
                    },
                ),
                _ => return Ok(false),
            };
            let plan = AgentSessionPlan {
                plan_id: id.clone(),
                content,
            };
            match state.plans.iter_mut().find(|plan| plan.plan_id == id) {
                Some(stored) => *stored = plan,
                None => state.plans.push(plan),
            }
        }
        SessionUpdate::PlanRemoved(removed) => state
            .plans
            .retain(|plan| plan.plan_id != removed.plan_id.0.as_ref()),
        SessionUpdate::Notice(notice) => {
            state.notices.push(AgentSessionNotice {
                severity: match &notice.severity {
                    NoticeSeverity::Info => AgentSessionNoticeSeverity::Info,
                    NoticeSeverity::Warning => AgentSessionNoticeSeverity::Warning,
                    NoticeSeverity::Error => AgentSessionNoticeSeverity::Error,
                    NoticeSeverity::Other(value) => {
                        AgentSessionNoticeSeverity::Other(value.clone())
                    }
                    _ => AgentSessionNoticeSeverity::Other("unknown".into()),
                },
                title: notice.title.clone(),
                description: notice.description.clone(),
            });
            if state.notices.len() > MAX_SESSION_NOTICES {
                state.notices.remove(0);
            }
        }
        SessionUpdate::UsageUpdate(update) => {
            let usage = state.usage.get_or_insert_with(empty_usage);
            usage.used = Some(update.used);
            usage.size = Some(update.size);
            match &update.cost {
                MaybeUndefined::Value(cost) => {
                    usage.cost = Some(AgentSessionCost {
                        amount: cost.amount,
                        currency: cost.currency.clone(),
                    })
                }
                MaybeUndefined::Null => usage.cost = None,
                MaybeUndefined::Undefined => {}
            }
        }
        SessionUpdate::StateUpdate(StateUpdate::Idle(idle)) => {
            if let Some(usage) = &idle.usage {
                state.usage.get_or_insert_with(empty_usage).tokens =
                    Some(AgentExternalTokenUsage {
                        total_tokens: Some(usage.total_tokens),
                        input_tokens: Some(usage.input_tokens),
                        output_tokens: Some(usage.output_tokens),
                        thought_tokens: usage.thought_tokens,
                        cached_read_tokens: usage.cached_read_tokens,
                        cached_write_tokens: usage.cached_write_tokens,
                    });
            }
        }
        SessionUpdate::CompactionUpdate(update) => {
            let compaction = compaction(state, update.compaction_id.0.as_ref());
            match &update.status {
                MaybeUndefined::Value(status) => {
                    compaction.status = match status {
                        CompactionStatus::InProgress => AgentSessionCompactionStatus::Running,
                        CompactionStatus::Completed => AgentSessionCompactionStatus::Completed,
                        CompactionStatus::Failed => AgentSessionCompactionStatus::Failed,
                        CompactionStatus::Cancelled => AgentSessionCompactionStatus::Cancelled,
                        CompactionStatus::Other(value) => {
                            AgentSessionCompactionStatus::Other(value.clone())
                        }
                        _ => AgentSessionCompactionStatus::Other("unknown".into()),
                    }
                }
                MaybeUndefined::Null => compaction.status = AgentSessionCompactionStatus::Running,
                MaybeUndefined::Undefined => {}
            }
            match &update.summary {
                MaybeUndefined::Value(summary) => {
                    compaction.summary.clear();
                    for block in summary {
                        compaction
                            .summary
                            .extend(content(block.clone(), output).await?);
                    }
                }
                MaybeUndefined::Null => compaction.summary.clear(),
                MaybeUndefined::Undefined => {}
            }
            crate::activity::patch(&mut compaction.error, &update.error);
        }
        SessionUpdate::CompactionSummaryChunk(chunk) => {
            compaction(state, chunk.compaction_id.0.as_ref())
                .summary
                .extend(content(chunk.content.clone(), output).await?)
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn empty_usage() -> AgentSessionUsage {
    AgentSessionUsage {
        used: None,
        size: None,
        cost: None,
        tokens: None,
    }
}
fn compaction<'a>(
    state: &'a mut AgentSessionPresentation,
    id: &str,
) -> &'a mut AgentSessionCompaction {
    let index = match state
        .compactions
        .iter()
        .position(|item| item.compaction_id == id)
    {
        Some(index) => index,
        None => {
            state.compactions.push(AgentSessionCompaction {
                compaction_id: id.to_owned(),
                status: AgentSessionCompactionStatus::Running,
                summary: Vec::new(),
                error: None,
            });
            state.compactions.len() - 1
        }
    };
    &mut state.compactions[index]
}
async fn content(
    block: ContentBlock,
    output: &crate::output::Output,
) -> talos_agent::AgentResult<Vec<talos_types::TalosContentItem>> {
    output.tool(ToolCallContent::from(block)).await
}
