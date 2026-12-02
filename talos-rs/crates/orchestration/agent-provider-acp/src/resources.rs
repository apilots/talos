//! Existing Worker tools exposed through the official MCP-over-ACP service.
use std::sync::Arc;
use talos_agent::{AgentContext, AgentFuture, AgentResult};
use talos_tools::{ToolContext, ToolExecutorPort};

/// Resolve only the resources admitted for this exact invocation.
pub type AcpResourceResolver =
    Arc<dyn Fn(&AgentContext) -> AgentFuture<'static, AgentResult<AcpToolResources>> + Send + Sync>;

/// A revocable invocation loan. It must never become a Session-lifetime grant.
#[derive(Clone)]
pub struct AcpToolResources {
    pub executor: Arc<dyn ToolExecutorPort>,
    pub context: ToolContext,
    check: Arc<dyn Fn() -> AgentResult<()> + Send + Sync>,
    attachments: Option<AuthorizedAttachments>,
}
#[derive(Clone)]
struct AuthorizedAttachments {
    reader: Arc<dyn talos_agent::AttachmentReader>,
    scope: talos_agent::TurnFileScope,
}
impl AcpToolResources {
    pub fn new(
        executor: Arc<dyn ToolExecutorPort>,
        context: ToolContext,
        check: Arc<dyn Fn() -> AgentResult<()> + Send + Sync>,
    ) -> Self {
        Self {
            executor,
            context,
            check,
            attachments: None,
        }
    }

    /// Retain the exact admitted owner/project scope with the existing File reader.
    pub fn with_attachment_reader(
        mut self,
        reader: Arc<dyn talos_agent::AttachmentReader>,
        scope: talos_agent::TurnFileScope,
    ) -> Self {
        self.attachments = Some(AuthorizedAttachments { reader, scope });
        self
    }

    /// Recheck after user interaction and before each execution attempt.
    pub fn check_active(&self) -> AgentResult<()> {
        (self.check)()
    }
}

/// Parent Session validates ACP root/announced-child identity before resolving.
pub(crate) type McpResolve = Arc<
    dyn Fn(Option<String>, Option<String>) -> AgentFuture<'static, AgentResult<AcpToolResources>>
        + Send
        + Sync,
>;
/// Dropping this future must withdraw the exact pending action.
pub(crate) type McpInteract = Arc<
    dyn Fn(
            talos_types::ExternalInteractionScope,
            talos_types::PendingUserAction,
        ) -> AgentFuture<'static, AgentResult<talos_types::UserActionResponse>>
        + Send
        + Sync,
>;

#[derive(Clone)]
pub(crate) struct McpCallbacks {
    pub resolve: McpResolve,
    pub interact: McpInteract,
}

use agent_client_protocol::{
    mcp_server::{
        McpAdmission, McpOutcome, McpRejection, McpRequest, McpRequestContext, McpServer,
        McpService,
    },
    role, Error, NullRun,
};
use serde_json::{json, Value};
use talos_tools::{InvocationCancellation, ToolDispatchOutcome, ToolPending, ToolSelectionRequest};
use talos_types::{PendingUserAction, UserActionParams, UserActionResponse, UserActionState};

