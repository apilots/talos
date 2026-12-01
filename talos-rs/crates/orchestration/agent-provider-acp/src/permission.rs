use agent_client_protocol::{v1, v2};
use talos_agent::AgentResult;
use talos_error::{ErrorCode, TalosError};
use talos_types::{
    ExternalPermissionOption, ExternalPermissionOptionKind, ExternalPermissionParams,
    ExternalPermissionResponse, ExternalPermissionSubject, PendingUserAction, UserActionParams,
    UserActionState,
};

pub(crate) enum Permission {
    V1(
        v1::schema::RequestPermissionRequest,
        v1::Responder<v1::schema::RequestPermissionResponse>,
    ),
    V2(
        v2::schema::RequestPermissionRequest,
        v2::Responder<v2::schema::RequestPermissionResponse>,
    ),
}

impl Permission {
    pub(crate) async fn prepare(
        &mut self,
        activity: &crate::activity::Activity,
    ) -> AgentResult<()> {
        match self {
            Self::V1(request, _) => activity
                .legacy_tool(&request.session_id, &request.tool_call)
                .await
                .map(|_| ()),
            Self::V2(request, _) => {
                if let Some(v2::schema::RequestPermissionSubject::ToolCall(subject)) =
                    &request.subject
                {
                    activity
                        .update(&v2::schema::UpdateSessionNotification::new(
                            request.session_id.clone(),
                            v2::schema::SessionUpdate::ToolCallUpdate(subject.tool_call.clone()),
                        ))
                        .await?;
                }
                Ok(())
            }
        }
    }

    pub(crate) fn pending(&self, action_id: String) -> PendingUserAction {
        let params = match self {
            Self::V1(request, _) => ExternalPermissionParams {
                scope: talos_types::ExternalInteractionScope::Session {
                    session_id: request.session_id.0.to_string(),
                    tool_call_id: Some(request.tool_call.tool_call_id.0.to_string()),
                },
                title: request
                    .tool_call
                    .fields
                    .title
                    .clone()
                    .unwrap_or_else(|| "External Agent permission".into()),
                description: None,
                subject: Some(Box::new(ExternalPermissionSubject::ToolCall {
                    call_id: request.tool_call.tool_call_id.0.to_string(),
                    title: request.tool_call.fields.title.clone(),
                })),
                options: request
                    .options
                    .iter()
                    .map(|option| ExternalPermissionOption {
                        id: option.option_id.0.to_string(),
                        label: option.name.clone(),
                        kind: match option.kind {
                            v1::schema::PermissionOptionKind::AllowOnce => {
                                ExternalPermissionOptionKind::AllowOnce
                            }
                            v1::schema::PermissionOptionKind::AllowAlways => {
                                ExternalPermissionOptionKind::AllowAlways
                            }
                            v1::schema::PermissionOptionKind::RejectOnce => {
                                ExternalPermissionOptionKind::RejectOnce
                            }
                            v1::schema::PermissionOptionKind::RejectAlways => {
                                ExternalPermissionOptionKind::RejectAlways
                            }
                            _ => ExternalPermissionOptionKind::Unknown,
                        },
                    })
                    .collect(),
            },
            Self::V2(request, _) => ExternalPermissionParams {
                scope: talos_types::ExternalInteractionScope::Session {
                    session_id: request.session_id.0.to_string(),
                    tool_call_id: request.subject.as_ref().and_then(|subject| match subject {
                        v2::schema::RequestPermissionSubject::ToolCall(subject) => {
                            Some(subject.tool_call.tool_call_id.0.to_string())
                        }
                        v2::schema::RequestPermissionSubject::Command(subject) => {
                            subject.tool_call_id.as_ref().map(|id| id.0.to_string())
                        }
                        _ => None,
                    }),
                },
                title: request.title.clone(),
                description: request.description.clone(),
                subject: request.subject.as_ref().map(|subject| {
                    Box::new(match subject {
                        v2::schema::RequestPermissionSubject::ToolCall(subject) => {
                            ExternalPermissionSubject::ToolCall {
                                call_id: subject.tool_call.tool_call_id.0.to_string(),
                                title: crate::tools::value(subject.tool_call.title.clone()),
                            }
                        }
                        v2::schema::RequestPermissionSubject::Command(subject) => {
                            ExternalPermissionSubject::Command {
                                command: subject.command.clone(),
                                cwd: subject.cwd.0.to_string_lossy().into_owned(),
                                tool_call_id: subject
                                    .tool_call_id
                                    .as_ref()
                                    .map(|id| id.0.to_string()),
                                terminal_id: subject
                                    .terminal_id
                                    .as_ref()
                                    .map(|id| id.0.to_string()),
                            }
                        }
                        v2::schema::RequestPermissionSubject::Other(subject) => {
                            ExternalPermissionSubject::Other {
                                kind: subject.type_.clone(),
                            }
                        }
                        _ => ExternalPermissionSubject::Other {
                            kind: "unknown".into(),
                        },
                    })
                }),
                options: request
                    .options
                    .iter()
                    .map(|option| ExternalPermissionOption {
                        id: option.option_id.0.to_string(),
                        label: option.name.clone(),
                        kind: match option.kind {
                            v2::schema::PermissionOptionKind::AllowOnce => {
                                ExternalPermissionOptionKind::AllowOnce
                            }
                            v2::schema::PermissionOptionKind::AllowAlways => {
                                ExternalPermissionOptionKind::AllowAlways
                            }
                            v2::schema::PermissionOptionKind::RejectOnce => {
                                ExternalPermissionOptionKind::RejectOnce
                            }
                            v2::schema::PermissionOptionKind::RejectAlways => {
                                ExternalPermissionOptionKind::RejectAlways
                            }
                            _ => ExternalPermissionOptionKind::Unknown,
                        },
                    })
                    .collect(),
            },
        };
        let call_id = match params.subject.as_deref() {
            Some(ExternalPermissionSubject::ToolCall { call_id, .. }) => call_id.clone(),
            Some(ExternalPermissionSubject::Command {
                tool_call_id: Some(call_id),
                ..
            }) => call_id.clone(),
            _ => action_id.clone(),
        };
        PendingUserAction {
            external_scope: Some(Box::new(params.scope.clone())),
            action_id,
            call_id,
            item_id: None,
            state: UserActionState::Pending,
            params: UserActionParams::ExternalPermission(params),
        }
    }

