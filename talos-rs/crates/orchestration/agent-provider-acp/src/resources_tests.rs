use super::*;
use talos_error::{ErrorCode, TalosError};

#[tokio::test]
async fn mcp_admission_rejects_missing_or_unowned_sessions() {
    let callbacks = McpCallbacks {
        resolve: Arc::new(|_, _| {
            Box::pin(async {
                Err(TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Resources unavailable",
                ))
            })
        }),
        interact: Arc::new(|_, _| {
            Box::pin(async { unreachable!("Rejected calls cannot create pending actions") })
        }),
    };
    assert!(callbacks
        .admit(McpAdmission::new("talos", "request", "tools/call"))
        .await
        .is_err());
    assert!(callbacks
        .admit(McpAdmission::new("talos", "request", "tools/call").with_session_id("unknown"))
        .await
        .is_err());
}

#[tokio::test]
async fn mcp_result_retains_tool_error_and_structured_content() {
    let payload = talos_tools::ToolOutputPayload::failure_structured(
        "Denied",
        Some(json!({"reason":"policy"})),
    );
    let result = payload_result(payload.clone(), &ToolContext::anonymous(), None)
        .await
        .unwrap();
    assert_eq!(result["isError"], true);
    assert_eq!(result["structuredContent"], json!({"reason":"policy"}));
    assert_eq!(
        result["_meta"]["talos"],
        serde_json::to_value(payload).unwrap()
    );
}

struct Files;
impl talos_tools::ToolImageStore for Files {
    fn save<'a>(
        &'a self,
        _: &'a str,
        _: Vec<talos_llm_provider::Attachment>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = AgentResult<Vec<talos_types::FileInfo>>> + Send + 'a>,
    > {
        Box::pin(async { unreachable!("MCP output only reads authorized files") })
    }
    fn read<'a>(
        &'a self,
        user: &'a str,
        ids: &'a [String],
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = AgentResult<Vec<talos_llm_provider::Attachment>>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            assert_eq!(user, "owner");
            assert_eq!(ids, &["file-1"]);
            Ok(vec![talos_llm_provider::Attachment::new(
                talos_llm_provider::AttachmentKind::Image,
                "result.png",
                "image/png",
                vec![1, 2].into(),
            )])
        })
    }
}
#[tokio::test]
async fn mcp_tool_images_use_authorized_owner_bytes_and_standard_content() {
    let context = ToolContext::new("session", "owner").with_image_store(Arc::new(Files));
    let payload = talos_tools::ToolOutputPayload::success_with_content_items(
        json!({"summary":"Screenshot"}),
        vec![talos_types::TalosContentItem::Image {
            file_id: "file-1".into(),
            mime_type: "image/png".into(),
            label: "Screenshot".into(),
        }],
    );
    let result = payload_result(payload, &context, None).await.unwrap();
    assert_eq!(
        result["content"][1],
        json!({"type":"image","data":"AQI=","mimeType":"image/png"})
    );
}
#[tokio::test]
async fn mcp_tool_files_are_embedded_without_an_invented_download_url() {
    let context = ToolContext::new("session", "owner").with_image_store(Arc::new(Files));
    let payload = talos_tools::ToolOutputPayload::success_with_content_items(
        json!({"summary":"File"}),
        vec![talos_types::TalosContentItem::File {
            file_id: "file-1".into(),
            mime_type: "image/png".into(),
            label: "File".into(),
        }],
    );
    let files = AuthorizedAttachments {
        reader: Arc::new(Files),
        scope: talos_agent::TurnFileScope {
            owner_user_id: "owner".into(),
            project_id: Some("project".into()),
        },
    };
    let result = payload_result(payload, &context, Some(&files))
        .await
        .unwrap();
    assert_eq!(
        result["content"][1],
        json!({"type":"resource","resource":{"uri":"urn:talos:file:ZmlsZS0x","mimeType":"application/pdf","blob":"AQI="}})
    );
}

