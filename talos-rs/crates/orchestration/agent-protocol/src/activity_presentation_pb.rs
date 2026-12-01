//! Provider-owned Session presentation reuses existing typed content codecs.

use agent_pb as pb;
use talos_agent_api::{
    AgentExternalTokenUsage, AgentSessionCompaction, AgentSessionCompactionStatus,
    AgentSessionConnectionState, AgentSessionCost, AgentSessionNotice, AgentSessionNoticeSeverity,
    AgentSessionPlan, AgentSessionPlanContent, AgentSessionPlanEntry, AgentSessionPlanPriority,
    AgentSessionPlanStatus, AgentSessionPresentation, AgentSessionUsage,
};
use talos_error::{ErrorCode, TalosError, TalosResult};

use crate::harness_pb;

pub(super) fn encode(value: AgentSessionPresentation) -> TalosResult<pb::AgentSessionPresentation> {
    Ok(pb::AgentSessionPresentation {
        plans: value.plans.into_iter().map(encode_plan).collect(),
        usage: value.usage.map(|usage| pb::AgentSessionUsage {
            used: usage.used,
            size: usage.size,
            cost: usage.cost.map(|cost| pb::AgentSessionCost {
                amount: cost.amount,
                currency: cost.currency,
            }),
            tokens: usage.tokens.map(|tokens| pb::AgentExternalTokenUsage {
                total_tokens: tokens.total_tokens,
                input_tokens: tokens.input_tokens,
                output_tokens: tokens.output_tokens,
                thought_tokens: tokens.thought_tokens,
                cached_read_tokens: tokens.cached_read_tokens,
                cached_write_tokens: tokens.cached_write_tokens,
            }),
        }),
        notices: value.notices.into_iter().map(encode_notice).collect(),
        compactions: value
            .compactions
            .into_iter()
            .map(encode_compaction)
            .collect::<TalosResult<_>>()?,
    })
}

pub(super) fn decode(value: pb::AgentSessionPresentation) -> TalosResult<AgentSessionPresentation> {
    Ok(AgentSessionPresentation {
        plans: value
            .plans
            .into_iter()
            .map(decode_plan)
            .collect::<TalosResult<_>>()?,
        usage: value.usage.map(|usage| AgentSessionUsage {
            used: usage.used,
            size: usage.size,
            cost: usage.cost.map(|cost| AgentSessionCost {
                amount: cost.amount,
                currency: cost.currency,
            }),
            tokens: usage.tokens.map(|tokens| AgentExternalTokenUsage {
                total_tokens: tokens.total_tokens,
                input_tokens: tokens.input_tokens,
                output_tokens: tokens.output_tokens,
                thought_tokens: tokens.thought_tokens,
                cached_read_tokens: tokens.cached_read_tokens,
                cached_write_tokens: tokens.cached_write_tokens,
            }),
        }),
        notices: value
            .notices
            .into_iter()
            .map(decode_notice)
            .collect::<TalosResult<_>>()?,
        compactions: value
            .compactions
            .into_iter()
            .map(decode_compaction)
            .collect::<TalosResult<_>>()?,
    })
}