    pub(crate) fn reject(self, error: agent_client_protocol::Error) -> AgentResult<()> {
        match self {
            Self::V1(_, responder) => responder.respond_with_error(error),
            Self::V2(_, responder) => responder.respond_with_error(error),
        }
        .map_err(crate::protocol::protocol_error)
    }

    pub(crate) fn cancellation(&self) -> agent_client_protocol::RequestCancellation {
        match self {
            Self::V1(_, responder) => responder.cancellation(),
            Self::V2(_, responder) => responder.cancellation(),
        }
    }

    pub(crate) fn respond(self, response: &ExternalPermissionResponse) -> AgentResult<()> {
        match self {
            Self::V1(request, responder) => {
                use v1::schema::*;
                let outcome = match response {
                    ExternalPermissionResponse::SelectedOption { option_id } => {
                        let option = request
                            .options
                            .iter()
                            .find(|option| option.option_id.0.as_ref() == option_id)
                            .ok_or_else(invalid_selection)?;
                        RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(
                            option.option_id.clone(),
                        ))
                    }
                    ExternalPermissionResponse::Cancelled => RequestPermissionOutcome::Cancelled,
                };
                responder.respond(RequestPermissionResponse::new(outcome))
            }
            Self::V2(request, responder) => {
                use v2::schema::*;
                let outcome = match response {
                    ExternalPermissionResponse::SelectedOption { option_id } => {
                        let option = request
                            .options
                            .iter()
                            .find(|option| option.option_id.0.as_ref() == option_id)
                            .ok_or_else(invalid_selection)?;
                        RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(
                            option.option_id.clone(),
                        ))
                    }
                    ExternalPermissionResponse::Cancelled => {
                        CancelledPermissionOutcome::new().into()
                    }
                };
                responder.respond(RequestPermissionResponse::new(outcome))
            }
        }
        .map_err(crate::protocol::protocol_error)
    }
}

fn invalid_selection() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "The selected external Agent permission option is unavailable",
    )
}