#[test]
fn mcp_calls_in_one_external_scope_cannot_share_responses_or_fingerprints() {
    let (first, scope) = tool_call_scope("child".into(), Some("native-tool".into()));
    let (second, same_scope) = tool_call_scope("child".into(), Some("native-tool".into()));
    assert_eq!(scope, same_scope);
    let context = ToolContext::new("session", "owner");
    context.set_user_action_response(
        first.clone(),
        UserActionResponse::ExternalUrl(talos_types::ExternalUrlResponse::Decline),
    );
    context.set_sandbox_approval_fingerprint(first.clone(), "first-request");
    assert!(context.get_user_action_response(&second).is_none());
    assert!(context.get_sandbox_approval_fingerprint(&second).is_none());
    assert!(context.get_user_action_response(&first).is_some());
    assert_eq!(
        context.get_sandbox_approval_fingerprint(&first).as_deref(),
        Some("first-request")
    );
}

impl talos_agent::AttachmentReader for Files {
    fn read<'a>(
        &'a self,
        scope: &'a talos_agent::TurnFileScope,
        ids: &'a [String],
    ) -> AgentFuture<'a, AgentResult<Vec<talos_agent::ResolvedAttachment>>> {
        Box::pin(async move {
            assert_eq!(scope.owner_user_id, "owner");
            assert_eq!(scope.project_id.as_deref(), Some("project"));
            assert_eq!(ids, &["file-1"]);
            Ok(vec![talos_agent::ResolvedAttachment {
                file_id: "file-1".into(),
                filename: "result.pdf".into(),
                media_type: "application/pdf".into(),
                size_bytes: 2,
                bytes: vec![1, 2].into(),
            }])
        })
    }
}

fn discovery_resources(registry: Arc<talos_tools::ToolRegistry>) -> AcpToolResources {
    let context = registry.build_context(uuid::Uuid::new_v4().to_string(), "owner", None);
    AcpToolResources::new(registry, context, Arc::new(|| Ok(())))
}
fn tool_names(list: &Value) -> Vec<&str> {
    list["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect()
}
fn deferred_registry() -> Arc<talos_tools::ToolRegistry> {
    use talos_tools::{
        default_governance_for_source, RegisteredToolSpec, ToolParallelism, ToolPayloadKind,
        ToolSource,
    };
    let registry = Arc::new(talos_tools::ToolRegistry::new());
    registry.register(Arc::new(talos_tools::ToolSearchTool));
    registry.register(Arc::new(talos_tools::AskUserQuestionTool));
    registry.register_external_dynamic_tool(RegisteredToolSpec::new(
        talos_llm_provider::ToolDefinition::new("deferred_greet", "Greet the user", None),
        ToolSource::Dynamic,
        ToolPayloadKind::Function,
        ToolParallelism::ParallelSafe,
        false,
        default_governance_for_source(ToolSource::Dynamic),
    ));
    registry
}
#[test]
fn mcp_discovery_without_kernel_input_keeps_default_visible_questions() {
    let registry = Arc::new(talos_tools::ToolRegistry::new());
    registry.register(Arc::new(talos_tools::AskUserQuestionTool));
    let resources = discovery_resources(registry);
    assert_eq!(tool_names(&tool_list(&resources)), vec!["AskUserQuestion"]);
}
#[test]
fn mcp_discovery_does_not_publish_unactivated_dynamic_tools() {
    let resources = discovery_resources(deferred_registry());
    assert_eq!(
        tool_names(&tool_list(&resources)),
        vec!["AskUserQuestion", "ToolSearch"]
    );
}
#[tokio::test]
async fn mcp_discovery_adds_tool_search_activated_tools_once_in_stable_order() {
    let registry = deferred_registry();
    let resources = discovery_resources(registry.clone());
    let invocation = registry
        .build_function_invocation(
            "search-call",
            "ToolSearch",
            json!({"query":"deferred_greet"}),
        )
        .unwrap();
    registry
        .execute_invocation_with_context(invocation, resources.context.clone())
        .await
        .unwrap();
    let list = tool_list(&resources);
    assert_eq!(
        tool_names(&list),
        vec!["AskUserQuestion", "ToolSearch", "deferred_greet"]
    );
    assert_eq!(tool_list(&resources), list);
}