/// One service retains no execution context; each request obtains a fresh checked loan.
pub(crate) fn mcp_server(callbacks: McpCallbacks) -> McpServer<role::acp::Agent> {
    McpServer::new_service("talos", callbacks, NullRun)
}
impl McpService<role::acp::Agent> for McpCallbacks {
    fn admit(
        &self,
        request: McpAdmission,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), McpRejection>> + Send>> {
        let resolve = self.resolve.clone();
        Box::pin(async move {
            let session = request.session_id().map(|id| id.0.to_string());
            if session.is_none() {
                return Err(McpRejection::session_required());
            }
            let resources = resolve(session, request.tool_call_id().map(|id| id.0.to_string()))
                .await
                .map_err(|error| McpRejection::session_rejected(error.to_api_error().message))?;
            resources
                .check_active()
                .map_err(|error| McpRejection::session_rejected(error.to_api_error().message))
        })
    }
    fn execute(
        &self,
        request: McpRequest,
        context: McpRequestContext<role::acp::Agent>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<McpOutcome, Error>> + Send>>
    {
        let callbacks = self.clone();
        Box::pin(async move {
            let resources = (callbacks.resolve)(
                context.session_id().map(|id| id.0.to_string()),
                context.tool_call_id().map(|id| id.0.to_string()),
            )
            .await
            .map_err(safe_error)?;
            resources.check_active().map_err(safe_error)?;
            match request.method.as_str() {
                "tools/list" => Ok(McpOutcome::Result(tool_list(&resources))),
                "tools/call" => call_tool(callbacks, resources, request, context).await,
                _ => Ok(McpOutcome::Error(
                    agent_client_protocol::v1::schema::McpError::new(-32601, "Method not found"),
                )),
            }
        })
    }
}

fn tool_list(resources: &AcpToolResources) -> Value {
    // The external model has no Kernel prompt text. Preserve static visibility and
    // merge only deferred tools activated through the real Session tool state.
    let static_tools = resources.executor.get_tool_definitions();
    let selected_tools = resources.executor.get_tool_definitions_for_request(
        &ToolSelectionRequest::default().with_session_id(resources.context.session_id()),
    );
    let mut seen = std::collections::HashSet::new();
    let tools = static_tools.into_iter().chain(selected_tools)
        .filter(|tool|seen.insert(tool.name.clone()))
        .map(|tool|json!({"name":tool.name,"description":tool.description,"inputSchema":tool.parameters.unwrap_or_else(||json!({"type":"object"}))}))
        .collect::<Vec<_>>();
    json!({"tools":tools})
}

fn tool_call_scope(
    session_id: String,
    tool_call_id: Option<String>,
) -> (String, talos_types::ExternalInteractionScope) {
    // One Agent tool call may issue several independent MCP requests.
    (
        uuid::Uuid::new_v4().to_string(),
        talos_types::ExternalInteractionScope::Session {
            session_id,
            tool_call_id,
        },
    )
}

async fn call_tool(
    callbacks: McpCallbacks,
    resources: AcpToolResources,
    request: McpRequest,
    context: McpRequestContext<role::acp::Agent>,
) -> Result<McpOutcome, Error> {
    if context.tool_call_id().is_none() {
        let error = talos_error::TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "Host tool execution requires an announced tool call scope.",
        );
        return Err(Error::invalid_params().data(json!(error.to_api_error())));
    }
    let params = request.params.ok_or_else(Error::invalid_params)?;
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(Error::invalid_params)?
        .to_owned();
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if !arguments.is_object() {
        return Err(Error::invalid_params());
    }
    let (call_id, scope) = tool_call_scope(
        context
            .session_id()
            .ok_or_else(Error::invalid_params)?
            .0
            .to_string(),
        context.tool_call_id().map(|id| id.0.to_string()),
    );
    let lease = resources.context.cancellation();
    let operation = context.operation_cancellation().clone();
    let cancellation = InvocationCancellation::new(async move {
        tokio::select! {
            _ = operation.cancelled() => {},
            _ = async { match lease { Some(lease) => lease.requested().await, None => std::future::pending().await } } => {},
        }
    });
    let tool_context = resources
        .context
        .clone()
        .with_cancellation(cancellation.clone());
    loop {
        resources.check_active().map_err(safe_error)?;
        if context.operation_cancellation().is_cancelled() {
            return Err(Error::request_cancelled());
        }
        let invocation = resources
            .executor
            .build_function_invocation(call_id.clone(), name.clone(), arguments.clone())
            .map_err(safe_error)?;
        // The backend consumes cancellation and owns cleanup; never drop an executing tool future.
        let outcome = resources
            .executor
            .execute_invocation_with_context(invocation, tool_context.clone())
            .await
            .unwrap_or_else(talos_tools::ToolDispatchFailure::into_outcome);
        resources.check_active().map_err(safe_error)?;
        if context.operation_cancellation().is_cancelled() {
            return Err(Error::request_cancelled());
        }
        match outcome {
            ToolDispatchOutcome::Executed { payload } => {
                return Ok(McpOutcome::Result(
                    payload_result(payload, &tool_context, resources.attachments.as_ref()).await?,
                ))
            }
            ToolDispatchOutcome::Pending { pending, .. } => {
                let params = match &pending {
                    ToolPending::Question { params } => UserActionParams::Question(params.clone()),
                    ToolPending::SandboxApproval { params, .. } => {
                        UserActionParams::SandboxApproval(params.clone())
                    }
                    ToolPending::Dynamic { .. } => {
                        UserActionParams::DynamicToolResult(talos_types::DynamicToolResultParams {
                            tool_name: name.clone(),
                        })
                    }
                };
                let action = PendingUserAction {
                    external_scope: Some(Box::new(scope.clone())),
                    action_id: uuid::Uuid::new_v4().to_string(),
                    call_id: call_id.clone(),
                    item_id: None,
                    state: UserActionState::Pending,
                    params,
                };
                let response = tokio::select! {
                    result = (callbacks.interact)(scope.clone(), action.clone()) => result.map_err(safe_error)?,
                    _ = cancellation.requested() => return Err(Error::request_cancelled()),
                };
                resources.check_active().map_err(safe_error)?;
                action
                    .params
                    .validate_response(&response)
                    .map_err(safe_error)?;
                match response {
                    UserActionResponse::DynamicToolResult(result) => {
                        tool_context.set_dynamic_tool_result(
                            call_id.clone(),
                            talos_tools::handlers::dynamic::StoredDynamicToolResult {
                                output: result.output,
                                success: result.success,
                            },
                        );
                    }
                    response => {
                        tool_context.set_user_action_response(call_id.clone(), response);
                    }
                }
                if let ToolPending::SandboxApproval {
                    request_fingerprint,
                    ..
                } = pending
                {
                    tool_context
                        .set_sandbox_approval_fingerprint(call_id.clone(), request_fingerprint);
                }
            }
        }
    }
}

