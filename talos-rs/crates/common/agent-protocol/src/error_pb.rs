//! Projection of the existing Talos error contract to Agent protobuf failures.

use crate::generated_pb_codecs as gen;
use agent_pb as pb;
use talos_error::{ApiError, ErrorCode, TalosError, TalosResult};

pub(crate) fn encode_api_failure(error: talos_error::ApiError) -> pb::Failure {
    encode_failure(&TalosError::from(error))
}

pub(crate) fn decode_api_failure(value: pb::Failure) -> TalosResult<talos_error::ApiError> {
    Ok(decode_failure(value)?.to_api_error())
}

pub fn encode_failure(error: &TalosError) -> pb::Failure {
    pb::Failure {
        error: Some(encode_api_error(error.to_api_error())),
    }
}

pub fn encode_api_error(api: ApiError) -> pb::ApiError {
    pb::ApiError {
        code: gen::encode_error_code(api.code),
        message: api.message,
        localization: api
            .localization
            .map(gen::encode_error_localization_infallible),
    }
}

pub fn decode_failure(failure: pb::Failure) -> TalosResult<TalosError> {
    decode_api_error(failure.error.ok_or_else(malformed_failure)?).map(TalosError::from)
}

pub fn decode_api_error(error: pb::ApiError) -> TalosResult<ApiError> {
    let code = gen::decode_error_code(error.code, malformed_failure)?;
    let localization = error
        .localization
        .map(gen::decode_error_localization)
        .transpose()?;
    ApiError::from_wire_parts(code, error.message, localization)
}

/// Typed business failures use protobuf details, including pre-admission failures.
pub fn encode_status(error: &TalosError) -> tonic::Status {
    use prost::Message;
    let code = match error.error_code() {
        ErrorCode::Unauthenticated | ErrorCode::ResourceExpired => tonic::Code::Unauthenticated,
        ErrorCode::PermissionDenied => tonic::Code::PermissionDenied,
        ErrorCode::InvalidRequest | ErrorCode::InvalidPath => tonic::Code::InvalidArgument,
        ErrorCode::ResourceNotFound | ErrorCode::SessionNotFound => tonic::Code::NotFound,
        ErrorCode::Timeout => tonic::Code::DeadlineExceeded,
        ErrorCode::Cancelled => tonic::Code::Cancelled,
        ErrorCode::ServiceUnavailable => tonic::Code::Unavailable,
        _ => tonic::Code::Internal,
    };
    tonic::Status::with_details(
        code,
        error.to_api_error().message,
        encode_failure(error).encode_to_vec().into(),
    )
}

pub fn decode_status(status: tonic::Status) -> TalosError {
    use prost::Message;
    if !status.details().is_empty() {
        return pb::Failure::decode(status.details())
            .map_err(|_| malformed_failure())
            .and_then(decode_failure)
            .unwrap_or_else(|error| error)
            .with_source(status);
    }
    // Tonic classifies its local deadline error as Cancelled. Preserve the
    // typed timeout cause without treating a remote cancellation as timeout.
    let mut source = std::error::Error::source(&status);
    for _ in 0..16 {
        let Some(error) = source else { break };
        if error.is::<tonic::TimeoutExpired>() {
            return TalosError::from_source(
                ErrorCode::Timeout,
                "Agent RPC response timed out",
                status,
            );
        }
        source = error.source();
    }
    let code = match status.code() {
        tonic::Code::DeadlineExceeded => ErrorCode::Timeout,
        tonic::Code::Cancelled => ErrorCode::Cancelled,
        tonic::Code::Unavailable => ErrorCode::ServiceUnavailable,
        tonic::Code::Unauthenticated => ErrorCode::Unauthenticated,
        tonic::Code::PermissionDenied => ErrorCode::PermissionDenied,
        tonic::Code::InvalidArgument => ErrorCode::InvalidRequest,
        tonic::Code::NotFound => ErrorCode::ResourceNotFound,
        _ => ErrorCode::InternalError,
    };
    TalosError::from_source(code, "Agent RPC did not complete", status)
}

pub(crate) fn malformed_failure() -> TalosError {
    TalosError::internal("Agent RPC failure payload is malformed")
}

#[cfg(test)]
mod tests {
    use super::*;
    use talos_error::ErrorLocalization;

    #[test]
    fn local_tonic_deadline_is_not_a_business_cancellation() {
        let status = tonic::Status::from_error(Box::new(tonic::TimeoutExpired(())));
        assert_eq!(status.code(), tonic::Code::Cancelled);
        assert!(decode_status(status).is_code(ErrorCode::Timeout));
        assert!(decode_status(tonic::Status::cancelled("Caller cancelled"))
            .is_code(ErrorCode::Cancelled));
    }

    #[test]
    fn malformed_wire_errors_are_rejected_and_grpc_details_preserve_localization() {
        for localization in [
            ErrorLocalization::ModelNotConfigured {
                provider: "".into(),
                model: "m".into(),
            },
            ErrorLocalization::AttachmentCountExceeded {
                limit: 4,
                actual: 3,
            },
        ] {
            assert!(decode_api_error(encode_api_error(ApiError {
                code: localization.code(),
                message: "Reviewed public explanation".into(),
                localization: Some(localization),
            }))
            .is_err());
        }
        assert!(decode_api_error(pb::ApiError {
            code: pb::ErrorCode::InternalError as i32,
            message: "x".repeat(4097),
            localization: None,
        })
        .is_err());
        for localization in [
            ErrorLocalization::AutomationRequest {
                reason: talos_error::AutomationRequestReason::SelectedModeConflict,
            },
            ErrorLocalization::AutomationRequest {
                reason: talos_error::AutomationRequestReason::GoalNotFound,
            },
            ErrorLocalization::ModelNotConfigured {
                provider: "p".into(),
                model: "m".into(),
            },
            ErrorLocalization::DefaultModelNotConfigured,
            ErrorLocalization::ComputerDeletionActive,
            ErrorLocalization::ComputerRegistrationRemoved,
            ErrorLocalization::ComputerDeletionUnverified,
        ] {
            let original = TalosError::localized(localization);
            assert_eq!(
                decode_status(encode_status(&original)).to_api_error(),
                original.to_api_error()
            );
        }
    }

    #[test]
    fn localized_rpc_failure_uses_typed_parameters_instead_of_wire_english() {
        let failure = pb::Failure {
            error: Some(pb::ApiError {
                code: pb::ErrorCode::AttachmentLimitExceeded as i32,
                message: "Remote display text changed".into(),
                localization: Some(pb::api_error::Localization::AttachmentCountExceeded(
                    pb::AttachmentCountExceeded {
                        limit: 3,
                        actual: 4,
                    },
                )),
            }),
        };
        let decoded = decode_failure(failure).unwrap();
        assert!(decoded.is_code(ErrorCode::AttachmentLimitExceeded));
        assert!(matches!(
            decoded.to_api_error().localization,
            Some(ErrorLocalization::AttachmentCountExceeded {
                limit: 3,
                actual: 4
            })
        ));
    }
}
