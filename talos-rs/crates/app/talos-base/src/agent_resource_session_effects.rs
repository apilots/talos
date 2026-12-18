//! Wire conversion only. The supplied Session is fenced by NodeSessionDataRpc.
use super::{encode_session_binding, gen, invalid_resource_request, pb};
use pb::apply_worker_session_effect_request::Effect;
use pb::apply_worker_session_effect_response::Result as Reply;
use talos_agent_api::{ActiveTurnState, AgentInterruptOutcome, TimelineSystemNotice};
use talos_error::TalosResult;
use talos_service::{WorkerSessionEffect as E, WorkerSessionEffectResult as R};

pub(super) fn decode(id: &str, request: Option<Effect>) -> TalosResult<E> {
    Ok(match request.ok_or_else(invalid_resource_request)? {
        Effect::CountChildren(limit) => E::CountChildren(limit),
        Effect::DeleteChild(_) => E::DeleteChild,
        Effect::SetChildModel(model) => E::SetChildModel(
            agent_protocol::harness_pb::decode_model_selection(Some(model))?,
        ),
        Effect::ResolveDirectory(_) => E::ResolveDirectory,
        Effect::RefreshActiveTurn(_) => E::RefreshActiveTurn,
        Effect::SettleIdleTurn(_) => E::SettleIdleTurn,
        Effect::StartTurn(text) => E::StartTurn(text),
        Effect::MessageTurn(message) => E::MessageTurn {
            turn_id: message.turn_id,
            text: message.text,
        },
        Effect::InterruptTurn(turn_id) => E::InterruptTurn(turn_id),
        Effect::PublishNotice(notice) => E::PublishNotice(TimelineSystemNotice {
            identity: talos_types::AgentTurnRef::new(id, notice.turn_id),
            occurred_at: notice.occurred_at,
            notice: gen::decode_system_notice(notice.notice.ok_or_else(invalid_resource_request)?)?,
        }),
    })
}

pub(super) fn encode(value: R) -> TalosResult<Reply> {
    use pb::worker_active_turn::State;
    use pb::worker_turn_interrupted::Outcome;
    Ok(match value {
        R::Done | R::Binding(None) | R::Directory(None) | R::ActiveTurn(None) => {
            Reply::Done(pb::Empty {})
        }
        R::ChildCount(count) => Reply::ChildCount(count),
        R::Binding(Some(record)) => Reply::Binding(encode_session_binding(*record)?),
        R::Directory(Some(path)) => Reply::Directory(
            path.into_os_string()
                .into_string()
                .map_err(|_| invalid_resource_request())?,
        ),
        R::ActiveTurn(Some(active)) => Reply::ActiveTurn(pb::WorkerActiveTurn {
            turn_id: active.identity.turn_id,
            state: match active.state {
                ActiveTurnState::Running => State::Running,
                ActiveTurnState::WaitingForInput => State::WaitingForInput,
                ActiveTurnState::Cancelling => State::Cancelling,
            }
            .into(),
            cancellation_requested: active.cancellation_requested,
            action_id: active.current_action_id,
        }),
        R::StartedTurnId(id) => Reply::StartedTurnId(id),
        R::Interrupted(outcome) => Reply::Interrupted(pb::WorkerTurnInterrupted {
            outcome: Some(match outcome {
                AgentInterruptOutcome::Cancelled => Outcome::Cancelled(pb::Empty {}),
                AgentInterruptOutcome::Completed => Outcome::Completed(pb::Empty {}),
                AgentInterruptOutcome::CleanupUnconfirmed { task_count } => {
                    Outcome::CleanupUnconfirmed(task_count)
                }
            }),
        }),
    })
}