async fn payload_result(
    payload: talos_tools::ToolOutputPayload,
    context: &ToolContext,
    attachments: Option<&AuthorizedAttachments>,
) -> Result<Value, Error> {
    use base64::Engine;
    use talos_types::TalosContentItem;
    let mut content = vec![json!({"type":"text","text":payload.content()})];
    let items = match &payload {
        talos_tools::ToolOutputPayload::Function { content_items, .. }
        | talos_tools::ToolOutputPayload::Mcp { content_items, .. } => content_items.as_slice(),
        talos_tools::ToolOutputPayload::Resource {
            uri,
            mime_type,
            content: text,
        } => {
            let mut resource = json!({"uri":uri,"text":text});
            if let Some(mime) = mime_type {
                resource["mimeType"] = json!(mime);
            }
            content.push(json!({"type":"resource","resource":resource}));
            &[]
        }
    };
    for item in items {
        match item {
            TalosContentItem::Image { file_id, .. } => {
                let files = context
                    .image_store()
                    .map_err(safe_error)?
                    .read(context.user_id(), std::slice::from_ref(file_id))
                    .await
                    .map_err(safe_error)?;
                let [file] = files.as_slice() else {
                    return Err(Error::internal_error());
                };
                if !file.media_type.starts_with("image/") {
                    return Err(Error::invalid_params());
                }
                let bytes = base64::engine::general_purpose::STANDARD.encode(&file.bytes);
                content.push(json!({"type":"image","data":bytes,"mimeType":file.media_type}));
            }
            TalosContentItem::File { file_id, .. } => {
                let attachments = attachments.ok_or_else(|| {
                    safe_error(talos_error::TalosError::new(
                        talos_error::ErrorCode::ServiceUnavailable,
                        "Tool file reading is unavailable.",
                    ))
                })?;
                let files = attachments
                    .reader
                    .read(&attachments.scope, std::slice::from_ref(file_id))
                    .await
                    .map_err(safe_error)?;
                let [file] = files.as_slice() else {
                    return Err(Error::internal_error());
                };
                let bytes = base64::engine::general_purpose::STANDARD.encode(&file.bytes);
                // This identifies embedded bytes; it grants no external FileService read.
                let id =
                    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(file_id.as_bytes());
                content.push(json!({"type":"resource","resource":{"uri":format!("urn:talos:file:{id}"),"mimeType":file.media_type,"blob":bytes}}));
            }
            TalosContentItem::ExternalResourceRef {
                uri,
                mime_type,
                title,
            } => {
                content.push(resource_link(uri, mime_type.as_deref(), title.as_deref()));
            }
            TalosContentItem::McpResourceRef { uri, mime_type, .. } => {
                content.push(resource_link(uri, mime_type.as_deref(), None));
            }
            TalosContentItem::Text { text } => {
                if text != payload.content() {
                    content.push(json!({"type":"text","text":text}));
                }
            }
            TalosContentItem::Json { .. }
            | TalosContentItem::SubagentResult { .. }
            | TalosContentItem::FileRead { .. }
            | TalosContentItem::Diff { .. }
            | TalosContentItem::SearchResults { .. }
            | TalosContentItem::BashOutput { .. }
            | TalosContentItem::WebReference { .. }
            | TalosContentItem::ArtifactRef { .. }
            | TalosContentItem::Progress { .. } => {
                content.push(json!({"type":"text","text":serde_json::to_string(item).map_err(|_|Error::internal_error())?}));
            }
        }
    }
    let mut result = json!({"content":content,"isError":payload.is_error()});
    if let Some(content) = payload.structured_content() {
        result["structuredContent"] = if content.is_object() {
            content.clone()
        } else {
            json!({"value":content})
        };
    }
    result["_meta"] = json!({"talos": payload});
    Ok(result)
}

fn resource_link(uri: &str, mime: Option<&str>, title: Option<&str>) -> Value {
    let mut content = json!({"type":"resource_link","uri":uri,"name":title.unwrap_or(uri)});
    if let Some(mime) = mime {
        content["mimeType"] = json!(mime);
    }
    content
}

fn safe_error(error: talos_error::TalosError) -> Error {
    Error::internal_error().data(json!(error.to_api_error()))
}

/// Existing Worker owners provide only provider-neutral trusted Session context.
#[derive(Clone)]
pub struct AcpTrustedContext {
    pub system_prompt_append: Option<String>,
    pub additional_directories: Vec<std::path::PathBuf>,
}
#[derive(Clone)]
pub struct AcpTrustedContextParams {
    pub session: talos_agent::AgentSessionContext,
    pub working_directory: Option<std::path::PathBuf>,
}

pub type AcpTrustedContextSource = Arc<
    dyn Fn(AcpTrustedContextParams) -> AgentFuture<'static, AgentResult<AcpTrustedContext>>
        + Send
        + Sync,
>;

#[cfg(test)]
#[path = "resources_tests.rs"]
mod tests;
