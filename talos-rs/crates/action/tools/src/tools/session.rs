//! Explicit model operations over the trusted current Session's Worker.
use crate::output_budget::MAX_MODEL_TOOL_BYTES;
use crate::spec::{ToolBehaviorFlags, ToolVisibility};
use crate::{json_schema_for, Tool, ToolContext, ToolOutputPayload};
use async_trait::async_trait;
use serde_json::{json, Value};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{SessionToolAction, SessionToolListRequest};

/// Leave room for the envelope and cursor in the final model projection.
pub const MAX_SESSION_RESULT_BYTES: usize = MAX_MODEL_TOOL_BYTES * 3 / 4;
pub const MAX_SESSION_SERIALIZED_BYTES: usize = MAX_MODEL_TOOL_BYTES;

pub struct SessionTool;

#[async_trait]
impl Tool for SessionTool {
    fn name(&self) -> &str {
        "session"
    }

    fn description(&self) -> &str {
        "List primary Sessions on this Worker within the current user, workspace and project scope. Session identity, user and workspace come from the current trusted invocation."
    }

    fn parameters_schema(&self) -> Option<Value> {
        let mut schema = json_schema_for::<SessionToolAction>();
        let Some(object) = schema.as_object_mut() else {
            return Some(schema);
        };
        if let Some(variant) = object
            .get("oneOf")
            .and_then(Value::as_array)
            .filter(|variants| variants.len() == 1)
            .and_then(|variants| variants.first())
            .and_then(Value::as_object)
            .cloned()
        {
            object.remove("oneOf");
            for (key, value) in variant {
                object.insert(key, value);
            }
        }
        if let Some(limit) = object
            .get_mut("properties")
            .and_then(Value::as_object_mut)
            .and_then(|props| props.get_mut("limit"))
            .and_then(Value::as_object_mut)
        {
            limit.insert("minimum".into(), json!(1));
        }
        Some(schema)
    }

    fn visibility(&self) -> ToolVisibility {
        ToolVisibility::DefaultVisible
    }

    fn behavior_flags(&self) -> ToolBehaviorFlags {
        ToolBehaviorFlags::read_only_parallel()
    }

    output_budget!(
        MAX_SESSION_RESULT_BYTES,
        preview_lines = 20,
        persist = false
    );

    fn validate_input(&self, input: &Value) -> TalosResult<()> {
        action(input.clone()).map(|_| ())
    }

    async fn execute_payload(
        &self,
        input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        let SessionToolAction::List {
            project_id: requested_project_id,
            cursor,
            limit,
        } = action(input)?;
        let caller = context.trusted_caller(
            ErrorCode::PermissionDenied,
            "Session operations require a trusted Worker invocation.",
        )?;
        if context.user_id().trim().is_empty() {
            return Err(unavailable());
        }
        context
            .current_call_id()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(unavailable)?;
        let control = context.session_control().ok_or_else(unavailable)?;
        let max_output_bytes = context
            .kernel_config()
            .map_or(MAX_MODEL_TOOL_BYTES, |config| {
                config.tool_result_max_bytes.min(MAX_MODEL_TOOL_BYTES)
            });
        let result = control
            .list(SessionToolListRequest {
                caller,
                max_output_bytes,
                user_id: context.user_id().to_owned(),
                requested_project_id,
                cursor,
                limit,
            })
            .await?;
        let payload_bytes = serde_json::to_vec(&result)
            .map_err(|error| {
                TalosError::internal_with_source("Encode Session list result.", error)
            })?
            .len();
        if payload_bytes > MAX_SESSION_RESULT_BYTES {
            return Err(TalosError::new(
                ErrorCode::ToolExecutionFailed,
                "Session list result exceeds the tool payload budget.",
            ));
        }
        let payload = ToolOutputPayload::success_json(&result, "encode session list result")?;
        if session_model_envelope_bytes(&payload)? > max_output_bytes {
            return Err(TalosError::new(
                ErrorCode::ToolExecutionFailed,
                "Session list result exceeds the serialized tool budget.",
            ));
        }
        Ok(payload)
    }
}

pub fn session_model_envelope_bytes(payload: &ToolOutputPayload) -> TalosResult<usize> {
    let value = crate::output_budget::model_payload_from_envelope(&payload.envelope());
    serde_json::to_vec(&value)
        .map(|bytes| bytes.len())
        .map_err(|error| TalosError::internal_with_source("Measure Session tool envelope.", error))
}

fn action(input: Value) -> TalosResult<SessionToolAction> {
    let parsed: SessionToolAction = serde_json::from_value(input).map_err(|error| {
        TalosError::from_source(
            ErrorCode::InvalidRequest,
            "Invalid session tool action.",
            error,
        )
    })?;
    match &parsed {
        SessionToolAction::List {
            project_id,
            cursor,
            limit,
        } => {
            if *limit == Some(0) {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Session list limit must be at least 1.",
                ));
            }
            if project_id.as_deref().is_some_and(|id| id.trim().is_empty()) {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Session list projectId cannot be empty.",
                ));
            }
            if cursor.as_deref().is_some_and(|c| c.trim().is_empty()) {
                return Err(TalosError::new(
                    ErrorCode::InvalidCursor,
                    "Session list cursor cannot be empty.",
                ));
            }
        }
    }
    Ok(parsed)
}

fn unavailable() -> TalosError {
    TalosError::new(
        ErrorCode::PermissionDenied,
        "Session operations require a trusted Worker invocation.",
    )
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
