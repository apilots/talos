use super::{ApiError, ErrorCode, TalosError};
use std::error::Error;

#[test]
fn public_detail_is_bounded_and_cannot_inject_control_characters() {
    let detail = format!("first\nsecond\r{}", "x".repeat(3000));
    let error = TalosError::new(ErrorCode::InternalError, "Failure.").with_public_detail(&detail);
    let message = error.to_api_error().message;
    assert!(message.starts_with("Failure. Details: first second "));
    assert!(!message.contains('\n'));
    assert!(message.ends_with(" [truncated]"));
    assert_eq!(
        message
            .strip_prefix("Failure. Details: ")
            .unwrap()
            .chars()
            .count(),
        2048
    );
}

#[test]
fn augmented_public_message_round_trips_at_the_wire_limit() {
    let error = TalosError::new(ErrorCode::InternalError, "测".repeat(3600))
        .with_public_detail(&"详".repeat(2000));
    let wire = error.to_api_error();
    assert!(wire.message.contains(" Details: "));
    assert!(wire.message.ends_with(" [truncated]"));
    assert_eq!(
        serde_json::from_value::<ApiError>(serde_json::to_value(&wire).unwrap()).unwrap(),
        wire
    );
    let localized = TalosError::localized(super::ErrorLocalization::ComputerDeletionActive)
        .with_public_detail("Extra explanation.")
        .to_api_error();
    assert!(localized.message.contains("Extra explanation."));
    assert!(localized.localization.is_none());
}

#[test]
fn context_and_clone_keep_original_source_and_capture() {
    let original = TalosError::from_source(
        ErrorCode::PermissionDenied,
        "read session",
        std::io::Error::new(std::io::ErrorKind::PermissionDenied, "access denied"),
    );
    let contextual = original.clone().context("resume turn");
    assert!(std::ptr::eq(original.backtrace(), contextual.backtrace()));
    assert!(std::ptr::eq(
        original.source().unwrap(),
        contextual.source().unwrap()
    ));
    assert_eq!(contextual.location(), original.location());
    assert_eq!(contextual.to_api_error(), original.to_api_error());
    assert_eq!(contextual.diagnostic_message(), "resume turn: read session");
    assert_ne!(
        contextual.backtrace().status(),
        std::backtrace::BacktraceStatus::Disabled
    );
}

#[test]
fn anyhow_context_enters_internal_without_stringifying_its_chain() {
    let cause = anyhow::Error::new(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "access denied",
    ))
    .context("read configuration");
    let error = TalosError::internal_with_source("start service", cause);
    let source = error.source().unwrap();
    assert_eq!(source.to_string(), "read configuration");
    assert_eq!(source.source().unwrap().to_string(), "access denied");
}

#[test]
fn api_error_uses_code_default_message() {
    assert_eq!(
        ApiError::new(ErrorCode::ResourceNotFound),
        ApiError {
            code: ErrorCode::ResourceNotFound,
            message: "Resource not found".to_string(),
            localization: None,
        }
    );
}

#[test]
fn error_code_serializes_as_camel_case() {
    let value = serde_json::to_string(&ErrorCode::ActiveTurnRunning).unwrap();
    assert_eq!(value, "\"activeTurnRunning\"");
    let decoded: ErrorCode = serde_json::from_str(&value).unwrap();
    assert_eq!(decoded, ErrorCode::ActiveTurnRunning);
}

#[test]
fn message_queue_full_has_stable_wire_value_and_message() {
    let value = serde_json::to_string(&ErrorCode::MessageQueueFull).unwrap();

    assert_eq!(value, "\"messageQueueFull\"");
    assert_eq!(
        ApiError::new(ErrorCode::MessageQueueFull),
        ApiError {
            code: ErrorCode::MessageQueueFull,
            message: "Message queue is full".to_string(),
            localization: None,
        }
    );
}

#[test]
fn message_queue_busy_has_stable_wire_value_and_message() {
    let value = serde_json::to_string(&ErrorCode::MessageQueueBusy).unwrap();

    assert_eq!(value, "\"messageQueueBusy\"");
    assert_eq!(
        ApiError::new(ErrorCode::MessageQueueBusy),
        ApiError {
            code: ErrorCode::MessageQueueBusy,
            message: "Message queue message is busy".to_string(),
            localization: None,
        }
    );
}

#[test]
fn unregistered_error_code_fails_to_decode() {
    let error = serde_json::from_str::<ErrorCode>("\"futureCode\"").unwrap_err();
    assert!(error.is_data());
}

#[test]
fn business_and_internal_explanations_are_not_replaced_by_code_defaults() {
    assert_eq!(
        TalosError::new(ErrorCode::InvalidRequest, "bad request detail").to_api_error(),
        ApiError::with_message(ErrorCode::InvalidRequest, "bad request detail")
    );
    assert_eq!(
        TalosError::internal("Failed to load session: database is locked.").to_api_error(),
        ApiError::with_message(
            ErrorCode::InternalError,
            "Failed to load session: database is locked."
        )
    );
}

#[test]
fn talos_error_keeps_internal_diagnostics_out_of_public_error() {
    let error = TalosError::internal_with_source(
        "Failed to read configuration; technical details were withheld.",
        std::io::Error::other("secret path leaked"),
    )
    .context("private operation context");

    assert!(error.is_internal());
    assert!(error
        .diagnostic_message()
        .contains("private operation context"));
    assert_eq!(error.source().unwrap().to_string(), "secret path leaked");
    assert_eq!(
        error.to_api_error(),
        ApiError::with_message(
            ErrorCode::InternalError,
            "Failed to read configuration; technical details were withheld."
        )
    );
}

#[test]
fn redact_message_preserves_code_and_capture_while_clearing_raw_details() {
    let original = TalosError::from_source(
        ErrorCode::ProviderUnavailable,
        "raw secret public",
        std::io::Error::other("raw secret source"),
    )
    .context("raw secret context");
    let orig_bt = original.backtrace() as *const _;
    let orig_loc = original.location();

    let redacted = original
        .redact_message("Safe public failure")
        .with_source(std::io::Error::other("safe code"));

    assert!(std::ptr::eq(redacted.backtrace(), orig_bt));
    assert_eq!(redacted.location(), orig_loc);
    assert_eq!(
        redacted.to_api_error(),
        ApiError::with_message(ErrorCode::ProviderUnavailable, "Safe public failure")
    );
    assert_eq!(redacted.diagnostic_message(), "Safe public failure");
    assert_eq!(redacted.source().unwrap().to_string(), "safe code");
    assert!(!redacted.diagnostic_message().contains("raw secret"));
    assert!(!redacted.to_api_error().message.contains("raw secret"));
}
