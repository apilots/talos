use async_trait::async_trait;
use serde::de::DeserializeOwned;
use serde_json::Value;
use talos_error::TalosResult;
use talos_tools_sandbox::{RequestedFileSystemAccess, ToolSandboxOperationKind};

use crate::context::ToolContext;
use crate::output::{ToolDispatchOutcome, ToolOutputPayload};
use crate::spec::{
    ToolBehaviorFlags, ToolParallelism, ToolPayloadKind, ToolResultPolicy, ToolSource,
    ToolVisibility,
};

/// Base trait for all tools
#[async_trait]
pub trait Tool: Send + Sync {
    /// Canonical public tool name.
    fn name(&self) -> &str;

    /// Internal implementation name. Defaults to canonical public name.
    fn internal_name(&self) -> &str {
        self.name()
    }

    /// Temporary or backward-compatible aliases.
    fn aliases(&self) -> &'static [&'static str] {
        &[]
    }

    /// Human-facing label.
    fn user_facing_name(&self) -> &str {
        self.name()
    }

    /// Tool description
    fn description(&self) -> &str;

    /// Tool input JSON schema.
    fn parameters_schema(&self) -> Option<Value> {
        None
    }

    /// Validate raw tool input before dispatch enters the runtime body.
    fn validate_input(&self, _input: &Value) -> TalosResult<()> {
        Ok(())
    }

    /// Check tool-specific permissions before dispatch enters the runtime body.
    fn check_permissions(&self, _input: &Value, _context: &ToolContext) -> TalosResult<()> {
        Ok(())
    }

    fn source(&self) -> ToolSource {
        ToolSource::Local
    }

    fn payload_kind(&self) -> ToolPayloadKind {
        ToolPayloadKind::Function
    }

    fn visibility(&self) -> ToolVisibility {
        ToolVisibility::DefaultVisible
    }

    /// Declares the sandbox operation enforced before this local tool executes.
    fn sandbox_operation(&self) -> Option<ToolSandboxOperationKind> {
        None
    }

    /// Returns normalized filesystem facts for a filesystem-enforced invocation.
    fn requested_file_system_access(
        &self,
        _input: &Value,
        _context: &ToolContext,
    ) -> TalosResult<Vec<RequestedFileSystemAccess>> {
        Ok(Vec::new())
    }

    fn parallelism(&self) -> ToolParallelism {
        if self.behavior_flags().concurrency_safe {
            ToolParallelism::ParallelSafe
        } else {
            ToolParallelism::SerialOnly
        }
    }

    fn mutating(&self) -> bool {
        !self.behavior_flags().read_only
    }

    fn behavior_flags(&self) -> ToolBehaviorFlags {
        ToolBehaviorFlags::read_only()
    }

    fn result_policy(&self) -> ToolResultPolicy {
        ToolResultPolicy::default()
    }

    /// Produce the structured tool payload consumed by the runtime.
    async fn execute_payload(
        &self,
        input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolOutputPayload>;

    /// Execute the tool or suspend it until typed user input is available.
    async fn execute_outcome(
        &self,
        input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolDispatchOutcome> {
        self.execute_payload(input, context)
            .await
            .map(ToolDispatchOutcome::executed)
    }
}

pub fn json_schema_for<T: schemars::JsonSchema>() -> Value {
    serde_json::to_value(schemars::schema_for!(T))
        .expect("statically derived Tool argument schema must serialize")
}

pub fn json_schema_with_required<T: schemars::JsonSchema>(required: &[&str]) -> Value {
    let mut schema = json_schema_for::<T>();
    if let Some(array) = schema.as_object_mut().and_then(|obj| {
        obj.entry("required")
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
    }) {
        for field in required {
            let value = Value::String((*field).to_string());
            if !array.contains(&value) {
                array.push(value);
            }
        }
    }
    schema
}

pub(crate) fn require_non_empty_field<'a>(input: &'a Value, field: &str) -> TalosResult<&'a str> {
    input
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            talos_error::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                format!("{field} is required"),
            )
        })
}

pub fn decode_tool_input<T>(input: Value, tool_name: &str) -> TalosResult<T>
where
    T: DeserializeOwned,
{
    serde_json::from_value(input).map_err(|err| {
        talos_error::TalosError::new(
            talos_error::ErrorCode::ToolExecutionFailed,
            format!("invalid {} arguments: {}", tool_name, err),
        )
    })
}

pub fn decode_tool_request<T>(input: Value, tool_name: &str) -> TalosResult<T>
where
    T: DeserializeOwned,
{
    serde_json::from_value(input).map_err(|err| {
        talos_error::TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            format!("invalid {tool_name} arguments: {err}"),
        )
    })
}

#[cfg(test)]
#[path = "trait_tests.rs"]
mod tests;
