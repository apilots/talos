//! Provider activity is separate from canonical Session events and payloads.
use super::invalid;
use crate::harness_pb::{
    decode_task_status, decode_tool_content, encode_task_status, encode_tool_content,
};
use agent_pb::{self as pb, session_activity_params::Action, session_activity_result::Activity};
use talos_error::TalosResult;
use talos_types::{
    AgentWorkItem, AgentWorkKind, NativeHistoryMessage, SessionActivityAction,
    SessionActivityRequest, SessionActivityResponse,
};

fn encode_kind(kind: AgentWorkKind) -> i32 {
    match kind {
        AgentWorkKind::Tool => pb::AgentWorkKind::Tool as i32,
        AgentWorkKind::Terminal => pb::AgentWorkKind::Terminal as i32,
        AgentWorkKind::Subagent => pb::AgentWorkKind::Subagent as i32,
    }
}

fn decode_kind(kind: i32) -> TalosResult<AgentWorkKind> {
    match pb::AgentWorkKind::try_from(kind) {
        Ok(pb::AgentWorkKind::Tool) => Ok(AgentWorkKind::Tool),
        Ok(pb::AgentWorkKind::Terminal) => Ok(AgentWorkKind::Terminal),
        Ok(pb::AgentWorkKind::Subagent) => Ok(AgentWorkKind::Subagent),
        Ok(pb::AgentWorkKind::Unspecified) | Err(_) => Err(invalid()),
    }
}

pub fn encode_session_activity_params(
    request: SessionActivityRequest,
) -> TalosResult<pb::SessionActivityParams> {
    Ok(pb::SessionActivityParams {
        agent_id: request.agent_id,
        session_id: request.session_id,
        action: Some(match request.action {
            SessionActivityAction::AccountStatus => Action::AccountStatus(pb::Empty {}),
            SessionActivityAction::NativeHistory => Action::NativeHistory(pb::Empty {}),
            SessionActivityAction::BackgroundWork => Action::BackgroundWork(pb::Empty {}),
            SessionActivityAction::CancelWork { kind, id } => Action::CancelWork(pb::CancelWork {
                kind: encode_kind(kind),
                id,
            }),
        }),
    })
}

pub fn decode_session_activity_params(
    params: Option<pb::SessionActivityParams>,
) -> TalosResult<SessionActivityRequest> {
    let params = params.ok_or_else(invalid)?;
    Ok(SessionActivityRequest {
        agent_id: params.agent_id,
        session_id: params.session_id,
        action: match params.action.ok_or_else(invalid)? {
            Action::AccountStatus(_) => SessionActivityAction::AccountStatus,
            Action::NativeHistory(_) => SessionActivityAction::NativeHistory,
            Action::BackgroundWork(_) => SessionActivityAction::BackgroundWork,
            Action::CancelWork(value) => SessionActivityAction::CancelWork {
                kind: decode_kind(value.kind)?,
                id: value.id,
            },
        },
    })
}

fn encode_item(item: AgentWorkItem) -> TalosResult<pb::AgentWorkItem> {
    Ok(pb::AgentWorkItem {
        kind: encode_kind(item.kind),
        id: item.id,
        title: item.title,
        status: item.status.map(encode_task_status),
        cancellable: item.cancellable,
        output: item
            .output
            .into_iter()
            .map(encode_tool_content)
            .collect::<TalosResult<_>>()?,
    })
}

fn decode_item(item: pb::AgentWorkItem) -> TalosResult<AgentWorkItem> {
    Ok(AgentWorkItem {
        kind: decode_kind(item.kind)?,
        id: item.id,
        title: item.title,
        status: item.status.map(decode_task_status).transpose()?,
        cancellable: item.cancellable,
        output: item
            .output
            .into_iter()
            .map(decode_tool_content)
            .collect::<TalosResult<_>>()?,
    })
}

pub fn encode_session_activity_result(
    result: SessionActivityResponse,
) -> TalosResult<pb::SessionActivityResult> {
    let activity = match result {
        SessionActivityResponse::AccountStatus { status } => {
            Activity::AccountStatus(encode_account(status))
        }
        SessionActivityResponse::NativeHistory { messages } => {
            Activity::NativeHistory(pb::NativeHistory {
                messages: messages
                    .into_iter()
                    .map(
                        |NativeHistoryMessage { id, role, text }| pb::NativeHistoryMessage {
                            id,
                            role,
                            text,
                        },
                    )
                    .collect(),
            })
        }
        SessionActivityResponse::BackgroundWork { items } => {
            Activity::BackgroundWork(pb::BackgroundWork {
                items: items
                    .into_iter()
                    .map(encode_item)
                    .collect::<TalosResult<_>>()?,
            })
        }
        SessionActivityResponse::CancelWork { item } => Activity::CancelWork(encode_item(item)?),
    };
    Ok(pb::SessionActivityResult {
        activity: Some(activity),
    })
}

