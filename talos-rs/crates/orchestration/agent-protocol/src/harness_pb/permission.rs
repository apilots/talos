use agent_pb as pb;
use talos_error::TalosResult;
use talos_types::{
    ExternalPermissionOption, ExternalPermissionOptionKind as Kind, ExternalPermissionParams,
    ExternalPermissionResponse, ExternalPermissionSubject,
};

use super::invalid;

pub(super) fn encode_params(value: ExternalPermissionParams) -> pb::ExternalPermission {
    pb::ExternalPermission {
        native_session_id: value.native_session_id,
        title: value.title,
        description: value.description,
        subject: value.subject.map(|subject| encode_subject(*subject)),
        options: value
            .options
            .into_iter()
            .map(|option| pb::ExternalPermissionOption {
                id: option.id,
                label: option.label,
                kind: match option.kind {
                    Kind::AllowOnce => pb::ExternalPermissionOptionKind::AllowOnce,
                    Kind::AllowAlways => pb::ExternalPermissionOptionKind::AllowAlways,
                    Kind::RejectOnce => pb::ExternalPermissionOptionKind::RejectOnce,
                    Kind::RejectAlways => pb::ExternalPermissionOptionKind::RejectAlways,
                    Kind::Unknown => pb::ExternalPermissionOptionKind::Unknown,
                } as i32,
            })
            .collect(),
    }
}

pub(super) fn decode_params(
    value: pb::ExternalPermission,
) -> TalosResult<ExternalPermissionParams> {
    Ok(ExternalPermissionParams {
        native_session_id: value.native_session_id,
        title: value.title,
        description: value.description,
        subject: value.subject.map(decode_subject).transpose()?.map(Box::new),
        options: value
            .options
            .into_iter()
            .map(|option| {
                Ok(ExternalPermissionOption {
                    id: option.id,
                    label: option.label,
                    kind: match pb::ExternalPermissionOptionKind::try_from(option.kind) {
                        Ok(pb::ExternalPermissionOptionKind::AllowOnce) => Kind::AllowOnce,
                        Ok(pb::ExternalPermissionOptionKind::AllowAlways) => Kind::AllowAlways,
                        Ok(pb::ExternalPermissionOptionKind::RejectOnce) => Kind::RejectOnce,
                        Ok(pb::ExternalPermissionOptionKind::RejectAlways) => Kind::RejectAlways,
                        Ok(pb::ExternalPermissionOptionKind::Unknown) => Kind::Unknown,
                        _ => return Err(invalid()),
                    },
                })
            })
            .collect::<TalosResult<_>>()?,
    })
}

fn encode_subject(value: ExternalPermissionSubject) -> pb::ExternalPermissionSubject {
    use pb::external_permission_subject::Subject;
    pb::ExternalPermissionSubject {
        subject: Some(match value {
            ExternalPermissionSubject::ToolCall { call_id, title } => {
                Subject::ToolCall(pb::ExternalPermissionToolCall { call_id, title })
            }
            ExternalPermissionSubject::Command {
                command,
                cwd,
                tool_call_id,
                terminal_id,
            } => Subject::Command(pb::ExternalPermissionCommand {
                command,
                cwd,
                tool_call_id,
                terminal_id,
            }),
            ExternalPermissionSubject::Other { kind } => Subject::OtherKind(kind),
        }),
    }
}

fn decode_subject(value: pb::ExternalPermissionSubject) -> TalosResult<ExternalPermissionSubject> {
    use pb::external_permission_subject::Subject;
    Ok(match value.subject.ok_or_else(invalid)? {
        Subject::ToolCall(value) => ExternalPermissionSubject::ToolCall {
            call_id: value.call_id,
            title: value.title,
        },
        Subject::Command(value) => ExternalPermissionSubject::Command {
            command: value.command,
            cwd: value.cwd,
            tool_call_id: value.tool_call_id,
            terminal_id: value.terminal_id,
        },
        Subject::OtherKind(kind) => ExternalPermissionSubject::Other { kind },
    })
}

pub(super) fn encode_response(value: ExternalPermissionResponse) -> pb::ExternalPermissionResponse {
    use pb::external_permission_response::Decision;
    pb::ExternalPermissionResponse {
        decision: Some(match value {
            ExternalPermissionResponse::SelectedOption { option_id } => {
                Decision::OptionId(option_id)
            }
            ExternalPermissionResponse::Cancelled => Decision::Cancelled(pb::Empty {}),
        }),
    }
}

pub(super) fn decode_response(
    value: pb::ExternalPermissionResponse,
) -> TalosResult<ExternalPermissionResponse> {
    use pb::external_permission_response::Decision;
    Ok(match value.decision.ok_or_else(invalid)? {
        Decision::OptionId(option_id) => ExternalPermissionResponse::SelectedOption { option_id },
        Decision::Cancelled(_) => ExternalPermissionResponse::Cancelled,
    })
}
