/// Only wire names that differ from their public talos-types counterpart need a binding.
pub fn enum_domain(name: &str) -> Option<String> {
    let path = match name {
        // Resource transfers use this prost enum directly.
        "AutomationGoalStatus" => "talos_types::GoalStatus",
        "AutomationGoalPauseReason" => "talos_types::GoalPauseReason",
        "AutomationLoopStatus" => "talos_types::LoopStatus",
        "AutomationLoopStopReason" => "talos_types::LoopStopReason",
        "DesktopInputMode" => "talos_types::BrowserInputMode",
        "PreviewDocumentUnavailable" => "talos_types::FilePreviewDocumentUnavailable",
        "ProjectDirectoryState" => "talos_types::ProjectStatusState",
        "ProjectDirectoryReason" => "talos_types::ProjectUnavailableReason",
        "WorkspaceDocumentKind" => "talos_types::WorkspaceDocKind",
        "WorkspaceMemorySection" => "talos_memory::UserWorkspaceMemorySection",
        "LlmProtocol" => "talos_config::LlmProtocol",
        "WebSearchProvider" => "talos_config::WebSearchProviderConfig",
        "NodeMode" => "crate::NodeMode",
        "NodeStatus" => "crate::NodeStatus",
        "NodeHealth" => "crate::NodeHealth",
        "ErrorCode" => "talos_error::ErrorCode",
        "SessionOwnerKind" => "talos_error::SessionOwnerKind",
        "AutomationRequestReason" => "talos_error::AutomationRequestReason",
        "BrowserCapabilityOperation" => "talos_error::BrowserCapabilityOperation",
        "BrowserCapabilityReason" => "talos_error::BrowserCapabilityReason",
        "AgentExecutionPurpose" => "crate::AgentExecutionPurpose",
        "AgentSessionTitleMode" => "crate::AgentSessionTitleMode",
        "MessageRole" => "talos_agent_api::AgentMessageRole",
        "MessageStatus" => "talos_agent_api::AgentMessageStatus",
        "BlockStatus" => "talos_agent_api::AgentMessageBlockStatus",
        "AssistantPhase" => "talos_agent_api::AgentAssistantTextPhase",
        "ProgressKind" => "talos_types::TalosToolProgressKind",
        "NoticeLevel" => "talos_types::TalosTimelineNoticeLevel",
        "StopReason" => "talos_agent_api::AgentStopReason",
        "PermissionMode" => "talos_types::UserPermissionMode",
        "ApprovalReason" => "talos_types::SandboxApprovalReason",
        "ApprovalDecision" => "talos_types::SandboxApprovalDecision",
        "FileOperation" => "talos_types::SandboxFileOperation",
        "CompactionTrigger" => "talos_types::ContextCompactionTrigger",
        "CompactionStage" => "talos_types::ContextCompactionStage",
        "CompactionOutcome" => "talos_types::ContextCompactionOutcome",
        "PromptFile" => "talos_agent_api::PromptWarningFile",
        "TaskStatus" => "talos_types::TalosToolTaskStatus",
        "ConnectionMode" => "talos_types::TalosConnectionMode",
        "AgentCommandKind" => "talos_types::IdempotentCommand",
        // RunParams.admission also carries a retry source. Decode the oneof together.
        "AgentRunIntent" => return None,
        "BashOutputCaptureStatus" => "talos_types::talos::BashOutputCaptureStatus",
        _ => return Some(format!("talos_types::{name}")),
    };
    Some(path.to_owned())
}

#[allow(dead_code)]
#[derive(Clone, Copy)]
pub enum FieldRule {
    Opt,
    Boxed,
    Path,
    OptPath,
    TryInto,
    OptTryInto,
    Newtype(&'static str),
    OptNewtype(&'static str),
    Checked(&'static str),
    Bytes,
    Rename(&'static str),
    Skip,
    OptExt {
        enc: &'static str,
        dec: &'static str,
        enc_fallible: bool,
        dec_fallible: bool,
        dec_takes_option: bool,
    },
    Ext {
        enc: &'static str,
        dec: &'static str,
        enc_fallible: bool,
        dec_fallible: bool,
        dec_takes_option: bool,
    },
    Expr {
        enc: &'static str,
        dec: &'static str,
    },
}

#[allow(dead_code)]
#[derive(Clone, Copy)]
pub struct StructSpec {
    fn_stem_override: Option<&'static str>,
    pub pb_msg: &'static str,
    pub domain_ty: &'static str,
    pub invalid_fn: &'static str,
    pub enc_fallible: bool,
    pub dec_fallible: bool,
    pub extra_decode: &'static [(&'static str, &'static str)],
    pub rules: &'static [(&'static str, FieldRule)],
    pub pre_encode: Option<&'static str>,
    pub post_decode: Option<&'static str>,
}

impl StructSpec {
    const fn new(
        pb_msg: &'static str,
        domain_ty: &'static str,
        invalid_fn: &'static str,
        enc_fallible: bool,
        dec_fallible: bool,
    ) -> Self {
        Self {
            fn_stem_override: None,
            pb_msg,
            domain_ty,
            invalid_fn,
            enc_fallible,
            dec_fallible,
            extra_decode: &[],
            rules: &[],
            pre_encode: None,
            post_decode: None,
        }
    }
    pub fn fn_stem(&self) -> String {
        self.fn_stem_override
            .map(str::to_owned)
            .unwrap_or_else(|| crate::to_snake_name(self.pb_msg))
    }

    const fn named(mut self, fn_stem: &'static str) -> Self {
        self.fn_stem_override = Some(fn_stem);
        self
    }

    const fn extra(mut self, extra_decode: &'static [(&'static str, &'static str)]) -> Self {
        self.extra_decode = extra_decode;
        self
    }
    const fn rules(mut self, rules: &'static [(&'static str, FieldRule)]) -> Self {
        self.rules = rules;
        self
    }
    const fn checks(
        mut self,
        pre_encode: Option<&'static str>,
        post_decode: Option<&'static str>,
    ) -> Self {
        self.pre_encode = pre_encode;
        self.post_decode = post_decode;
        self
    }
}

#[allow(dead_code)]
#[derive(Clone, Copy)]
pub enum VariantShape {
    Auto,
    BoxedTuple,
    BoxedNamed(&'static str),
    Named(&'static str),
    RenamedNamed(&'static str, &'static str),
    Record(&'static str),
    Wrapped(&'static str, &'static str, &'static str),
    Struct {
        rename: Option<&'static str>,
        rules: &'static [(&'static str, FieldRule)],
    },
    TrueOnly,
}

#[allow(dead_code)]
#[derive(Clone, Copy)]
pub struct OneofSpec {
    pub fn_stem: &'static str,
    pub pb_msg: &'static str,
    pub domain_ty: &'static str,
    pub invalid_fn: &'static str,
    pub enc_fallible: bool,
    pub dec_fallible: bool,
    pub variants: &'static [(&'static str, VariantShape)],
    pub post_decode: Option<&'static str>,
}

impl OneofSpec {
    const fn harness(
        fn_stem: &'static str,
        pb_msg: &'static str,
        domain_ty: &'static str,
        variants: &'static [(&'static str, VariantShape)],
    ) -> Self {
        Self {
            fn_stem,
            pb_msg,
            domain_ty,
            variants,
            invalid_fn: HARNESS_INV,
            enc_fallible: false,
            dec_fallible: true,
            post_decode: None,
        }
    }
    const fn fallible_encode(mut self) -> Self {
        self.enc_fallible = true;
        self
    }
}

const REPLAY_INV: &str = "crate::execution_events_pb::invalid";
const DREAM_INV: &str = "crate::dream_pb::invalid";
const TITLE_INV: &str = "crate::session_title_pb::invalid";
const HARNESS_INV: &str = "crate::harness_pb::invalid";
const ENV_INV: &str = "crate::environment_pb::invalid";
const NODE_REQ_INV: &str = "crate::node_pb::invalid_request";
const NODE_RESP_INV: &str = "crate::node_pb::invalid_response";
// A legacy Worker supported only the Kernel and omitted this field.
const PROVIDER_AVAILABILITY: &[(&str, FieldRule)] = &[(
    "provider_available",
    FieldRule::Expr {
        enc: "Some(value.provider_available)",
        dec: "value.provider_available.unwrap_or(value.provider_kind == pb::AgentProviderKind::Kernel as i32)",
    },
)];
const AUTO_INV: &str = "crate::automation_pb::invalid";