pub fn decode_session_activity_result(
    result: pb::SessionActivityResult,
) -> TalosResult<SessionActivityResponse> {
    Ok(match result.activity.ok_or_else(invalid)? {
        Activity::AccountStatus(status) => SessionActivityResponse::AccountStatus {
            status: decode_account(status),
        },
        Activity::NativeHistory(history) => SessionActivityResponse::NativeHistory {
            messages: history
                .messages
                .into_iter()
                .map(
                    |pb::NativeHistoryMessage { id, role, text }| NativeHistoryMessage {
                        id,
                        role,
                        text,
                    },
                )
                .collect(),
        },
        Activity::BackgroundWork(work) => SessionActivityResponse::BackgroundWork {
            items: work
                .items
                .into_iter()
                .map(decode_item)
                .collect::<TalosResult<_>>()?,
        },
        Activity::CancelWork(item) => SessionActivityResponse::CancelWork {
            item: decode_item(item)?,
        },
    })
}

use pb::{agent_account_status::Authentication as WireAuth, agent_quota_pool::State as WirePool};
use talos_types::{
    AgentAccountStatus, AgentAuthenticationState as Auth, AgentQuotaMeter, AgentQuotaPool,
    AgentQuotaPoolState as Pool,
};

fn encode_account(status: AgentAccountStatus) -> pb::AgentAccountStatus {
    pb::AgentAccountStatus {
        authentication: status.authentication.map(|value| match value {
            Auth::Authenticated => WireAuth::Authenticated as i32,
            Auth::Unauthenticated => WireAuth::Unauthenticated as i32,
            Auth::NotRequired => WireAuth::NotRequired as i32,
            Auth::Unknown => WireAuth::Unknown as i32,
        }),
        quota: status.quota.map(|pools| pb::AgentQuota {
            pools: pools
                .into_iter()
                .map(|pool| pb::AgentQuotaPool {
                    state: pool.state.map(|value| match value {
                        Pool::Available => WirePool::Available as i32,
                        Pool::Exhausted => WirePool::Exhausted as i32,
                        Pool::Unavailable => WirePool::Unavailable as i32,
                        Pool::Unknown => WirePool::Unknown as i32,
                    }),
                    meters: pool
                        .meters
                        .into_iter()
                        .map(|m| pb::AgentQuotaMeter {
                            used_percent: m.used_percent,
                            window: m.window,
                            resets_at: m.resets_at,
                            used: m.used,
                            limit: m.limit,
                            remaining: m.remaining,
                            unit: m.unit,
                        })
                        .collect(),
                })
                .collect(),
        }),
    }
}

fn decode_account(status: pb::AgentAccountStatus) -> AgentAccountStatus {
    AgentAccountStatus {
        authentication: status
            .authentication
            .map(|value| match WireAuth::try_from(value) {
                Ok(WireAuth::Authenticated) => Auth::Authenticated,
                Ok(WireAuth::Unauthenticated) => Auth::Unauthenticated,
                Ok(WireAuth::NotRequired) => Auth::NotRequired,
                _ => Auth::Unknown,
            }),
        quota: status.quota.map(|quota| {
            quota
                .pools
                .into_iter()
                .map(|pool| AgentQuotaPool {
                    state: pool.state.map(|value| match WirePool::try_from(value) {
                        Ok(WirePool::Available) => Pool::Available,
                        Ok(WirePool::Exhausted) => Pool::Exhausted,
                        Ok(WirePool::Unavailable) => Pool::Unavailable,
                        _ => Pool::Unknown,
                    }),
                    meters: pool
                        .meters
                        .into_iter()
                        .map(|m| AgentQuotaMeter {
                            used_percent: m.used_percent,
                            window: m.window,
                            resets_at: m.resets_at,
                            used: m.used,
                            limit: m.limit,
                            remaining: m.remaining,
                            unit: m.unit,
                        })
                        .collect(),
                })
                .collect()
        }),
    }
}
