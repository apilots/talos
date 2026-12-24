use sha2::{Digest, Sha256};

use talos_agent_api::AgentUserInput;
use talos_error::{TalosError, TalosResult};
#[cfg(test)]
use talos_types::StartTurnResponse;

mod agent_execution;
mod service;
pub(crate) mod session_gate;
mod types;

pub(crate) use agent_execution::AgentExecutionDriver;
pub(crate) use agent_protocol::{completed_agent_user_input, completed_user_action_message};
pub(crate) use service::{PlacementAccepted, TurnService};
#[doc(hidden)]
pub use session_gate::SessionGate;
pub(crate) use types::{PreparedTurnSubmission, TurnRetryParams};

pub(crate) use agent_protocol::{validate_active_turn_input, validate_user_input};
fn validate_retry_request(request: &TurnRetryParams) -> TalosResult<()> {
    if request.client_message_id.trim().is_empty() {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "client_message_id is required".to_string(),
        ));
    }
    if request.retry_of_message_id.trim().is_empty() {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "retry_of_message_id is required".to_string(),
        ));
    }
    Ok(())
}

fn retry_idempotency_key(request: &TurnRetryParams) -> String {
    format!(
        "retry_{}_{}",
        request.client_message_id, request.retry_of_message_id
    )
}

#[cfg(test)]
#[path = "turn_tests.rs"]
mod tests;

pub(crate) fn turn_submission_hash(
    session_id: &str,
    input: &AgentUserInput,
) -> TalosResult<String> {
    let canonical = serde_json::json!({
        "session_id": session_id,
        "input": input,
    });
    let bytes = serde_json::to_vec(&canonical).map_err(|err| {
        TalosError::internal_with_source(
            "Failed to serialize the turn request; technical details were withheld.",
            err,
        )
    })?;
    let digest = Sha256::digest(bytes);
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub(crate) fn start_turn_hash(
    request: &talos_types::StartTurnRequest,
    provider_kind: talos_types::AgentProviderKind,
    bound_agent_id: Option<&str>,
) -> TalosResult<String> {
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Fingerprint<'a> {
        node_id: &'a Option<String>,
        session_id: &'a str,
        input: &'a AgentUserInput,
        git_placement: &'a Option<talos_types::GitPlacement>,
        model_selection: &'a Option<talos_types::ModelSelection>,
        user_permission_mode: &'a Option<talos_types::UserPermissionMode>,
        project_id: &'a Option<String>,
        current_directory: &'a Option<std::path::PathBuf>,
        client_request_id: &'a Option<String>,
        provider_kind: talos_types::AgentProviderKind,
        #[serde(skip_serializing_if = "Option::is_none")]
        bound_agent_id: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        requested_provider_kind: &'a Option<talos_types::AgentProviderKind>,
    }
    let fingerprint = Fingerprint {
        node_id: &request.node_id,
        session_id: &request.session_id,
        input: &request.input,
        git_placement: &request.git_placement,
        model_selection: &request.model_selection,
        user_permission_mode: &request.user_permission_mode,
        project_id: &request.project_id,
        current_directory: &request.current_directory,
        client_request_id: &request.client_request_id,
        provider_kind,
        bound_agent_id,
        requested_provider_kind: &request.provider_kind,
    };
    let bytes = serde_json::to_vec(&fingerprint).map_err(|error| {
        TalosError::internal_with_source(
            "Failed to serialize the turn request; technical details were withheld.",
            error,
        )
    })?;
    let digest = Sha256::digest(bytes);
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}