// Field codecs project a oneof without consuming the other fields in its message.
#[rustfmt::skip]
pub const ONEOF_FIELD_SPECS: &[OneofSpec] = &[
    OneofSpec { fn_stem: "session_activity_action", pb_msg: "SessionActivityParams", domain_ty: "talos_types::SessionActivityAction", invalid_fn: ENV_INV, enc_fallible: false, dec_fallible: true, variants: &[], post_decode: None },
    OneofSpec { fn_stem: "base_version", pb_msg: "ReplaceMemoryDocument", domain_ty: "talos_types::ExpectedFileVersion", invalid_fn: "crate::memory_pb::invalid", enc_fallible: false, dec_fallible: true, post_decode: None,
        variants: &[("match_version", VariantShape::RenamedNamed("Match", "version_token"))] },
    OneofSpec { fn_stem: "config_value", pb_msg: "ConfigUpdateParams", domain_ty: "talos_types::ConfigValue", invalid_fn: ENV_INV, enc_fallible: false, dec_fallible: true, post_decode: None,
        variants: &[("llm", VariantShape::BoxedTuple), ("web_search", VariantShape::BoxedTuple), ("agent_providers", VariantShape::Struct { rename: None, rules: &[("defaults", FieldRule::Opt)] })] },
    OneofSpec { fn_stem: "title_outcome", pb_msg: "AgentSessionTitleResult", domain_ty: "crate::AgentSessionTitleOutcome", invalid_fn: TITLE_INV, enc_fallible: false, dec_fallible: true, post_decode: None,
        variants: &[("title", VariantShape::RenamedNamed("Generated", "title")), ("failure", VariantShape::RenamedNamed("Failed", "error"))] },
    OneofSpec {
        fn_stem: "worktree_command", pb_msg: "WorkerWorktreeOperation", domain_ty: "talos_types::WorktreeCommand",
        invalid_fn: ENV_INV, enc_fallible: true, dec_fallible: true, post_decode: None,
        variants: &[("read", VariantShape::TrueOnly), ("list", VariantShape::TrueOnly), ("verify", VariantShape::TrueOnly), ("unbind", VariantShape::TrueOnly),
            ("place", VariantShape::Named("placement")), ("remove", VariantShape::Struct { rename: None, rules: &[("checkout", FieldRule::Path)] })],
    },
    OneofSpec::harness("event_payload", "AgentEvent", "talos_agent_api::AgentEventPayload", &[
        ("turn_started", VariantShape::Record("talos_agent_api::AgentTurnStarted")),
        ("message_started", VariantShape::Wrapped("MessageStarted", "talos_agent_api::AgentMessageStarted", "message")),
        ("message_block_started", VariantShape::Record("talos_agent_api::AgentMessageBlockStarted")),
        ("message_block_completed", VariantShape::Record("talos_agent_api::AgentMessageBlockCompleted")),
        ("turn_completed", VariantShape::Wrapped("TurnCompleted", "talos_agent_api::AgentTurnCompleted", "stop_reason")),
    ]).fallible_encode(),
    OneofSpec::harness("delta_content", "BlockDelta", "talos_agent_api::AgentMessageBlockDeltaContent", &[("tool_call_arguments_fragment", VariantShape::Wrapped("ToolCallArguments", "talos_agent_api::AgentToolCallArgumentsDelta", "json_fragment"))]),
    OneofSpec::harness("system_notice_content", "SystemNotice", "talos_agent_api::SystemNoticeContent", &[]),
    OneofSpec::harness("git_placement_status", "GitPlacementNotice", "talos_agent_api::GitPlacementStatus", &[("started", VariantShape::TrueOnly), ("failed", VariantShape::Named("error"))]),
    OneofSpec::harness("prompt_warning", "PromptWarningNotice", "talos_agent_api::PromptWarning", &[("bootstrap_file_missing", VariantShape::Named("file")), ("bootstrap_file_dropped", VariantShape::Named("file")), ("dynamic_sections_dropped", VariantShape::Named("count"))]),
    OneofSpec::harness("user_action_params", "PendingUserAction", "talos_types::UserActionParams", &[("dynamic_tool_name", VariantShape::Wrapped("DynamicToolResult", "talos_types::DynamicToolResultParams", "tool_name"))]),
    OneofSpec::harness("user_form_field_kind", "UserFormField", "talos_types::UserFormFieldKind", &[
        ("text", VariantShape::Struct { rename: None, rules: &[] }),
        ("single_select", VariantShape::Struct { rename: None, rules: &[] }),
        ("multi_select", VariantShape::Struct { rename: None, rules: &[("default", FieldRule::Expr { enc: "default.map(|values| pb::UserFormMultiSelectDefault { values })", dec: "value.default.map(|d| d.values)" })] }),
        ("boolean", VariantShape::Struct { rename: None, rules: &[] }),
        ("number", VariantShape::Struct { rename: None, rules: &[
            ("minimum", FieldRule::Expr { enc: "minimum.map(|v| v.get())", dec: "value.minimum.map(talos_types::UserFormNumber::new).transpose()?" }),
            ("maximum", FieldRule::Expr { enc: "maximum.map(|v| v.get())", dec: "value.maximum.map(talos_types::UserFormNumber::new).transpose()?" }),
            ("default", FieldRule::Expr { enc: "default.map(|v| v.get())", dec: "value.default.map(talos_types::UserFormNumber::new).transpose()?" }),
        ] }),
    ]),
    OneofSpec::harness("block_content", "MessageBlock", "talos_agent_api::AgentMessageBlockContent", &[("reasoning", VariantShape::Wrapped("Reasoning", "talos_agent_api::AgentReasoning", "text")), ("execution_summary", VariantShape::Wrapped("ExecutionSummary", "talos_agent_api::AgentExecutionSummary", "text"))]).fallible_encode(),
    OneofSpec::harness("tool_call_arguments", "ToolCall", "talos_agent_api::AgentToolCallArguments", &[("json_fragment", VariantShape::RenamedNamed("Streaming", "json_fragment")), ("complete", VariantShape::Named("value"))]).fallible_encode(),
    OneofSpec {
        fn_stem: "approval_presentation",
        pb_msg: "SandboxApproval",
        domain_ty: "talos_types::SandboxApprovalPresentation",
        invalid_fn: HARNESS_INV,
        enc_fallible: false,
        dec_fallible: true,
        post_decode: None,
        variants: &[(
            "network_scope",
            VariantShape::RenamedNamed("Network", "scope"),
        )],
    },
    OneofSpec {
        fn_stem: "error_localization",
        pb_msg: "ApiError",
        domain_ty: "talos_error::ErrorLocalization",
        invalid_fn: "crate::error_pb::malformed_failure",
        enc_fallible: false,
        dec_fallible: true,
        variants: &[],
        post_decode: None,
    },
    OneofSpec {
        fn_stem: "subagent_outcome",
        pb_msg: "SubagentSnapshot",
        domain_ty: "talos_types::SubagentOutcome",
        invalid_fn: "crate::harness_pb::invalid",
        enc_fallible: false,
        dec_fallible: true,
        variants: &[
            (
                "running_turn_id",
                VariantShape::RenamedNamed("Running", "turn_id"),
            ),
            (
                "waiting_user_action_turn_id",
                VariantShape::RenamedNamed("WaitingUserAction", "turn_id"),
            ),
            (
                "cancelling_turn_id",
                VariantShape::RenamedNamed("Cancelling", "turn_id"),
            ),
            (
                "interrupted_turn_id",
                VariantShape::RenamedNamed("Interrupted", "turn_id"),
            ),
        ],
        post_decode: None,
    },
];