fn encode_plan(value: AgentSessionPlan) -> pb::AgentSessionPlan {
    use pb::agent_session_plan::Content;
    pb::AgentSessionPlan {
        plan_id: value.plan_id,
        content: Some(match value.content {
            AgentSessionPlanContent::Items(items) => Content::Items(pb::AgentSessionPlanItems {
                entries: items.into_iter().map(encode_entry).collect(),
            }),
            AgentSessionPlanContent::Markdown(text) => Content::Markdown(text),
            AgentSessionPlanContent::Unsupported { kind } => Content::UnsupportedKind(kind),
        }),
    }
}
fn decode_plan(value: pb::AgentSessionPlan) -> TalosResult<AgentSessionPlan> {
    use pb::agent_session_plan::Content;
    Ok(AgentSessionPlan {
        plan_id: value.plan_id,
        content: match value.content.ok_or_else(invalid)? {
            Content::Items(items) => AgentSessionPlanContent::Items(
                items
                    .entries
                    .into_iter()
                    .map(decode_entry)
                    .collect::<TalosResult<_>>()?,
            ),
            Content::Markdown(text) => AgentSessionPlanContent::Markdown(text),
            Content::UnsupportedKind(kind) => AgentSessionPlanContent::Unsupported { kind },
        },
    })
}
fn encode_entry(value: AgentSessionPlanEntry) -> pb::AgentSessionPlanEntry {
    use pb::agent_session_plan_entry::{Priority, Status};
    pb::AgentSessionPlanEntry {
        content: value.content,
        priority: Some(match value.priority {
            AgentSessionPlanPriority::High => Priority::KnownPriority(1),
            AgentSessionPlanPriority::Medium => Priority::KnownPriority(2),
            AgentSessionPlanPriority::Low => Priority::KnownPriority(3),
            AgentSessionPlanPriority::Other(value) => Priority::CustomPriority(value),
        }),
        status: Some(match value.status {
            AgentSessionPlanStatus::Pending => Status::KnownStatus(1),
            AgentSessionPlanStatus::Running => Status::KnownStatus(2),
            AgentSessionPlanStatus::Completed => Status::KnownStatus(3),
            AgentSessionPlanStatus::Cancelled => Status::KnownStatus(4),
            AgentSessionPlanStatus::Other(value) => Status::CustomStatus(value),
        }),
    }
}
fn decode_entry(value: pb::AgentSessionPlanEntry) -> TalosResult<AgentSessionPlanEntry> {
    use pb::agent_session_plan_entry::{Priority, Status};
    Ok(AgentSessionPlanEntry {
        content: value.content,
        priority: match value.priority.ok_or_else(invalid)? {
            Priority::KnownPriority(1) => AgentSessionPlanPriority::High,
            Priority::KnownPriority(2) => AgentSessionPlanPriority::Medium,
            Priority::KnownPriority(3) => AgentSessionPlanPriority::Low,
            Priority::CustomPriority(value) => AgentSessionPlanPriority::Other(value),
            Priority::KnownPriority(_) => return Err(invalid()),
        },
        status: match value.status.ok_or_else(invalid)? {
            Status::KnownStatus(1) => AgentSessionPlanStatus::Pending,
            Status::KnownStatus(2) => AgentSessionPlanStatus::Running,
            Status::KnownStatus(3) => AgentSessionPlanStatus::Completed,
            Status::KnownStatus(4) => AgentSessionPlanStatus::Cancelled,
            Status::CustomStatus(value) => AgentSessionPlanStatus::Other(value),
            Status::KnownStatus(_) => return Err(invalid()),
        },
    })
}
fn encode_notice(value: AgentSessionNotice) -> pb::AgentSessionNotice {
    use pb::agent_session_notice::Severity;
    pb::AgentSessionNotice {
        title: value.title,
        description: value.description,
        severity: Some(match value.severity {
            AgentSessionNoticeSeverity::Info => Severity::KnownSeverity(1),
            AgentSessionNoticeSeverity::Warning => Severity::KnownSeverity(2),
            AgentSessionNoticeSeverity::Error => Severity::KnownSeverity(3),
            AgentSessionNoticeSeverity::Other(value) => Severity::CustomSeverity(value),
        }),
    }
}
fn decode_notice(value: pb::AgentSessionNotice) -> TalosResult<AgentSessionNotice> {
    use pb::agent_session_notice::Severity;
    Ok(AgentSessionNotice {
        title: value.title,
        description: value.description,
        severity: match value.severity.ok_or_else(invalid)? {
            Severity::KnownSeverity(1) => AgentSessionNoticeSeverity::Info,
            Severity::KnownSeverity(2) => AgentSessionNoticeSeverity::Warning,
            Severity::KnownSeverity(3) => AgentSessionNoticeSeverity::Error,
            Severity::CustomSeverity(value) => AgentSessionNoticeSeverity::Other(value),
            Severity::KnownSeverity(_) => return Err(invalid()),
        },
    })
}
fn encode_compaction(value: AgentSessionCompaction) -> TalosResult<pb::AgentSessionCompaction> {
    use pb::agent_session_compaction::Status;
    Ok(pb::AgentSessionCompaction {
        compaction_id: value.compaction_id,
        status: Some(match value.status {
            AgentSessionCompactionStatus::Running => Status::KnownStatus(1),
            AgentSessionCompactionStatus::Completed => Status::KnownStatus(2),
            AgentSessionCompactionStatus::Failed => Status::KnownStatus(3),
            AgentSessionCompactionStatus::Cancelled => Status::KnownStatus(4),
            AgentSessionCompactionStatus::Other(value) => Status::CustomStatus(value),
        }),
        summary: value
            .summary
            .into_iter()
            .map(harness_pb::encode_tool_content)
            .collect::<TalosResult<_>>()?,
        error: value.error,
    })
}
fn decode_compaction(value: pb::AgentSessionCompaction) -> TalosResult<AgentSessionCompaction> {
    use pb::agent_session_compaction::Status;
    Ok(AgentSessionCompaction {
        compaction_id: value.compaction_id,
        status: match value.status.ok_or_else(invalid)? {
            Status::KnownStatus(1) => AgentSessionCompactionStatus::Running,
            Status::KnownStatus(2) => AgentSessionCompactionStatus::Completed,
            Status::KnownStatus(3) => AgentSessionCompactionStatus::Failed,
            Status::KnownStatus(4) => AgentSessionCompactionStatus::Cancelled,
            Status::CustomStatus(value) => AgentSessionCompactionStatus::Other(value),
            Status::KnownStatus(_) => return Err(invalid()),
        },
        summary: value
            .summary
            .into_iter()
            .map(harness_pb::decode_tool_content)
            .collect::<TalosResult<_>>()?,
        error: value.error,
    })
}
pub(super) fn encode_connection(value: AgentSessionConnectionState) -> i32 {
    match value {
        AgentSessionConnectionState::Unknown => 0,
        AgentSessionConnectionState::Connected => 1,
        AgentSessionConnectionState::Disconnected => 2,
    }
}
pub(super) fn decode_connection(value: i32) -> TalosResult<AgentSessionConnectionState> {
    match value {
        0 => Ok(AgentSessionConnectionState::Unknown),
        1 => Ok(AgentSessionConnectionState::Connected),
        2 => Ok(AgentSessionConnectionState::Disconnected),
        _ => Err(invalid()),
    }
}
fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Session presentation transport is invalid.",
    )
}
