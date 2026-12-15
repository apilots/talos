use std::collections::BTreeMap;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    UserActionParams, UserActionResponse, UserFormField, UserFormFieldKind, UserFormParams,
    UserFormResponse, UserFormValue,
};

use crate::spec::{ToolBehaviorFlags, ToolVisibility};
use crate::{decode_tool_input, Tool, ToolContext, ToolDispatchOutcome, ToolOutputPayload};

pub struct AskUserFormTool;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AskUserFormRequest {
    title: String,
    #[serde(default)]
    description: Option<String>,
    fields: Vec<AskUserFormFieldRequest>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AskUserFormFieldRequest {
    name: String,
    label: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    required: bool,
    kind: UserFormFieldKind,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(
    tag = "status",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum FormToolResultOutcome {
    Submitted {
        values: BTreeMap<String, UserFormValue>,
    },
    Cancelled,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct FormToolResult {
    title: String,
    #[serde(flatten)]
    outcome: FormToolResultOutcome,
}

#[async_trait]
impl Tool for AskUserFormTool {
    tool_names!("AskUserForm", alias = "ask_user_form");

    fn description(&self) -> &str {
        "Present a structured multi-field form to collect user inputs (text, single-select, multi-select, boolean, or numeric fields). Use AskUserQuestion for a single multiple-choice question, and AskUserForm when gathering multiple fields or typed inputs."
    }

    fn visibility(&self) -> ToolVisibility {
        ToolVisibility::DefaultVisible
    }

    fn behavior_flags(&self) -> ToolBehaviorFlags {
        ToolBehaviorFlags {
            requires_user_interaction: true,
            ..Default::default()
        }
    }

    output_budget!(16 * 1024, preview_lines = 30, persist = false);

    fn parameters_schema(&self) -> Option<Value> {
        let option = option_schema();
        Some(serde_json::json!({
            "type": "object",
            "required": ["title", "fields"],
            "additionalProperties": false,
            "properties": {
                "title": { "type": "string", "minLength": 1 },
                "description": { "type": "string" },
                "fields": {
                    "type": "array",
                    "minItems": 1,
                    "items": {
                        "type": "object",
                        "required": ["name", "label", "kind"],
                        "additionalProperties": false,
                        "properties": {
                            "name": { "type": "string", "minLength": 1 },
                            "label": { "type": "string", "minLength": 1 },
                            "description": { "type": "string" },
                            "required": { "type": "boolean" },
                            "kind": {
                                "oneOf": [
                                    {
                                        "type": "object",
                                        "required": ["type"],
                                        "additionalProperties": false,
                                        "properties": {
                                            "type": { "const": "text" },
                                            "minLength": { "type": "integer", "minimum": 0 },
                                            "maxLength": { "type": "integer", "minimum": 0 },
                                            "format": { "type": "string", "enum": ["plain", "email", "uri", "date", "dateTime"] },
                                            "default": { "type": "string" }
                                        }
                                    },
                                    {
                                        "type": "object",
                                        "required": ["type", "options"],
                                        "additionalProperties": false,
                                        "properties": {
                                            "type": { "const": "singleSelect" },
                                            "options": { "type": "array", "minItems": 1, "items": option.clone() },
                                            "default": { "type": "string" }
                                        }
                                    },
                                    {
                                        "type": "object",
                                        "required": ["type", "options"],
                                        "additionalProperties": false,
                                        "properties": {
                                            "type": { "const": "multiSelect" },
                                            "options": { "type": "array", "minItems": 1, "items": option },
                                            "minItems": { "type": "integer", "minimum": 0 },
                                            "maxItems": { "type": "integer", "minimum": 0 },
                                            "default": { "type": "array", "items": { "type": "string" } }
                                        }
                                    },
                                    {
                                        "type": "object",
                                        "required": ["type"],
                                        "additionalProperties": false,
                                        "properties": {
                                            "type": { "const": "boolean" },
                                            "default": { "type": "boolean" }
                                        }
                                    },
                                    {
                                        "type": "object",
                                        "required": ["type", "integer"],
                                        "additionalProperties": false,
                                        "properties": {
                                            "type": { "const": "number" },
                                            "integer": { "type": "boolean" },
                                            "minimum": { "type": "number" },
                                            "maximum": { "type": "number" },
                                            "default": { "type": "number" }
                                        }
                                    }
                                ]
                            }
                        }
                    }
                }
            }
        }))
    }

    async fn execute_payload(
        &self,
        input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        let request: AskUserFormRequest = decode_tool_input(input, self.name())?;
        let params = form_params(request);
        params.validate()?;
        let call_id = context
            .current_call_id()
            .ok_or_else(|| TalosError::internal("AskUserForm is missing its tool call id"))?;
        let response = context
            .get_user_action_response(call_id)
            .ok_or_else(|| TalosError::internal("AskUserForm is missing its user response"))?;
        UserActionParams::Form(params.clone()).validate_response(&response)?;
        let UserActionResponse::Form(form_response) = response else {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "AskUserForm received a mismatched user action response",
            ));
        };
        let result = form_tool_result(&params, form_response);
        ToolOutputPayload::success_json(&result, "serialize AskUserForm result")
    }

    async fn execute_outcome(
        &self,
        input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolDispatchOutcome> {
        let request: AskUserFormRequest = decode_tool_input(input.clone(), self.name())?;
        let params = form_params(request);
        params.validate()?;
        let call_id = context
            .current_call_id()
            .ok_or_else(|| TalosError::internal("AskUserForm is missing its tool call id"))?;
        if context.get_user_action_response(call_id).is_none() {
            return Ok(ToolDispatchOutcome::pending_form(self.name(), params));
        }
        self.execute_payload(input, context)
            .await
            .map(ToolDispatchOutcome::executed)
    }
}

fn option_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "required": ["id", "label"],
        "additionalProperties": false,
        "properties": {
            "id": { "type": "string", "minLength": 1 },
            "label": { "type": "string", "minLength": 1 },
            "description": { "type": "string" }
        }
    })
}

fn form_params(request: AskUserFormRequest) -> UserFormParams {
    UserFormParams {
        title: request.title,
        description: request.description,
        fields: request
            .fields
            .into_iter()
            .map(|field| UserFormField {
                name: field.name,
                label: field.label,
                description: field.description,
                required: field.required,
                kind: field.kind,
            })
            .collect(),
    }
}

fn form_tool_result(params: &UserFormParams, response: UserFormResponse) -> FormToolResult {
    let outcome = match response {
        UserFormResponse::Submitted { values } => FormToolResultOutcome::Submitted { values },
        UserFormResponse::Cancelled => FormToolResultOutcome::Cancelled,
    };
    FormToolResult {
        title: params.title.clone(),
        outcome,
    }
}

#[cfg(test)]
#[path = "ask_user_form_tests.rs"]
mod tests;