#[rustfmt::skip]
pub const STRUCT_SPECS: &[StructSpec] = &[
    // Skills
    StructSpec::new("ChildSession", "crate::ChildSession", HARNESS_INV, false, true).rules(&[("model_selection", FieldRule::Expr {
        enc: "value.model_selection.map(crate::harness_pb::encode_model_selection)",
        dec: "value.model_selection.map(|selection| crate::harness_pb::decode_model_selection(Some(selection))).transpose()?",
    })]),
    StructSpec::new("SubagentPage", "talos_types::SessionSubagentsRequest", HARNESS_INV, true, true).rules(&[("limit", FieldRule::OptTryInto)]),
    StructSpec::new("SubagentPageResult", "crate::ChildPage", HARNESS_INV, false, true),
    StructSpec::new("PublicSubagentPage", "talos_types::SessionSubagentsResponse", HARNESS_INV, false, true),
    StructSpec::new("SessionSubagent", "talos_types::SessionSubagent", HARNESS_INV, false, true).rules(&[("model_selection", FieldRule::Expr {
        enc: "Some(crate::harness_pb::encode_model_selection(value.model_selection))",
        dec: "crate::harness_pb::decode_model_selection(value.model_selection)?",
    })]),
    StructSpec::new("QueueInput", "talos_types::AgentUserInput", HARNESS_INV, false, true),
    StructSpec::new("QueuedMessage", "talos_types::QueuedMessage", HARNESS_INV, false, true),
    StructSpec::new("MessageQueue", "talos_types::MessageQueue", HARNESS_INV, false, true),
    StructSpec::new("StartTurnResponse", "talos_types::StartTurnResponse", HARNESS_INV, false, true),
    StructSpec::new("QueueReply", "crate::QueueReply", HARNESS_INV, false, true).rules(&[("started", FieldRule::Opt)]),
    StructSpec::new("SkillsListParams", "talos_types::SkillsListRequest", ENV_INV, true, true).extra(&[("node_id", "None")]),
    StructSpec::new("SkillsRefreshParams", "talos_types::SkillsRefreshRequest", ENV_INV, true, true).extra(&[("node_id", "None")]),
    StructSpec::new("SkillsSuggestParams", "talos_types::SkillsSuggestRequest", ENV_INV, true, true).extra(&[("node_id", "None")]).rules(&[("limit", FieldRule::OptTryInto)]),
    StructSpec::new("SkillSelector", "talos_types::SkillSelector", ENV_INV, true, true).rules(&[("path", FieldRule::OptPath)]),
    StructSpec::new("SkillsReadParams", "talos_types::SkillsReadRequest", ENV_INV, true, true).extra(&[("node_id", "None")]),
    StructSpec::new("SkillsResolveParams", "talos_types::SkillsResolveRequest", ENV_INV, true, true).extra(&[("node_id", "None")]),
    StructSpec::new("SkillMetadata", "talos_types::SkillMetadata", ENV_INV, false, false),
    StructSpec::new("SkillSummary", "talos_types::SkillSummary", ENV_INV, true, true).rules(&[("root", FieldRule::Path), ("path", FieldRule::Path), ("metadata", FieldRule::Opt)]),
    StructSpec::new("SkillSuggestion", "talos_types::SkillSuggestion", ENV_INV, true, true).rules(&[("root", FieldRule::Path), ("path", FieldRule::Path), ("metadata", FieldRule::Opt)]),
    StructSpec::new("SkillLoadError", "talos_types::SkillLoadError", ENV_INV, true, true).rules(&[("root", FieldRule::Path), ("path", FieldRule::OptPath)]),
    StructSpec::new("SkillWarning", "talos_types::SkillWarning", ENV_INV, true, true),
    StructSpec::new("Skills", "talos_types::SkillsListResponse", ENV_INV, true, true),
    StructSpec::new("SkillDocument", "talos_types::SkillDocument", ENV_INV, true, true),
    StructSpec::new("SkillSuggestions", "talos_types::SkillsSuggestResponse", ENV_INV, true, true),
    StructSpec::new("ResolvedSkills", "talos_types::SkillsResolveResponse", ENV_INV, true, true),
    // Desktop (desktop_pb.rs)
    StructSpec::new("DesktopReservation", "talos_types::DesktopReservation", ENV_INV, false, false),
    StructSpec::new("DesktopBinding", "talos_types::DesktopStreamBinding", ENV_INV, true, true).checks(Some("crate::desktop_pb::validate_binding"), Some("crate::desktop_pb::validate_binding")),
    StructSpec::new("WorkerDesktopOpenParams", "talos_types::WorkerDesktopOpen", ENV_INV, true, true).named("desktop_open_params").checks(Some("crate::desktop_pb::validate_open_params"), Some("crate::desktop_pb::validate_open_params")),
    // Node (node_pb.rs)
    StructSpec::new("NodeNetworkInterface", "talos_types::NodeNetworkInterface", NODE_REQ_INV, false, false),
    StructSpec::new("NodeSystemInfo", "talos_types::NodeSystemInfo", NODE_REQ_INV, false, true),
    StructSpec::new("GetNodeRequest", "talos_types::GetNodeRequest", NODE_REQ_INV, false, false).named("node_get_request"),
    StructSpec::new("RotateCredentialRequest", "talos_types::RotateCredentialRequest", NODE_REQ_INV, false, false).named("node_rotate_request"),
    StructSpec::new("LeaseValidity", "crate::LeaseValidity", NODE_RESP_INV, false, true).named("node_lease_validity").checks(None, Some("crate::node_pb::validate_validity")),
    StructSpec::new("Registration", "crate::Registration", NODE_RESP_INV, false, true).named("node_registration").checks(None, Some("crate::node_pb::validate_registration")),
    StructSpec::new("NodeInfo", "crate::NodeInfo", NODE_RESP_INV, false, true).rules(&[("system_info", FieldRule::Opt)]),
    StructSpec::new("NodePage", "crate::NodePage", NODE_RESP_INV, false, true),
    StructSpec::new("NodeCredential", "crate::NodeCredential", NODE_RESP_INV, false, true).checks(None, Some("crate::node_pb::validate_credential")),
    StructSpec::new("CreatedNode", "crate::CreatedNode", NODE_RESP_INV, false, true).named("node_created").checks(None, Some("crate::node_pb::validate_created")),
    StructSpec::new("RegisterParams", "crate::RegisterParams", NODE_REQ_INV, false, true).named("node_register_params").rules(&[("type", FieldRule::Rename("node_type")), ("system_info", FieldRule::Opt)]).checks(None, Some("crate::node_pb::validate_register")),
    StructSpec::new("CreateNodeRequest", "crate::CreateNodeRequest", NODE_REQ_INV, false, false).named("node_create_request"),
    StructSpec::new("ListNodesRequest", "crate::ListNodesRequest", NODE_REQ_INV, false, false).named("node_list_request").rules(&[("owner_only", FieldRule::Skip)]),
    StructSpec::new("UpdateNodeRequest", "crate::UpdateNodeRequest", NODE_REQ_INV, false, true).named("node_update_request"),
    // Automation (automation_pb.rs / facts.rs)
    StructSpec::new("SessionSendParams", "talos_types::SessionSendRequest", HARNESS_INV, false, true).named("session_send_request"),
    StructSpec::new("SessionSendReply", "talos_types::SessionSendResponse", HARNESS_INV, false, true).named("session_send_response"),
    StructSpec::new("WorkerAutomationCommand", "crate::WorkerAutomationCommand", AUTO_INV, false, true),
    StructSpec::new("WorkerAutomationReply", "crate::WorkerAutomationReply", AUTO_INV, false, true).rules(&[("result", FieldRule::Opt),("list", FieldRule::Opt)]),
    StructSpec::new("AutomationListRequest", "talos_types::AutomationListRequest", AUTO_INV, false, true),
    StructSpec::new("AutomationListResponse", "talos_types::AutomationListResponse", AUTO_INV, false, true),
    StructSpec::new("AutomationGoal", "talos_types::SessionGoal", AUTO_INV, false, true).checks(None, Some("crate::automation_pb::facts::validate_goal")),
    StructSpec::new("AutomationLoop", "talos_types::SessionLoop", AUTO_INV, false, true).checks(None, Some("crate::automation_pb::facts::validate_loop")),
    StructSpec::new("AutomationSessionSnapshot", "talos_types::SessionAutomationSnapshot", AUTO_INV, false, true).named("automation_snapshot").rules(&[("goal", FieldRule::Opt)]).checks(None, Some("crate::automation_pb::facts::validate_snapshot")),
    StructSpec::new("AutomationInputOrigin", "talos_types::AutomationInputOrigin", AUTO_INV, false, true).checks(None, Some("crate::automation_pb::validate_input_origin")),
    StructSpec::new("AutomationControlResult", "talos_types::AutomationControlResult", AUTO_INV, false, true).rules(&[("created_object", FieldRule::Opt), ("bound_origin", FieldRule::Opt)]),
    // Plugins & MCP (environment_plugin_changes_pb.rs, environment_oauth_pb.rs)
    StructSpec::new("ContentDigest", "talos_types::ContentDigest", ENV_INV, true, true),
    StructSpec::new("PluginInstall", "talos_types::PluginInstall", ENV_INV, true, true).rules(&[("id", FieldRule::Newtype("talos_types::PluginInstallId")), ("plugin_id", FieldRule::Newtype("talos_types::PluginId")), ("installed_path", FieldRule::Path)]),
    StructSpec::new("FeaturePlugin", "talos_types::FeaturePlugin", ENV_INV, true, true),
    StructSpec::new("PackagePlugin", "talos_types::PackagePlugin", ENV_INV, true, true),
    StructSpec::new("MarketplaceSource", "talos_types::MarketplaceSource", ENV_INV, true, true).rules(&[("id", FieldRule::Newtype("talos_types::MarketplaceSourceId"))]),
    StructSpec::new("McpOAuthConfig", "talos_types::McpOAuthConfig", ENV_INV, true, true).rules(&[("callback_port", FieldRule::OptTryInto)]),
    StructSpec::new("McpAuthenticationStartParams", "talos_types::McpAuthenticationStartRequest", ENV_INV, true, true).named("mcp_authentication_start_request").extra(&[("node_id", "None")]),
    StructSpec::new("McpAuthenticationStartResult", "talos_types::McpAuthenticationStartResponse", ENV_INV, true, true).named("mcp_authentication_start_response"),
    StructSpec::new("McpAuthenticationReadParams", "talos_types::McpAuthenticationReadRequest", ENV_INV, true, true).named("mcp_authentication_read_request").extra(&[("node_id", "None")]),
    StructSpec::new("McpAuthenticationResult", "talos_types::McpAuthenticationResponse", ENV_INV, true, true).named("mcp_authentication_response"),
    StructSpec::new("McpCredentialBinding", "talos_types::McpCredentialBinding", ENV_INV, true, true),
    StructSpec::new("McpCredentialValues", "talos_types::McpCredentialValues", ENV_INV, true, true),
    StructSpec::new("McpCredentialsUpdateParams", "talos_types::McpCredentialsUpdateRequest", ENV_INV, true, true).named("mcp_credentials_update_request").extra(&[("node_id", "None")]),
    StructSpec::new("McpServerDefinition", "talos_types::McpServerDefinition", ENV_INV, true, true).rules(&[("credentials", FieldRule::Opt)]),
    StructSpec::new("McpServerImportParams", "talos_types::McpServerImportRequest", ENV_INV, true, true).named("mcp_server_import_request").extra(&[("node_id", "None")]),
    StructSpec::new("McpServerInfo", "talos_types::McpServerInfo", ENV_INV, true, true).rules(&[("tool_count", FieldRule::TryInto)]),
    StructSpec::new("McpServerListParams", "talos_types::McpServerListRequest", ENV_INV, true, true).named("mcp_server_list_request").extra(&[("node_id", "None")]).rules(&[("limit", FieldRule::OptTryInto)]),
    StructSpec::new("McpServerListResult", "talos_types::McpServerListResponse", ENV_INV, true, true).named("mcp_server_list_response"),
    StructSpec::new("McpServerPlugin", "talos_types::McpServerPlugin", ENV_INV, true, true),
    StructSpec::new("PluginMetadata", "talos_types::PluginMetadata", ENV_INV, false, false),
    StructSpec::new("SkillPlugin", "talos_types::SkillPlugin", ENV_INV, false, false),
    StructSpec::new("Plugin", "talos_types::Plugin", ENV_INV, true, true).rules(&[("id", FieldRule::Newtype("talos_types::PluginId")), ("source_id", FieldRule::OptNewtype("talos_types::MarketplaceSourceId"))]),
    StructSpec::new("PluginDocumentRef", "talos_types::PluginDocumentRef", ENV_INV, true, true),
    StructSpec::new("PluginDocument", "talos_types::PluginDocument", ENV_INV, true, true),
    StructSpec::new("PluginWarning", "talos_types::PluginWarning", ENV_INV, true, true).rules(&[("source_id", FieldRule::OptNewtype("talos_types::MarketplaceSourceId"))]),
    StructSpec::new("PluginDisableParams", "talos_types::PluginDisableRequest", ENV_INV, true, true).named("plugin_disable_request").extra(&[("node_id", "None")]).rules(&[("install_id", FieldRule::Newtype("talos_types::PluginInstallId"))]),
    StructSpec::new("PluginDisableResult", "talos_types::PluginDisableResponse", ENV_INV, true, true).named("plugin_disable_response"),
    StructSpec::new("PluginEnableParams", "talos_types::PluginEnableRequest", ENV_INV, true, true).named("plugin_enable_request").extra(&[("node_id", "None")]).rules(&[("install_id", FieldRule::Newtype("talos_types::PluginInstallId"))]),
    StructSpec::new("PluginEnableResult", "talos_types::PluginEnableResponse", ENV_INV, true, true).named("plugin_enable_response"),
    StructSpec::new("PluginInstallParams", "talos_types::PluginInstallRequest", ENV_INV, true, true).named("plugin_install_request").extra(&[("node_id", "None")]),
    StructSpec::new("PluginInstallResult", "talos_types::PluginInstallResponse", ENV_INV, true, true).named("plugin_install_response"),
    StructSpec::new("PluginUninstallParams", "talos_types::PluginUninstallRequest", ENV_INV, true, true).named("plugin_uninstall_request").extra(&[("node_id", "None")]).rules(&[("install_id", FieldRule::Newtype("talos_types::PluginInstallId"))]),
    StructSpec::new("PluginUninstallResult", "talos_types::PluginUninstallResponse", ENV_INV, true, true).named("plugin_uninstall_response").rules(&[("install_id", FieldRule::Newtype("talos_types::PluginInstallId"))]),
    StructSpec::new("PluginUpdateParams", "talos_types::PluginUpdateRequest", ENV_INV, true, true).named("plugin_update_request").extra(&[("node_id", "None")]).rules(&[("install_id", FieldRule::Newtype("talos_types::PluginInstallId"))]),
    StructSpec::new("PluginUpdateResult", "talos_types::PluginUpdateResponse", ENV_INV, true, true).named("plugin_update_response"),
    StructSpec::new("PluginListParams", "talos_types::PluginListRequest", ENV_INV, true, true).named("plugin_list_request").extra(&[("node_id", "None")]).rules(&[("source_id", FieldRule::OptNewtype("talos_types::MarketplaceSourceId"))]),
    StructSpec::new("PluginListResult", "talos_types::PluginListResponse", ENV_INV, true, true).named("plugin_list_response"),
    StructSpec::new("PluginReadParams", "talos_types::PluginReadRequest", ENV_INV, true, true).named("plugin_read_request").extra(&[("node_id", "None")]).rules(&[("plugin_id", FieldRule::Newtype("talos_types::PluginId"))]),
    StructSpec::new("PluginReadResult", "talos_types::PluginReadResponse", ENV_INV, true, true).named("plugin_read_response"),
    StructSpec::new("PluginSearchParams", "talos_types::PluginSearchRequest", ENV_INV, true, true).named("plugin_search_request").extra(&[("node_id", "None")]).rules(&[("source_id", FieldRule::OptNewtype("talos_types::MarketplaceSourceId")), ("limit", FieldRule::OptTryInto)]),
    StructSpec::new("PluginSearchResult", "talos_types::PluginSearchResponse", ENV_INV, true, true).named("plugin_search_response"),
    StructSpec::new("PluginSourceAddParams", "talos_types::PluginSourceAddRequest", ENV_INV, true, true).named("plugin_source_add_request").extra(&[("node_id", "None")]),
    StructSpec::new("PluginSourceAddResult", "talos_types::PluginSourceAddResponse", ENV_INV, true, true).named("plugin_source_add_response"),
    StructSpec::new("PluginSourceListParams", "talos_types::PluginSourceListRequest", ENV_INV, true, true).named("plugin_source_list_request").extra(&[("node_id", "None")]),
    StructSpec::new("PluginSourceListResult", "talos_types::PluginSourceListResponse", ENV_INV, true, true).named("plugin_source_list_response"),
    StructSpec::new("PluginSourceRefreshParams", "talos_types::PluginSourceRefreshRequest", ENV_INV, true, true).named("plugin_source_refresh_request").extra(&[("node_id", "None")]).rules(&[("source_id", FieldRule::Newtype("talos_types::MarketplaceSourceId"))]),
    StructSpec::new("PluginSourceRefreshResult", "talos_types::PluginSourceRefreshResponse", ENV_INV, true, true).named("plugin_source_refresh_response"),
    StructSpec::new("PluginSourceRemoveParams", "talos_types::PluginSourceRemoveRequest", ENV_INV, true, true).named("plugin_source_remove_request").extra(&[("node_id", "None")]).rules(&[("source_id", FieldRule::Newtype("talos_types::MarketplaceSourceId"))]),
    StructSpec::new("PluginSourceRemoveResult", "talos_types::PluginSourceRemoveResponse", ENV_INV, true, true).named("plugin_source_remove_response").rules(&[("source_id", FieldRule::Newtype("talos_types::MarketplaceSourceId"))]),
    StructSpec::new("PluginPreparedResult", "crate::WorkerPluginPrepared", ENV_INV, true, true).checks(None, Some("crate::environment_plugin_changes_pb::validate_prepared")),
    StructSpec::new("WorkerPluginInstallParams", "crate::WorkerPluginInstall", ENV_INV, true, true).named("worker_install_plugin_params").checks(None, Some("crate::environment_plugin_changes_pb::validate_worker_install")),
    StructSpec::new("WorkerPluginUpdateParams", "crate::WorkerPluginUpdate", ENV_INV, true, true).named("worker_update_plugin_params").checks(None, Some("crate::environment_plugin_changes_pb::validate_worker_update")),
    // Memory env (environment_memory_pb.rs)
    StructSpec::new("MemoryFileListParams", "talos_types::MemoryFileListRequest", ENV_INV, true, true).extra(&[("node_id", "None")]).rules(&[("limit", FieldRule::OptTryInto)]),
    StructSpec::new("MemoryFileReadParams", "talos_types::MemoryFileReadRequest", ENV_INV, true, true).extra(&[("node_id", "None")]),
    StructSpec::new("MemoryFileWriteParams", "talos_types::MemoryFileWriteRequest", ENV_INV, true, true).extra(&[("node_id", "None")]),
    StructSpec::new("MemorySearchParams", "talos_types::MemorySearchRequest", ENV_INV, true, true).extra(&[("node_id", "None")]),
    StructSpec::new("MemoryGetParams", "talos_types::MemoryGetRequest", ENV_INV, true, true).extra(&[("node_id", "None")]),
    StructSpec::new("MemoryFileSummary", "talos_types::MemoryFileSummary", ENV_INV, true, true).rules(&[("section_count", FieldRule::TryInto)]),
    StructSpec::new("MemoryFile", "talos_types::MemoryFileDetail", ENV_INV, true, true).rules(&[("section_count", FieldRule::TryInto)]),
    StructSpec::new("MemoryFiles", "talos_types::MemoryFileListResponse", ENV_INV, true, true),
    StructSpec::new("MemoryRecordSource", "talos_types::MemorySourceInfo", ENV_INV, false, false),
    StructSpec::new("MemoryRecord", "talos_types::MemoryInfo", ENV_INV, true, true),
    StructSpec::new("MemorySearchHit", "talos_types::MemorySearchHit", ENV_INV, true, true),
    StructSpec::new("MemorySearchHits", "talos_types::MemorySearchResponse", ENV_INV, true, true),
    // Agent definitions and native Session activity
    StructSpec::new("ModelListParams", "crate::ModelListParams", ENV_INV, false, true),
    StructSpec::new("AgentProviderAvailability", "talos_types::AgentProviderAvailability", ENV_INV, false, true),
    StructSpec::new("AgentProviderList", "talos_types::AgentProviderListResponse", ENV_INV, false, true),
    StructSpec::new("SessionActivityParams", "talos_types::SessionActivityRequest", ENV_INV, false, true),
    StructSpec::new("NativeHistoryMessage", "talos_types::NativeHistoryMessage", ENV_INV, false, true),
    StructSpec::new("AgentWorkItem", "talos_types::AgentWorkItem", ENV_INV, true, true),
    StructSpec::new("AgentQuotaMeter", "talos_types::AgentQuotaMeter", ENV_INV, false, false),
    StructSpec::new("AgentQuotaPool", "talos_types::AgentQuotaPool", ENV_INV, false, true),
    StructSpec::new("AgentAccountStatus", "talos_types::AgentAccountStatus", ENV_INV, false, true)
        .rules(&[("quota", FieldRule::Expr {
            enc: "value.quota.map(|pools| pb::AgentQuota { pools: pools.into_iter().map(encode_agent_quota_pool_infallible).collect() })",
            dec: "value.quota.map(|quota| quota.pools.into_iter().map(decode_agent_quota_pool).collect::<TalosResult<_>>()).transpose()?",
        })]),
    StructSpec::new("AgentDefinitionInfo", "talos_types::AgentDefinitionInfo", ENV_INV, false, true).rules(PROVIDER_AVAILABILITY),
    StructSpec::new("AgentDefinitionObservation", "crate::AgentDefinitionObservation", ENV_INV, false, true).rules(PROVIDER_AVAILABILITY),
    StructSpec::new("AgentDefinitions", "crate::AgentDefinitionListResult", ENV_INV, false, true),
    StructSpec::new("AgentDefinitionCreateParams", "crate::AgentDefinitionCreateParams", ENV_INV, false, true),
    // Docs
    StructSpec::new("WorkspaceDocListParams", "talos_types::WorkspaceDocListRequest", ENV_INV, true, true).named("list_workspace_docs_params").extra(&[("node_id", "None")]),
    StructSpec::new("WorkspaceDocReadParams", "talos_types::WorkspaceDocReadRequest", ENV_INV, true, true).extra(&[("node_id", "None")]),
    StructSpec::new("WorkspaceDocWriteParams", "talos_types::WorkspaceDocWriteRequest", ENV_INV, true, true).extra(&[("node_id", "None")]),
    StructSpec::new("WorkspaceDocumentSummary", "talos_types::WorkspaceDocSummary", ENV_INV, false, true),
    StructSpec::new("WorkspaceDocuments", "talos_types::WorkspaceDocListResponse", ENV_INV, true, true),
    StructSpec::new("WorkspaceDocument", "talos_types::WorkspaceDocInfo", ENV_INV, false, true),
    // Browser (environment_browser_pb.rs)
    StructSpec::new("BrowserTarget", "talos_types::BrowserTarget", ENV_INV, false, true),
    StructSpec::new("BrowserControlState", "talos_types::BrowserControlState", ENV_INV, false, true).rules(&[("revision", FieldRule::Checked("crate::environment_browser_pb::checked")), ("epoch", FieldRule::Checked("crate::environment_browser_pb::checked"))]),
    StructSpec::new("BrowserSnapshot", "talos_types::BrowserSnapshot", ENV_INV, true, true),
    // Environment core (environment_pb.rs)
    StructSpec::new("WorkspaceInfo", "talos_types::WorkspaceInfoResponse", ENV_INV, true, true).checks(None, Some("crate::environment_pb::validate_workspace")),
    StructSpec::new("AgentConfigChoice", "talos_types::AgentConfigChoice", ENV_INV, false, true),
    StructSpec::new("AgentConfigOption", "talos_types::AgentConfigOption", ENV_INV, false, true),
    StructSpec::new("AgentProviderAccount", "talos_types::AgentProviderAccount", ENV_INV, false, true),
    StructSpec::new("AgentSessionCapabilities", "talos_types::AgentSessionCapabilities", ENV_INV, false, false),
    StructSpec::new("ModelCatalog", "talos_types::ModelListResponse", ENV_INV, true, true).rules(&[
        ("agent_capabilities", FieldRule::Opt),
    ]),
    StructSpec::new("PreviewMetadata", "talos_types::FilePreviewMetadata", ENV_INV, false, false),
    StructSpec::new("DirectoryReadParams", "talos_types::FsDirectoryReadRequest", ENV_INV, true, true).extra(&[("wake_if_sleeping", "None"), ("node_id", "None")]).rules(&[("path", FieldRule::OptPath)]),
    StructSpec::new("DirectoryCreateParams", "talos_types::FsDirectoryCreateRequest", ENV_INV, true, true).extra(&[("node_id", "None")]).rules(&[("parent", FieldRule::Path)]),
    StructSpec::new("DirectoryEntry", "talos_types::FsDirectoryEntry", ENV_INV, true, true).rules(&[("path", FieldRule::Path)]),
    StructSpec::new("DirectorySnapshot", "talos_types::FsDirectorySnapshot", ENV_INV, true, true).rules(&[("path", FieldRule::Path), ("parent", FieldRule::OptPath)]),
    StructSpec::new("DirectoryCreated", "talos_types::FsDirectoryCreateResponse", ENV_INV, true, true).rules(&[("path", FieldRule::Path)]),
    StructSpec::new("ProjectDirectoryStatus", "talos_types::ProjectStatus", ENV_INV, true, true),
    StructSpec::new("PreviewContent", "talos_types::FilePreviewBytes", ENV_INV, false, true).named("file_preview_bytes").rules(&[("data", FieldRule::Bytes)]),
    // Config (environment_config_pb.rs)
    StructSpec::new("AgentProviderDefaults", "talos_types::AgentProviderDefaults", ENV_INV, false, true).rules(&[
        ("model", FieldRule::OptExt { enc: "crate::execution_events_pb::encode_model_ref", dec: "crate::execution_events_pb::decode_model_ref", enc_fallible: false, dec_fallible: true, dec_takes_option: false }),
    ]),
    StructSpec::new("ProviderHttpTimeouts", "talos_types::ProviderHttpTimeouts", ENV_INV, false, true).checks(None, Some("talos_types::ProviderHttpTimeouts::validate")),
    StructSpec::new("WebSearchProviderConfig", "talos_config::WebSearchProviderRuntimeConfig", ENV_INV, false, true),
    StructSpec::new("WebSearchConfig", "talos_config::WebSearchToolConfig", ENV_INV, false, true),
    StructSpec::new("ModelReadiness", "talos_types::ModelReadiness", ENV_INV, false, false),
    StructSpec::new("ProviderKeyStatus", "talos_types::ProviderKeyStatus", ENV_INV, false, false),
    StructSpec::new("ProviderProtocolCapabilities", "talos_types::ProviderProtocolCapabilities", ENV_INV, false, true),
    StructSpec::new("ConfigUpdateParams", "talos_types::ConfigUpdateRequest", ENV_INV, true, true).extra(&[("node_id", "None")]),
    StructSpec::new("ConfigGetParams", "talos_types::ConfigGetRequest", ENV_INV, true, true).extra(&[("node_id", "None")]),
    StructSpec::new("ConfigDeleteParams", "talos_types::ConfigDeleteRequest", ENV_INV, true, true).extra(&[("node_id", "None")]),
    StructSpec::new("ConfigDeleted", "talos_types::ConfigDeleteResponse", ENV_INV, false, false),
    StructSpec::new("ConfigReloaded", "talos_types::ConfigReloadResponse", ENV_INV, false, false),
    // Worktree (environment_worktree_pb.rs / operation)
    StructSpec::new("WorkerWorktreeOperation", "talos_types::WorktreeRequest", ENV_INV, true, true).rules(&[("action", FieldRule::Rename("command")), ("directory", FieldRule::OptPath), ("caller", FieldRule::Opt)]),
    StructSpec::new("WorktreeBinding", "talos_types::SessionWorktreeBinding", ENV_INV, true, true).rules(&[("checkout_root", FieldRule::Path), ("git_directory", FieldRule::Path), ("git_common_directory", FieldRule::Path)]),
    StructSpec::new("GitBranchRef", "talos_types::GitBranchRef", ENV_INV, false, true),
    StructSpec::new("GitCheckoutContext", "talos_types::GitCheckoutContext", ENV_INV, false, true),
    StructSpec::new("GitCheckoutResult", "talos_types::GitCheckoutResponse", ENV_INV, false, true).rules(&[("checkout", FieldRule::Opt)]),
    StructSpec::new("WorktreeEntry", "talos_types::WorktreeEntry", ENV_INV, true, false).rules(&[("checkout", FieldRule::Path)]),
    StructSpec::new("WorktreeResult", "talos_types::WorktreeResult", ENV_INV, true, true).rules(&[("binding", FieldRule::Opt)]),
    // Resources (resources_pb.rs)
    StructSpec::new("AgentCaller", "talos_types::AgentCaller", "crate::resources_pb::invalid", false, true).checks(None, Some("crate::resources_pb::validate_caller")),
    // Managed files
    StructSpec::new("ManagedFileQuery", "crate::managed_files::ManagedFileQuery", ENV_INV, true, true),
    StructSpec::new("ManagedFileList", "talos_types::FileListRequest", ENV_INV, true, true).rules(&[("tags", FieldRule::Expr { enc: "value.tags.map(|values| pb::ManagedFileTags { values })", dec: "value.tags.map(|tags| tags.values)" }), ("scope", FieldRule::Opt)]),
    StructSpec::new("ManagedFilePage", "talos_types::FileListResponse", ENV_INV, true, true),
    StructSpec::new("ManagedFileRead", "talos_types::FileReadRequest", ENV_INV, true, true),
    StructSpec::new("ManagedFileUpdate", "talos_types::FileUpdateRequest", ENV_INV, true, true).rules(&[("tags", FieldRule::Expr { enc: "value.tags.map(|values| pb::ManagedFileTags { values })", dec: "value.tags.map(|tags| tags.values)" }), ("metadata", FieldRule::Expr { enc: "value.metadata.map(|values| pb::ManagedFileMetadata { values: values.into_iter().collect() })", dec: "value.metadata.map(|metadata| metadata.values.into_iter().collect())" })]),
    StructSpec::new("ManagedFileDelete", "talos_types::FileDeleteRequest", ENV_INV, true, true),
    StructSpec::new("ManagedFileDeleted", "talos_types::FileDeleteResponse", ENV_INV, true, true),
    StructSpec::new("ManagedFileUpload", "talos_types::FileUploadRequest", ENV_INV, true, true),
    StructSpec::new("ManagedFileRange", "crate::managed_files::ManagedFileRange", ENV_INV, true, true),
    StructSpec::new("ManagedFileBytes", "crate::managed_files::ManagedFileBytes", ENV_INV, true, true).rules(&[("data", FieldRule::Bytes)]),
    StructSpec::new("ManagedFileTicket", "crate::managed_files::ManagedFileTicket", ENV_INV, true, true),
    StructSpec::new("ManagedFileChunk", "crate::managed_files::ManagedFileChunk", ENV_INV, true, true).rules(&[("data", FieldRule::Bytes)]),
    StructSpec::new("ManagedFileFinish", "crate::managed_files::ManagedFileFinish", ENV_INV, true, true),
    StructSpec::new("ManagedFileFinished", "crate::managed_files::ManagedFileFinished", ENV_INV, true, true).rules(&[("file", FieldRule::Opt)]),
    StructSpec::new("ToolFileInfo", "talos_types::FileInfo", "crate::resources_pb::invalid", true, true).checks(None, Some("crate::resources_pb::validate_tool_file")),
    // Dream & ExecutionState & Memory
    StructSpec::new("AgentSessionEventsPage", "crate::AgentSessionEventsResult", REPLAY_INV, true, true).rules(&[("active_turn", FieldRule::Opt)]).checks(None, Some("crate::execution_events_pb::validate_page")),
    StructSpec::new("AgentCommittedEvent", "crate::AgentCommittedEvent", REPLAY_INV, true, true).rules(&[
        ("command", FieldRule::Opt), ("settlement", FieldRule::Opt), ("automation_input", FieldRule::Opt),
        ("execution_model", FieldRule::OptExt { enc: "crate::execution_events_pb::encode_model_ref", dec: "crate::execution_events_pb::decode_model_ref", enc_fallible: false, dec_fallible: true, dec_takes_option: false }),
        ("history_supplement", FieldRule::Expr { enc: "value.history_supplement.as_ref().map(crate::execution_events_pb::encode_capture).transpose()?.unwrap_or_default()", dec: "crate::execution_events_pb::decode_capture(&value.history_supplement)?" }),
    ]).checks(None, Some("crate::execution_events_pb::validate_record")),
    StructSpec::new("AgentMemoryModelUsage", "crate::AgentMemoryModelUsage", REPLAY_INV, false, true).rules(&[
        ("model_ref", FieldRule::Ext { enc: "crate::execution_events_pb::encode_model_ref", dec: "crate::execution_events_pb::decode_model_ref", enc_fallible: false, dec_fallible: true, dec_takes_option: false }),
        ("usage", FieldRule::Expr { enc: "Some(encode_token_usage_infallible(value.usage))", dec: "decode_token_usage_infallible(value.usage.ok_or_else(crate::harness_pb::invalid)?)" }),
    ]).checks(None, Some("crate::execution_events_pb::validate_memory_usage")),
    StructSpec::new("DreamMemoryFormation", "crate::DreamMemoryFormation", DREAM_INV, false, true).rules(&[("failure", FieldRule::Opt)]),
    StructSpec::new("DreamMemoryResult", "crate::DreamMemoryResult", DREAM_INV, false, true).rules(&[("formation", FieldRule::Opt)]),
    StructSpec::new("AgentSessionTitleResult", "crate::AgentSessionTitleResult", TITLE_INV, false, true).rules(&[("model_usage", FieldRule::Opt)]).checks(None, Some("crate::session_title_pb::validate_result")),
    StructSpec::new("DreamMemoryCursor", "crate::dream::DreamMemoryCursor", "crate::dream_pb::invalid", false, true).checks(None, Some("crate::dream_pb::validate_cursor")),
    StructSpec::new("SessionHistoryCursor", "crate::SessionHistoryCursor", "crate::execution_state_pb::cursor_invalid", false, true).checks(None, Some("crate::execution_state_pb::validate_history_cursor")),
    StructSpec::new("SessionExecutionState", "crate::SessionExecutionState", "crate::execution_state_pb::state_invalid", false, true).rules(&[("active_turn", FieldRule::OptExt { enc: "crate::execution_state_pb::encode_active_turn", dec: "crate::execution_state_pb::decode_active_turn", enc_fallible: false, dec_fallible: false, dec_takes_option: false })]),
    StructSpec::new("WorkspaceMemoryEntry", "talos_memory::UserWorkspaceMemoryEntry", "crate::memory_pb::invalid", false, true).checks(None, Some("crate::memory_pb::validate_entry")),
    StructSpec::new("WorkspaceMemoryEntryUpdate", "talos_memory::UserWorkspaceMemoryEntryUpdate", "crate::memory_pb::invalid", false, true),
    // Harness & ExecutionEvents (Stage 4)
    StructSpec::new("CompactionMetrics", "talos_types::ContextCompactionMetrics", "crate::harness_pb::invalid", false, false),
    StructSpec::new("ToolExecutionMetrics", "talos_types::ToolExecutionMetrics", "crate::harness_pb::invalid", false, false),
    StructSpec::new("SearchMatch", "talos_types::TalosToolSearchMatch", "crate::harness_pb::invalid", false, false),
    StructSpec::new("DynamicToolResult", "talos_types::DynamicToolResult", "crate::harness_pb::invalid", false, false),
    StructSpec::new("QuestionOption", "talos_types::QuestionOption", "crate::harness_pb::invalid", false, false),
    StructSpec::new("Question", "talos_types::QuestionParams", "crate::harness_pb::invalid", false, false),
    StructSpec::new("ContextCompaction", "talos_agent_api::AgentContextCompaction", "crate::harness_pb::invalid", false, true).named("compaction").rules(&[("metrics", FieldRule::Opt)]),
    StructSpec::new("CompactionDelta", "talos_agent_api::AgentContextCompactionDelta", "crate::harness_pb::invalid", false, true).rules(&[("metrics", FieldRule::Opt)]),
    StructSpec::new("SubagentSpawnResult", "talos_types::SubagentSpawnResult", "crate::harness_pb::invalid", false, true),
    StructSpec::new("SendMessageResult", "talos_types::SendMessageResult", "crate::harness_pb::invalid", false, true),
    StructSpec::new("AgentTreeNode", "talos_types::AgentTreeNode", "crate::harness_pb::invalid", false, true),
    StructSpec::new("AgentTree", "talos_types::AgentTreeSnapshot", "crate::harness_pb::invalid", false, true),
    StructSpec::new("AgentEvent", "talos_agent_api::AgentEvent", HARNESS_INV, true, true),
    StructSpec::new("TurnFailed", "talos_agent_api::AgentTurnFailed", HARNESS_INV, false, true),
    StructSpec::new("BlockDelta", "talos_agent_api::AgentMessageBlockDelta", HARNESS_INV, false, true),
    StructSpec::new("ToolResult", "talos_agent_api::AgentToolResult", HARNESS_INV, true, true).rules(&[("metrics", FieldRule::Opt)]),
    StructSpec::new("ToolCall", "talos_agent_api::AgentToolCall", HARNESS_INV, true, true),
    StructSpec::new("MessageBlock", "talos_agent_api::AgentMessageBlock", HARNESS_INV, true, true),
    StructSpec::new("PendingUserAction", "talos_types::PendingUserAction", HARNESS_INV, false, true),
    StructSpec::new("PromptWarningNotice", "talos_agent_api::PromptWarningNotice", HARNESS_INV, false, true),
    StructSpec::new("GitPlacementNotice", "talos_agent_api::GitPlacementNotice", HARNESS_INV, false, true),
    StructSpec::new("SystemNotice", "talos_agent_api::AgentSystemNotice", HARNESS_INV, false, true),
    StructSpec::new("ExternalPermissionOption", "talos_types::ExternalPermissionOption", HARNESS_INV, false, true),
    StructSpec::new("UserFormOption", "talos_types::UserFormOption", HARNESS_INV, false, false),
    StructSpec::new("UserFormField", "talos_types::UserFormField", HARNESS_INV, false, true),
    StructSpec::new("UserForm", "talos_types::UserFormParams", HARNESS_INV, false, true).named("user_form"),
    StructSpec::new("ExternalPermission", "talos_types::ExternalPermissionParams", HARNESS_INV, false, true)
        .rules(&[("subject", FieldRule::Expr {
            enc: "value.subject.map(|s| encode_external_permission_subject_infallible(*s))",
            dec: "value.subject.map(decode_external_permission_subject).transpose()?.map(Box::new)",
        })]),
    StructSpec::new("SandboxApproval", "talos_types::SandboxApprovalParams", HARNESS_INV, false, true),
    StructSpec::new("SubagentSnapshot", "talos_types::SubagentSnapshot", HARNESS_INV, false, true).rules(&[("latest_update", FieldRule::Opt)]),
    StructSpec::new("SubagentRef", "talos_types::SubagentRef", "crate::harness_pb::invalid", false, true).rules(&[("path", FieldRule::Expr { enc: "value.path.as_str().into()", dec: "<talos_types::AgentPath as std::str::FromStr>::from_str(&value.path)?" })]),
    StructSpec::new("SubagentUpdate", "talos_types::SubagentUpdate", "crate::harness_pb::invalid", false, true),
    StructSpec::new("FileDiff", "talos_types::TalosToolFileDiff", "crate::harness_pb::invalid", false, true),
    StructSpec::new("DiffHunk", "talos_types::TalosToolDiffHunk", "crate::harness_pb::invalid", false, true),
    StructSpec::new("BashOutputLog", "talos_types::talos::BashOutputLog", "crate::harness_pb::invalid", false, true),
    StructSpec::new("ToolProgress", "talos_agent_api::AgentToolProgress", "crate::harness_pb::invalid", false, true),
    StructSpec::new("AssistantText", "talos_agent_api::AgentAssistantText", "crate::harness_pb::invalid", false, true),
    StructSpec::new("AgentMessage", "talos_agent_api::AgentMessage", "crate::harness_pb::invalid", true, true),
    StructSpec::new("AgentCommandIdentity", "crate::AgentCommandIdentity", "crate::harness_pb::invalid", false, true).checks(None, Some("crate::harness_pb::run::validate_command")),
    StructSpec::new("InterruptParams", "crate::AgentInterruptParams", "crate::harness_pb::invalid", false, true).checks(None, Some("crate::harness_pb::run::validate_interrupt_params")),
    StructSpec::new("TurnRef", "talos_types::AgentTurnRef", "crate::harness_pb::invalid", false, true).checks(None, Some("crate::harness_pb::context::validate_turn_ref")),
    StructSpec::new("TokenUsage", "talos_types::TokenUsage", "crate::harness_pb::invalid", false, false),
    StructSpec::new("ContextUsage", "talos_types::ContextUsage", "crate::harness_pb::invalid", false, false),
    StructSpec::new("RunMetrics", "talos_agent_api::AgentRunMetrics", "crate::harness_pb::invalid", false, true).rules(&[("context", FieldRule::Opt)]),
    StructSpec::new("ModelCost", "talos_config::ModelCostConfig", "crate::harness_pb::invalid", false, false),
    StructSpec::new("SessionEnvironment", "talos_types::talos::TalosSessionEnvironment", "crate::harness_pb::invalid", true, true).rules(&[("directory", FieldRule::Path)]),
    StructSpec::new("AgentSessionEventCursor", "crate::AgentSessionEventCursor", "crate::execution_events_pb::invalid", false, true).named("event_cursor").checks(None, Some("crate::execution_events_pb::validate_cursor")),
];

