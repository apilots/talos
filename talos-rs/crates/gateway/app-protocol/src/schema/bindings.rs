//! Non-generated transport metadata and support profiles.
use super::*;

pub(super) struct ManualRpcClassification {
    pub(super) http: Option<HttpRouteMetadata>,
    pub(super) extra_transports: &'static [TransportKind],
    pub(super) profiles: BTreeMap<SupportProfile, ProfileRequirement>,
    pub(super) capability_flag: Option<&'static str>,
}

fn route(
    verb: &str,
    path: &str,
    mode: &str,
    scope: &str,
    source: HttpBindingSource,
) -> HttpRouteMetadata {
    HttpRouteMetadata {
        verb: verb.to_owned(),
        additional_verbs: Vec::new(),
        path: path.to_owned(),
        mode: mode.to_owned(),
        scope: scope.to_owned(),
        source,
        supports_range: false,
    }
}

fn rpc_http(
    http: HttpRouteMetadata,
    extra_transports: &'static [TransportKind],
    profiles: BTreeMap<SupportProfile, ProfileRequirement>,
    capability_flag: Option<&'static str>,
) -> ManualRpcClassification {
    ManualRpcClassification {
        http: Some(http),
        extra_transports,
        profiles,
        capability_flag,
    }
}

pub(super) fn classify_rpc_without_generated_http(
    wire: &str,
    target_binding: &str,
) -> Option<ManualRpcClassification> {
    let scope = if matches!(target_binding, "opt_node_id" | "req_node_id") {
        "computer"
    } else {
        "none"
    };
    let req = ProfileRequirement::Required;
    let opt = ProfileRequirement::Optional;
    let unsup = ProfileRequirement::Unsupported;
    let rest = &[TransportKind::HttpRest];
    let multipart = &[TransportKind::HttpMultipart];
    let dispatch = &[TransportKind::HttpRpcDispatch];
    let manual = HttpBindingSource::Manual;
    let rpc_dispatch = HttpBindingSource::RpcDispatch;

    Some(match wire {
        "agent/read" => rpc_http(
            route(
                "GET",
                "/v1/agents/{agentRef.agentId}",
                "custom",
                "none",
                manual,
            ),
            rest,
            profile_map(req, req, req),
            None,
        ),
        "initialize"
        | "desktop/streamOpen"
        | "desktop/streamSend"
        | "desktop/streamClose"
        | "desktop/computerIdentity"
        | "desktop/computerEnroll" => ManualRpcClassification {
            http: None,
            extra_transports: &[],
            profiles: profile_map(unsup, req, unsup),
            capability_flag: None,
        },
        "auth/session/read" | "auth/session/clear" | "event/subscribe" | "event/unsubscribe" => {
            ManualRpcClassification {
                http: None,
                extra_transports: &[],
                profiles: profile_map(unsup, req, req),
                capability_flag: None,
            }
        }
        "session/activity" => rpc_http(
            route(
                "POST",
                "/v1/sessions/{sessionId}/activity",
                "custom",
                "none",
                manual,
            ),
            rest,
            profile_map(req, req, req),
            None,
        ),
        "timeline/recover" => rpc_http(
            route(
                "GET",
                "/v1/sessions/{sessionId}/timeline/recovery",
                "custom",
                "none",
                manual,
            ),
            rest,
            profile_map(req, req, req),
            None,
        ),
        "turn/start" => rpc_http(
            route("POST", "/v1/turns/start", "json", scope, manual),
            rest,
            profile_map(req, req, req),
            None,
        ),
        "turn/retry" => rpc_http(
            route("POST", "/v1/turns/retry", "json", "none", manual),
            rest,
            profile_map(req, req, req),
            None,
        ),
        "swarm/start" | "swarm/list" | "swarm/get" | "swarm/board/list" | "swarm/decide" => {
            rpc_http(
                route("POST", "/v1/app/request", "json", "none", rpc_dispatch),
                dispatch,
                profile_map(opt, opt, opt),
                Some("swarm"),
            )
        }
        "config/get" => rpc_http(
            route("GET", "/v1/config/{path}", "queryRest", scope, manual),
            rest,
            profile_map(req, req, req),
            None,
        ),
        "config/update" => rpc_http(
            route("PUT", "/v1/config", "custom", scope, manual),
            rest,
            profile_map(req, req, req),
            None,
        ),
        "config/delete" => rpc_http(
            route("POST", "/v1/app/request", "json", scope, rpc_dispatch),
            dispatch,
            profile_map(req, req, req),
            None,
        ),
        "artifact/publish" => rpc_http(
            route("POST", "/v1/artifacts", "multipart", "none", manual),
            multipart,
            profile_map(opt, opt, opt),
            Some("sessionArtifacts"),
        ),
        "artifact/list" => rpc_http(
            route("GET", "/v1/artifacts", "query", "none", manual),
            rest,
            profile_map(opt, opt, opt),
            Some("sessionArtifacts"),
        ),
        "file/upload" => rpc_http(
            route("POST", "/v1/files", "multipart", "none", manual),
            multipart,
            profile_map(req, req, req),
            None,
        ),
        "file/list" => rpc_http(
            route("GET", "/v1/files", "query", "none", manual),
            rest,
            profile_map(req, req, req),
            None,
        ),
        "file/content" => rpc_http(
            route("GET", "/v1/files/{fileId}/content", "none", "none", manual),
            rest,
            profile_map(req, req, req),
            None,
        ),
        "file/preview/prepare" => rpc_http(
            route("POST", "/v1/file-previews", "json", "none", manual),
            rest,
            profile_map(req, req, unsup),
            None,
        ),
        "file/preview/read" => rpc_http(
            route("POST", "/v1/file-previews/read", "json", "none", manual),
            rest,
            profile_map(req, req, unsup),
            None,
        ),
        "file/preview/close" => rpc_http(
            route("POST", "/v1/file-previews/close", "json", "none", manual),
            rest,
            profile_map(req, req, unsup),
            None,
        ),
        "workspace/doc/read" => rpc_http(
            route(
                "GET",
                "/v1/workspace/docs/{kind}",
                "queryRest",
                scope,
                manual,
            ),
            rest,
            profile_map(req, req, req),
            None,
        ),
        "workspace/doc/write" => rpc_http(
            route("PUT", "/v1/workspace/docs/{kind}", "custom", scope, manual),
            rest,
            profile_map(req, req, req),
            None,
        ),
        "auth/login/start" => rpc_http(
            route("POST", "/v1/auth/login/start", "json", "none", manual),
            rest,
            profile_map(req, req, req),
            None,
        ),
        "auth/login/status" => rpc_http(
            route("GET", "/v1/auth/login/status", "query", "none", manual),
            rest,
            profile_map(req, req, req),
            None,
        ),
        "auth/login/cancel" => rpc_http(
            route("POST", "/v1/auth/login/cancel", "json", "none", manual),
            rest,
            profile_map(req, req, req),
            None,
        ),
        _ => return None,
    })
}