#[rustfmt::skip]
const INSTALLED_PLUGIN: VariantShape = VariantShape::Struct { rename: None, rules: &[("install_id", FieldRule::Newtype("talos_types::PluginInstallId")), ("installed_path", FieldRule::Path)] };
#[rustfmt::skip]
const BROWSER_REV: VariantShape = VariantShape::Struct { rename: None, rules: &[("expected_revision", FieldRule::Checked("crate::environment_browser_pb::checked"))] };
const EMPTY_STRUCT: VariantShape = VariantShape::Struct {
    rename: None,
    rules: &[],
};
const GOAL_ID: VariantShape = VariantShape::Struct {
    rename: None,
    rules: &[(
        "goal_id",
        FieldRule::Checked("crate::automation_pb::actions::required_id"),
    )],
};
const LOOP_ID: VariantShape = VariantShape::Struct {
    rename: None,
    rules: &[(
        "loop_id",
        FieldRule::Checked("crate::automation_pb::actions::required_id"),
    )],
};

#[rustfmt::skip]
pub const ONEOF_SPECS: &[OneofSpec] = &[
    OneofSpec::harness("queued_message_source", "QueuedMessageSource", "talos_types::QueuedMessageSource", &[
        ("loop_task", VariantShape::Struct { rename: Some("Loop"), rules: &[] }),
    ]),
    OneofSpec::harness("session_send_input", "SessionSendInput", "talos_types::SessionSendInput", &[
        ("text", VariantShape::Named("text")),
        ("forward", VariantShape::Struct { rename: None, rules: &[] }),
    ]),
    OneofSpec::harness("worker_automation_action", "WorkerAutomationAction", "crate::WorkerAutomationAction", &[]),
    OneofSpec::harness("automation_list_entry", "AutomationListEntry", "talos_types::AutomationListEntry", &[("goal",VariantShape::Named("goal")), ("loop_task",VariantShape::RenamedNamed("Loop","loop_task"))]),
    OneofSpec::harness("queue_command", "QueueCommand", "crate::QueueCommand", &[
        ("update", VariantShape::Struct { rename: None, rules: &[] }),
        ("reorder", VariantShape::Struct { rename: None, rules: &[] }),
        ("start", VariantShape::Struct { rename: None, rules: &[] }),
        ("patch_binding", VariantShape::Struct { rename: None, rules: &[
            ("expected", FieldRule::Expr { enc: "Some(*expected)", dec: "Box::new(value.expected.ok_or_else(crate::harness_pb::invalid)?)" }),
            ("settings", FieldRule::Expr { enc: "Some(*settings)", dec: "Box::new(value.settings.ok_or_else(crate::harness_pb::invalid)?)" }),
        ] }),
        ("steer", VariantShape::Struct { rename: None, rules: &[("command", FieldRule::Opt)] }),
    ]),
    OneofSpec { fn_stem: "session_activity_result", pb_msg: "SessionActivityResult", domain_ty: "talos_types::SessionActivityResponse", invalid_fn: ENV_INV, enc_fallible: true, dec_fallible: true,
        variants: &[("cancel_work", VariantShape::Named("item")), ("account_status", VariantShape::Named("status"))], post_decode: None },
    OneofSpec::harness("agent_config_value", "AgentConfigValue", "talos_types::AgentConfigValue", &[]),
    OneofSpec::harness("external_permission_subject", "ExternalPermissionSubject", "talos_types::ExternalPermissionSubject", &[("other_kind", VariantShape::RenamedNamed("Other", "kind"))]),
    OneofSpec::harness("external_permission_response", "ExternalPermissionResponse", "talos_types::ExternalPermissionResponse", &[("option_id", VariantShape::RenamedNamed("SelectedOption", "option_id"))]),
    OneofSpec::harness("user_form_response", "UserFormResponse", "talos_types::UserFormResponse", &[("submitted", VariantShape::Struct { rename: None, rules: &[] })]),
    OneofSpec::harness("settlement", "Settlement", "crate::AgentRunSettlement", &[
        ("waiting", VariantShape::Struct { rename: Some("WaitingForInput"), rules: &[] }),
        ("finished", VariantShape::Struct { rename: None, rules: &[("result", FieldRule::Expr {
            enc: "Some(crate::harness_pb::run::encode_business_result(result))",
            dec: "crate::harness_pb::run::decode_business_result(value.result.ok_or_else(crate::harness_pb::invalid)?)?",
        })] }),
    ]).fallible_encode(),
    OneofSpec { fn_stem: "memory_update", pb_msg: "WorkspaceMemoryUpdate", domain_ty: "talos_memory::UserWorkspaceMemoryUpdate", invalid_fn: "crate::memory_pb::invalid", enc_fallible: false, dec_fallible: true, post_decode: Some("crate::memory_pb::validate_update"),
        variants: &[("create_entry", VariantShape::Named("entry")), ("upsert_entry", VariantShape::Named("entry")), ("replace_entry", VariantShape::Named("entry")), ("remove_entry", VariantShape::Named("key"))] },
    OneofSpec { fn_stem: "automation_turn_origin", pb_msg: "AutomationTurnOrigin", domain_ty: "talos_types::AutomationTurnOrigin", invalid_fn: AUTO_INV, enc_fallible: false, dec_fallible: true, post_decode: None,
        variants: &[("goal", VariantShape::Struct { rename: None, rules: &[("goal_id", FieldRule::Checked("crate::automation_pb::actions::required_id"))] }), ("loop_task", VariantShape::Struct { rename: Some("Loop"), rules: &[("loop_id", FieldRule::Checked("crate::automation_pb::actions::required_id")), ("occurrence_id", FieldRule::Checked("crate::automation_pb::actions::required_id"))] })] },
    OneofSpec { fn_stem: "automation_object_ref", pb_msg: "AutomationObjectRef", domain_ty: "talos_types::AutomationObjectRef", invalid_fn: AUTO_INV, enc_fallible: false, dec_fallible: true, post_decode: Some("crate::automation_pb::validate_object_ref"),
        variants: &[("goal_id", VariantShape::RenamedNamed("Goal", "goal_id")), ("loop_id", VariantShape::RenamedNamed("Loop", "loop_id"))] },
    OneofSpec { fn_stem: "config_read", pb_msg: "ConfigRead", domain_ty: "talos_types::ConfigResponse", invalid_fn: ENV_INV, enc_fallible: true, dec_fallible: true, post_decode: None,
        variants: &[("llm", VariantShape::Struct { rename: None, rules: &[("config", FieldRule::Boxed)] }), ("web_search", VariantShape::BoxedNamed("config")), ("session_message_send_policy", VariantShape::Named("policy")),
        ("agent_providers", VariantShape::Struct { rename: None, rules: &[("config", FieldRule::Expr {
            enc: "config.into_iter().map(|(kind, defaults)| pb::AgentProviderUpdate { provider_kind: encode_agent_provider_kind(kind), defaults: Some(encode_agent_provider_defaults_infallible(defaults)) }).collect()",
            dec: "value.config.into_iter().map(|item| Ok((decode_agent_provider_kind(item.provider_kind, crate::environment_pb::invalid)?, decode_agent_provider_defaults(item.defaults.ok_or_else(crate::environment_pb::invalid)?)?))).collect::<TalosResult<_>>()?",
        })] })] },
    OneofSpec { fn_stem: "execution_settlement", pb_msg: "AgentExecutionSettlement", domain_ty: "crate::AgentExecutionSettlement", invalid_fn: REPLAY_INV, enc_fallible: false, dec_fallible: true, post_decode: None,
        variants: &[("waiting", VariantShape::Struct { rename: Some("WaitingForInput"), rules: &[("event", FieldRule::Skip)] })] },
    OneofSpec::harness("user_content", "UserContent", "talos_types::AgentUserContent", &[("text", VariantShape::Named("text")), ("file_id", VariantShape::RenamedNamed("File", "file_id"))]),
    OneofSpec::harness("pending_input", "PendingInput", "talos_agent_api::AgentPendingInput", &[("user_action", VariantShape::Named("action"))]),
    OneofSpec::harness("tool_content", "ToolContent", "talos_types::TalosContentItem", &[
        ("text", VariantShape::Named("text")), ("json", VariantShape::Named("value")), ("subagent_result", VariantShape::Named("result")),
        ("file_read", VariantShape::Struct { rename: None, rules: &[("offset", FieldRule::TryInto), ("limit", FieldRule::TryInto), ("total_lines", FieldRule::OptTryInto)] }),
        ("search_results", VariantShape::Struct { rename: None, rules: &[("offset", FieldRule::TryInto), ("limit", FieldRule::TryInto), ("total_matches", FieldRule::OptTryInto)] }),
        ("bash_output", VariantShape::Struct { rename: None, rules: &[("output_log", FieldRule::Opt)] }),
        ("web_reference", VariantShape::Struct { rename: None, rules: &[("provider_rank", FieldRule::OptTryInto)] }),
    ]).fallible_encode(),
    OneofSpec { fn_stem: "automation_action", pb_msg: "AutomationAction", domain_ty: "talos_types::AutomationAction", invalid_fn: AUTO_INV, enc_fallible: false, dec_fallible: true, variants: &[("goal", VariantShape::Named("action")), ("loop_task", VariantShape::RenamedNamed("Loop", "action"))], post_decode: None },
    OneofSpec { fn_stem: "automation_goal_action", pb_msg: "AutomationGoalAction", domain_ty: "talos_types::GoalAction", invalid_fn: AUTO_INV, enc_fallible: false, dec_fallible: true, variants: &[("read", EMPTY_STRUCT), ("edit", GOAL_ID), ("pause", GOAL_ID), ("resume", GOAL_ID), ("clear", GOAL_ID), ("complete", GOAL_ID)], post_decode: None },
    OneofSpec { fn_stem: "automation_loop_action", pb_msg: "AutomationLoopAction", domain_ty: "talos_types::LoopAction", invalid_fn: AUTO_INV, enc_fallible: false, dec_fallible: true, variants: &[("list", EMPTY_STRUCT), ("edit", LOOP_ID), ("stop", LOOP_ID), ("clear", LOOP_ID), ("decide", LOOP_ID)], post_decode: None },
    OneofSpec { fn_stem: "automation_loop_schedule", pb_msg: "AutomationLoopSchedule", domain_ty: "talos_types::LoopSchedule", invalid_fn: AUTO_INV, enc_fallible: false, dec_fallible: true, variants: &[("fixed_minutes", VariantShape::RenamedNamed("FixedInterval", "minutes")), ("model_decided", EMPTY_STRUCT)], post_decode: Some("talos_types::LoopSchedule::validate") },
    OneofSpec { fn_stem: "automation_loop_decision", pb_msg: "AutomationLoopDecision", domain_ty: "talos_types::LoopWakeDecision", invalid_fn: AUTO_INV, enc_fallible: false, dec_fallible: true, variants: &[("continue_loop", VariantShape::Struct { rename: Some("Continue"), rules: &[("delay_minutes", FieldRule::Checked("crate::automation_pb::actions::positive_delay"))] }), ("stop_reason", VariantShape::RenamedNamed("Stop", "reason"))], post_decode: None },
    OneofSpec { fn_stem: "collaboration_result", pb_msg: "CollaborationResult", domain_ty: "talos_types::CollaborationToolResult", invalid_fn: "crate::harness_pb::invalid", enc_fallible: false, dec_fallible: true, variants: &[], post_decode: None },
    OneofSpec { fn_stem: "plugin_install_source", pb_msg: "PluginInstallSource", domain_ty: "talos_types::PluginInstallSource", invalid_fn: ENV_INV, enc_fallible: true, dec_fallible: true, variants: &[("marketplace", VariantShape::Struct { rename: None, rules: &[("source_id", FieldRule::Newtype("talos_types::MarketplaceSourceId"))] }), ("local_path", VariantShape::Struct { rename: None, rules: &[("source_id", FieldRule::Newtype("talos_types::MarketplaceSourceId")), ("path", FieldRule::Path)] })], post_decode: None },
    OneofSpec { fn_stem: "marketplace_source_location", pb_msg: "MarketplaceSourceLocation", domain_ty: "talos_types::MarketplaceSourceLocation", invalid_fn: ENV_INV, enc_fallible: true, dec_fallible: true, variants: &[("local_package", VariantShape::Struct { rename: None, rules: &[("path", FieldRule::Path)] }), ("local_folder", VariantShape::Struct { rename: None, rules: &[("path", FieldRule::Path)] })], post_decode: None },
    OneofSpec { fn_stem: "marketplace_source_input", pb_msg: "MarketplaceSourceInput", domain_ty: "talos_types::MarketplaceSourceInput", invalid_fn: ENV_INV, enc_fallible: true, dec_fallible: true, variants: &[("local_package", VariantShape::Struct { rename: None, rules: &[("path", FieldRule::Path)] }), ("local_folder", VariantShape::Struct { rename: None, rules: &[("path", FieldRule::Path)] })], post_decode: None },
    OneofSpec { fn_stem: "mcp_authentication", pb_msg: "McpAuthentication", domain_ty: "talos_types::McpAuthentication", invalid_fn: ENV_INV, enc_fallible: true, dec_fallible: true, variants: &[("o_auth", VariantShape::Struct { rename: None, rules: &[("config", FieldRule::Boxed)] })], post_decode: None },
    OneofSpec { fn_stem: "mcp_authentication_state", pb_msg: "McpAuthenticationState", domain_ty: "talos_types::McpAuthenticationState", invalid_fn: ENV_INV, enc_fallible: true, dec_fallible: true, variants: &[], post_decode: None },
    OneofSpec { fn_stem: "mcp_credentials_change", pb_msg: "McpCredentialsChange", domain_ty: "talos_types::McpCredentialsChange", invalid_fn: ENV_INV, enc_fallible: true, dec_fallible: true, variants: &[], post_decode: None },
    OneofSpec { fn_stem: "mcp_definition_ref", pb_msg: "McpDefinitionRef", domain_ty: "talos_types::McpDefinitionRef", invalid_fn: ENV_INV, enc_fallible: true, dec_fallible: true, variants: &[("plugin", VariantShape::Struct { rename: None, rules: &[("install_id", FieldRule::Newtype("talos_types::PluginInstallId"))] })], post_decode: None },
    OneofSpec { fn_stem: "mcp_server_source", pb_msg: "McpServerSource", domain_ty: "talos_types::McpServerSource", invalid_fn: ENV_INV, enc_fallible: true, dec_fallible: true, variants: &[("plugin", VariantShape::Struct { rename: None, rules: &[("plugin_id", FieldRule::Newtype("talos_types::PluginId")), ("install_id", FieldRule::Newtype("talos_types::PluginInstallId"))] })], post_decode: None },
    OneofSpec { fn_stem: "mcp_server_status", pb_msg: "McpServerStatus", domain_ty: "talos_types::McpServerStatus", invalid_fn: ENV_INV, enc_fallible: true, dec_fallible: true, variants: &[], post_decode: None },
    OneofSpec { fn_stem: "mcp_transport_definition", pb_msg: "McpTransportDefinition", domain_ty: "talos_types::McpTransportDefinition", invalid_fn: ENV_INV, enc_fallible: true, dec_fallible: true, variants: &[("stdio", VariantShape::Struct { rename: None, rules: &[("cwd", FieldRule::OptPath)] })], post_decode: None },
    OneofSpec { fn_stem: "plugin_definition", pb_msg: "PluginDefinition", domain_ty: "talos_types::PluginDefinition", invalid_fn: ENV_INV, enc_fallible: true, dec_fallible: true, variants: &[], post_decode: None },
    OneofSpec { fn_stem: "plugin_status", pb_msg: "PluginStatus", domain_ty: "talos_types::PluginStatus", invalid_fn: ENV_INV, enc_fallible: true, dec_fallible: true, variants: &[("installed", INSTALLED_PLUGIN), ("update_available", INSTALLED_PLUGIN), ("source_missing", INSTALLED_PLUGIN), ("conflict", VariantShape::Struct { rename: None, rules: &[("install_id", FieldRule::OptNewtype("talos_types::PluginInstallId"))] })], post_decode: None },
    OneofSpec { fn_stem: "plugin_install_target", pb_msg: "PluginInstallTarget", domain_ty: "talos_types::PluginInstallTarget", invalid_fn: ENV_INV, enc_fallible: true, dec_fallible: true, variants: &[("manual_mcp_server", VariantShape::Struct { rename: None, rules: &[("server", FieldRule::Boxed), ("credentials", FieldRule::Opt)] }), ("plugin", VariantShape::Struct { rename: None, rules: &[("plugin_id", FieldRule::Newtype("talos_types::PluginId"))] })], post_decode: None },
    OneofSpec { fn_stem: "worker_plugin_change", pb_msg: "PluginPrepareParams", domain_ty: "crate::WorkerPluginChange", invalid_fn: ENV_INV, enc_fallible: true, dec_fallible: true, variants: &[], post_decode: None },
    OneofSpec { fn_stem: "browser_readiness", pb_msg: "BrowserReadiness", domain_ty: "talos_types::BrowserReadiness", invalid_fn: ENV_INV, enc_fallible: false, dec_fallible: true, variants: &[("unavailable", VariantShape::Named("error"))], post_decode: None },
    OneofSpec { fn_stem: "browser_display_capability", pb_msg: "BrowserDisplayCapability", domain_ty: "talos_types::BrowserDisplayCapability", invalid_fn: ENV_INV, enc_fallible: false, dec_fallible: true, variants: &[("docker_desktop", VariantShape::Named("target_id")), ("unavailable", VariantShape::Named("reason"))], post_decode: None },
    OneofSpec { fn_stem: "browser_control_owner", pb_msg: "BrowserControlOwner", domain_ty: "talos_types::BrowserControlOwner", invalid_fn: ENV_INV, enc_fallible: false, dec_fallible: true, variants: &[("handing_over", VariantShape::Named("controller_id")), ("human", VariantShape::Named("controller_id")), ("suspended", VariantShape::Named("reason"))], post_decode: None },
    OneofSpec { fn_stem: "browser_operation", pb_msg: "BrowserParams", domain_ty: "talos_types::BrowserOperation", invalid_fn: ENV_INV, enc_fallible: false, dec_fallible: true, variants: &[("select_target", BROWSER_REV), ("connect", BROWSER_REV), ("disconnect", BROWSER_REV), ("pause", BROWSER_REV), ("resume", BROWSER_REV), ("take_control", BROWSER_REV), ("release_control", BROWSER_REV)], post_decode: None },
    OneofSpec { fn_stem: "preview_document", pb_msg: "PreviewDocument", domain_ty: "talos_types::FilePreviewDocument", invalid_fn: ENV_INV, enc_fallible: false, dec_fallible: true, variants: &[("pdf", VariantShape::Named("resource_path")), ("unavailable", VariantShape::Named("reason"))], post_decode: None },
    OneofSpec { fn_stem: "preview_operation", pb_msg: "PreviewOperation", domain_ty: "talos_types::WorkerPreviewRequest", invalid_fn: ENV_INV, enc_fallible: true, dec_fallible: true, variants: &[("open", VariantShape::Struct { rename: None, rules: &[("root", FieldRule::Path), ("path", FieldRule::Path)] }), ("write", VariantShape::Struct { rename: None, rules: &[("data", FieldRule::Bytes)] }), ("read", VariantShape::Struct { rename: None, rules: &[("path", FieldRule::Path)] }), ("close", VariantShape::Named("handle"))], post_decode: None },
    OneofSpec { fn_stem: "preview_result", pb_msg: "PreviewResult", domain_ty: "talos_types::WorkerPreviewResponse", invalid_fn: ENV_INV, enc_fallible: true, dec_fallible: true, variants: &[], post_decode: None },
    OneofSpec { fn_stem: "file_scope", pb_msg: "FileScope", domain_ty: "talos_types::FileScope", invalid_fn: "crate::resources_pb::invalid", enc_fallible: false, dec_fallible: true, variants: &[("project_id", VariantShape::RenamedNamed("Project", "project_id"))], post_decode: Some("crate::resources_pb::validate_scope") },
    OneofSpec { fn_stem: "optional_memory_field", pb_msg: "OptionalMemoryField", domain_ty: "talos_memory::OptionalField<String>", invalid_fn: "crate::memory_pb::invalid", enc_fallible: false, dec_fallible: true, variants: &[], post_decode: None },
    OneofSpec { fn_stem: "media_source", pb_msg: "MediaSource", domain_ty: "talos_types::AgentMediaSource", invalid_fn: "crate::harness_pb::invalid", enc_fallible: false, dec_fallible: true, variants: &[("url", VariantShape::Named("url")), ("inline_base64", VariantShape::Named("data"))], post_decode: None },
    OneofSpec { fn_stem: "question_answer", pb_msg: "QuestionAnswer", domain_ty: "talos_types::QuestionAnswer", invalid_fn: "crate::harness_pb::invalid", enc_fallible: false, dec_fallible: true, variants: &[("option_id", VariantShape::RenamedNamed("SelectedOption", "option_id")), ("text", VariantShape::RenamedNamed("FreeForm", "text"))], post_decode: None },
    OneofSpec { fn_stem: "action_response", pb_msg: "UserActionResponse", domain_ty: "talos_types::UserActionResponse", invalid_fn: "crate::harness_pb::invalid", enc_fallible: false, dec_fallible: true, variants: &[], post_decode: None },
    OneofSpec { fn_stem: "diff_line", pb_msg: "DiffLine", domain_ty: "talos_types::TalosToolDiffLine", invalid_fn: "crate::harness_pb::invalid", enc_fallible: false, dec_fallible: true, variants: &[("context", VariantShape::Named("text")), ("added", VariantShape::Named("text")), ("removed", VariantShape::Named("text"))], post_decode: None },
    OneofSpec { fn_stem: "interrupt_result", pb_msg: "InterruptResult", domain_ty: "talos_agent_api::AgentInterruptOutcome", invalid_fn: "crate::harness_pb::invalid", enc_fallible: false, dec_fallible: true, variants: &[("unconfirmed_task_count", VariantShape::RenamedNamed("CleanupUnconfirmed", "task_count"))], post_decode: None },
];