pub(super) fn generated_rpc_profiles() -> BTreeMap<SupportProfile, ProfileRequirement> {
    let req = ProfileRequirement::Required;
    profile_map(req, req, req)
}

fn non_rpc(
    id: &str,
    kind: OperationKind,
    transport: TransportKind,
    http: HttpRouteMetadata,
) -> InventoryOperation {
    InventoryOperation {
        id: id.to_owned(),
        kind,
        transports: vec![transport],
        profiles: profile_map(
            ProfileRequirement::Required,
            ProfileRequirement::Unsupported,
            ProfileRequirement::Unsupported,
        ),
        capability_flag: None,
        rpc: None,
        http: Some(http),
    }
}

pub(super) fn explicit_non_rpc_operations() -> Vec<InventoryOperation> {
    let explicit = HttpBindingSource::ExplicitNonRpc;
    let mut preview_resource = route(
        "GET",
        "/v1/file-previews/resources/{previewId}/{resourcePath}",
        "queryRest",
        "none",
        explicit,
    );
    preview_resource.additional_verbs = vec!["HEAD".to_owned(), "OPTIONS".to_owned()];
    preview_resource.supports_range = true;

    vec![
        non_rpc(
            "discovery/health",
            OperationKind::Discovery,
            TransportKind::HttpRest,
            route("GET", "/health", "none", "none", explicit),
        ),
        non_rpc(
            "discovery/capabilities",
            OperationKind::Discovery,
            TransportKind::HttpRest,
            route("GET", "/v1/capabilities", "none", "none", explicit),
        ),
        non_rpc(
            "stream/sessionEvents",
            OperationKind::Stream,
            TransportKind::Sse,
            route(
                "GET",
                "/v1/sessions/{sessionId}/events",
                "custom",
                "none",
                explicit,
            ),
        ),
        non_rpc(
            "stream/desktop",
            OperationKind::Stream,
            TransportKind::WebSocket,
            route("GET", "/v1/desktop/stream", "query", "none", explicit),
        ),
        non_rpc(
            "auth/mcpOauthCallback",
            OperationKind::Auth,
            TransportKind::HttpRedirect,
            route("GET", "/v1/mcp/oauth/callback", "query", "none", explicit),
        ),
        non_rpc(
            "transfer/filePreviewResource",
            OperationKind::Transfer,
            TransportKind::HttpMedia,
            preview_resource,
        ),
        non_rpc(
            "transfer/appRequest",
            OperationKind::Transfer,
            TransportKind::HttpRpcDispatch,
            route("POST", "/v1/app/request", "json", "none", explicit),
        ),
        non_rpc(
            "transfer/llmConfigRead",
            OperationKind::Transfer,
            TransportKind::HttpRest,
            route("GET", "/v1/llm", "query", "computer", explicit),
        ),
        non_rpc(
            "transfer/llmConfigWrite",
            OperationKind::Transfer,
            TransportKind::HttpRest,
            route("PUT", "/v1/llm", "custom", "computer", explicit),
        ),
    ]
}

pub(super) fn default_profile_descriptors() -> BTreeMap<SupportProfile, ProfileDescriptor> {
    BTreeMap::from([
        (
            SupportProfile::RemoteClient,
            ProfileDescriptor {
                description:
                    "Remote HTTP/SSE/WebSocket SDK clients targeting a Gateway or selected Computer."
                        .to_owned(),
                primary_transports: vec![
                    TransportKind::HttpRest,
                    TransportKind::HttpRpcDispatch,
                    TransportKind::HttpMultipart,
                    TransportKind::HttpMedia,
                    TransportKind::HttpRedirect,
                    TransportKind::Sse,
                    TransportKind::WebSocket,
                ],
            },
        ),
        (
            SupportProfile::LocalIpc,
            ProfileDescriptor {
                description:
                    "Local App Server JSON-RPC stdio transport used by CLI, TUI and Desktop IPC."
                        .to_owned(),
                primary_transports: vec![TransportKind::JsonRpcStdio],
            },
        ),
        (
            SupportProfile::Embedded,
            ProfileDescriptor {
                description: "In-process embedded Rust GatewayClient implementation.".to_owned(),
                primary_transports: vec![TransportKind::InProcess],
            },
        ),
    ])
}
