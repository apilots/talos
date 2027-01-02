use std::any::TypeId;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use ts_rs::TS;

/// Generated HTTP REST binding metadata derived from `gateway_api_manifest!`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct GatewayHttpRouteSpec {
    pub wire: &'static str,
    pub verb: &'static str,
    pub path: String,
    pub mode: &'static str,
    pub scope: &'static str,
}

fn ts_type_name<T: TS + 'static>() -> String {
    if TypeId::of::<T>() == TypeId::of::<()>() {
        return "null".to_string();
    }
    let name = T::name();
    if matches!(
        name.as_str(),
        "null" | "string" | "number" | "boolean" | "unknown" | "never"
    ) {
        return name;
    }
    format!("AppProtocol.{name}")
}

// Groups whose SDK methods have the same names and arguments as the wire methods.
const RPC_GROUPS: &[&str] = &[
    "agent",
    "agentProvider",
    "agentTeam",
    "automation",
    "builtinJob",
    "computer",
    "file",
    "file/preview",
    "messageQueue",
    "plugin",
    "plugin/source",
    "project",
    "session",
    "skills",
    "trajectory",
];

fn upper_initial(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map(|first| first.to_ascii_uppercase().to_string() + chars.as_str())
        .unwrap_or_default()
}

fn kebab_path(wire: &str) -> String {
    let mut out = String::from("/v1/");
    for ch in wire.chars() {
        if ch.is_ascii_uppercase() {
            out.push('-');
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

fn default_param_expr(wire: &str) -> Option<&'static str> {
    match wire {
        "agent/list"
        | "agentTeam/list"
        | "auth/logout"
        | "auth/session/read"
        | "auth/session/clear"
        | "computer/list"
        | "config/reload"
        | "file/list"
        | "git/worktree/inventory/list"
        | "mcp/server/list"
        | "memory/entry/list"
        | "memory/file/list"
        | "model/list"
        | "plugin/source/list"
        | "profile/read"
        | "project/list"
        | "skills/refresh"
        | "user/current"
        | "workspace/doc/list"
        | "workspace/info" => Some("{}"),
        "skills/list" => Some("{ include_disabled: false }"),
        "fs/directory/read" => Some("{ path: null }"),
        _ => None,
    }
}

fn http_route_spec(
    wire: &str,
    target: &str,
) -> Option<(&'static str, String, &'static str, &'static str)> {
    let scope = if wire.starts_with("computer/") || matches!(wire, "auth/logout" | "user/current") {
        "root"
    } else if matches!(target, "opt_node_id" | "req_node_id") {
        "computer"
    } else {
        "none"
    };
    if wire.starts_with("automation/")
        || wire.starts_with("builtinJob/")
        || wire.starts_with("messageQueue/")
        || (wire.starts_with("plugin/") && !wire.starts_with("plugin/source/"))
        || matches!(
            wire,
            "git/checkout/read"
                | "git/worktree/manage"
                | "git/worktree/inventory/list"
                | "git/worktree/inventory/remove"
                | "skills/read"
                | "skills/resolve"
                | "desktop/open"
        )
    {
        return Some(("POST", kebab_path(wire), "json", scope));
    }
    let (verb, path, mode) = match wire {
        "agentProvider/accountStatus" => ("GET", "/v1/agent-providers/account-status", "query"),
        "agentProvider/list" => ("GET", "/v1/computers/{nodeId}/agent-providers", "none"),
        "agentTeam/list" => ("GET", "/v1/agent-teams", "query"),
        "agentTeam/create" => ("POST", "/v1/agent-teams", "json"),
        "agent/list" => ("GET", "/v1/agents", "query"),
        "agent/create" => ("POST", "/v1/agents", "json"),
        "agent/update" => ("PUT", "/v1/agents/{agentRef.agentId}", "json"),
        "agent/delete" => ("DELETE", "/v1/agents/{agentRef.agentId}", "json"),
        "agent/handoff" => ("POST", "/v1/agents/{agentRef.agentId}/handoff", "json"),
        "agent/merge" => ("POST", "/v1/agents/{agentRef.agentId}/merge", "json"),
        "agent/moveTeam" => ("POST", "/v1/agents/{agentRef.agentId}/move-team", "json"),
        "agent/send" => ("POST", "/v1/agents/{agentRef.agentId}/send", "json"),
        "computer/local" => ("GET", "/v1/computers/local", "none"),
        "computer/list" => ("GET", "/v1/computers", "query"),
        "computer/read" => ("GET", "/v1/computers/{nodeId}", "none"),
        "computer/create" => ("POST", "/v1/computers", "json"),
        "computer/rename" => ("PATCH", "/v1/computers/{nodeId}/name", "json"),
        "computer/delete" => ("DELETE", "/v1/computers/{nodeId}", "none"),
        "computer/setStatus" => ("PUT", "/v1/computers/{nodeId}/status", "json"),
        "computer/rotateCredential" => ("POST", "/v1/computers/{nodeId}/credential", "json"),
        "profile/read" => ("GET", "/v1/profile", "query"),
        "trajectory/capabilities" => ("GET", "/v1/trajectory/capabilities", "none"),
        "trajectory/readTurn" => ("POST", "/v1/trajectory/turn/read", "json"),
        "trajectory/readRequest" => ("POST", "/v1/trajectory/request/read", "json"),
        "trajectory/readTool" => ("POST", "/v1/trajectory/tool/read", "json"),
        "trajectory/readPayload" => ("POST", "/v1/trajectory/payload/read", "json"),
        "session/count" => ("GET", "/v1/session/count", "query"),
        "session/list" => ("GET", "/v1/sessions", "query"),
        "session/get" => ("GET", "/v1/sessions/{sessionId}", "queryRest"),
        "session/patch" => ("PATCH", "/v1/sessions/{sessionId}", "json"),
        "session/delete" => ("DELETE", "/v1/sessions/{sessionId}", "none"),
        "session/close" => ("POST", "/v1/sessions/{sessionId}/close", "none"),
        "session/compact" => ("POST", "/v1/sessions/{sessionId}/compact", "none"),
        "session/clear" => ("POST", "/v1/sessions/{sessionId}/clear", "none"),
        "session/fork" => ("POST", "/v1/sessions/{sessionId}/fork", "json"),
        "session/send" => ("POST", "/v1/sessions/{sessionId}/send", "json"),
        "session/rebuildView" => ("POST", "/v1/sessions/{sessionId}/rebuild-view", "none"),
        "session/active_turn" => ("GET", "/v1/sessions/{sessionId}/active-turn", "none"),
        "session/sideChat" => ("POST", "/v1/sessions/{sessionId}/side-chat", "json"),
        "session/subagents" => ("GET", "/v1/sessions/{sessionId}/subagents", "queryRest"),
        "session/history" => ("GET", "/v1/sessions/{sessionId}/history", "queryRest"),
        "project/create" => ("POST", "/v1/projects", "json"),
        "project/list" => ("GET", "/v1/projects", "query"),
        "project/read" => ("GET", "/v1/projects/{project_id}", "none"),
        "project/patch" => ("PATCH", "/v1/projects/{project_id}", "json"),
        "project/delete" => ("DELETE", "/v1/projects/{project_id}", "none"),
        "fs/directory/read" => ("GET", "/v1/fs/directory", "query"),
        "fs/directory/create" => ("POST", "/v1/fs/directory", "json"),
        "turn/interrupt" => ("POST", "/v1/turns/interrupt", "json"),
        "turn/input" => ("POST", "/v1/turns/input", "json"),
        "turn/withdrawInput" => ("POST", "/v1/turns/input/withdraw", "json"),
        "model/list" => ("GET", "/v1/models", "query"),
        "config/reload" => ("POST", "/v1/config/reload", "query"),
        "file/read" => ("GET", "/v1/files/{fileId}", "none"),
        "file/update" => ("PATCH", "/v1/files/{fileId}", "jsonRest"),
        "file/delete" => ("DELETE", "/v1/files/{fileId}", "none"),
        "memory/file/list" => ("GET", "/v1/memory/files", "query"),
        "memory/file/read" => ("GET", "/v1/memory/files/{date}", "queryRest"),
        "memory/file/write" => ("PUT", "/v1/memory/files/{date}", "json"),
        "workspace/info" => ("GET", "/v1/workspace/info", "query"),
        "workspace/doc/list" => ("GET", "/v1/workspace/docs", "query"),
        "skills/list" => ("GET", "/v1/skills", "query"),
        "skills/refresh" => ("POST", "/v1/skills/refresh", "query"),
        "skills/suggest" => ("GET", "/v1/skills/suggest", "query"),
        "plugin/source/list" => ("GET", "/v1/plugin/sources", "query"),
        "plugin/source/add" => ("POST", "/v1/plugin/sources", "json"),
        "plugin/source/refresh" => ("POST", "/v1/plugin/sources/refresh", "json"),
        "plugin/source/remove" => ("POST", "/v1/plugin/sources/remove", "json"),
        "browser/operate" => ("POST", "/v1/browser", "json"),
        "mcp/server/list" => ("GET", "/v1/mcp/servers", "query"),
        "mcp/server/import" => ("POST", "/v1/mcp/servers/import", "json"),
        "mcp/server/auth/start" => ("POST", "/v1/mcp/servers/auth/start", "json"),
        "mcp/server/auth/read" => ("POST", "/v1/mcp/servers/auth/read", "json"),
        "mcp/server/credentials/update" => ("PUT", "/v1/mcp/servers/credentials", "json"),
        "auth/logout" => ("POST", "/v1/auth/logout", "none"),
        "user/current" => ("GET", "/v1/user", "none"),
        "memory/entry/list" => ("GET", "/v1/memory/entries", "query"),
        "memory/search" => ("GET", "/v1/memory/search", "query"),
        "memory/get" => ("GET", "/v1/memory/entries/{memoryId}", "queryRest"),
        _ => return None,
    };
    Some((verb, path.to_string(), mode, scope))
}

fn write_group_method(group: &mut String, wire: &str, method: &str, null_params: bool) {
    if null_params {
        let _ = writeln!(group, "    {method}: () => call({wire:?}, null),");
        return;
    }
    let default = default_param_expr(wire)
        .map(|e| format!(" = {e}"))
        .unwrap_or_default();
    let _ = writeln!(
        group,
        "    {method}: (request: GatewayRpcMethodMap[{wire:?}][\"params\"]{default}) => call({wire:?}, request),"
    );
}

fn write_client_method(
    methods: &mut String,
    wire: &str,
    rust_name: &str,
    null_params: bool,
    transport_only: bool,
) {
    let mut words = rust_name.split('_');
    let mut name = words.next().unwrap_or_default().to_owned();
    for word in words {
        name.push_str(&upper_initial(word));
    }
    // The public SDK also accepts positional arguments for these two document operations.
    if matches!(wire, "workspace/doc/read" | "workspace/doc/write") {
        name.push_str("Request");
    }
    let visibility = if transport_only { "protected " } else { "" };
    if null_params {
        let _ = writeln!(
            methods,
            "  {visibility}{name}() {{\n    return this.call({wire:?}, null);\n  }}\n"
        );
    } else if let Some(default) = default_param_expr(wire) {
        let _ = writeln!(
            methods,
            "  {visibility}{name}(request: GatewayRpcMethodMap[{wire:?}][\"params\"] = {default}) {{\n    return this.call({wire:?}, request);\n  }}\n"
        );
    } else {
        let _ = writeln!(
            methods,
            "  {visibility}{name}(request: GatewayRpcMethodMap[{wire:?}][\"params\"]) {{\n    return this.call({wire:?}, request);\n  }}\n"
        );
    }
}

macro_rules! collect_gateway_client_entries {
    ($(
        (
            $variant:ident,
            $wire:literal,
            $fn:ident,
            $req:ty,
            $resp:ty,
            [ $(#[$attr:meta])* ],
            $param_def:ident,
            $transfer:ident,
            $target:ident
        );
    )*) => {
        /// Index each JSON-RPC result by wire method, including alias and null results.
        #[derive(serde::Serialize, schemars::JsonSchema)]
        pub(super) struct GatewayRpcResults {
            $(
                #[serde(rename = $wire)]
                $fn: $resp,
            )*
        }

        /// Return all HTTP route bindings exported to the generated TypeScript SDK.
        pub fn http_route_specs() -> Vec<GatewayHttpRouteSpec> {
            let mut specs = Vec::new();
            $(
                if let Some((verb, path, mode, scope)) = http_route_spec($wire, stringify!($target)) {
                    specs.push(GatewayHttpRouteSpec {
                        wire: $wire,
                        verb,
                        path,
                        mode,
                        scope,
                    });
                }
            )*
            specs
        }

        pub fn generate_typescript() -> String {
            let mut entries = String::new();
            let mut methods = String::new();
            let mut http_routes = String::new();
            let mut groups: BTreeMap<_, _> = RPC_GROUPS
                .iter()
                .map(|&prefix| (prefix, String::new()))
                .collect();
            let mut http_groups: BTreeMap<_, _> = RPC_GROUPS
                .iter()
                .map(|&prefix| (prefix, String::new()))
                .collect();
            $(
                {
                    let result_ts = ts_type_name::<$resp>();
                    let _ = writeln!(
                        entries,
                        "  {:?}: {result_ts};",
                        $wire
                    );
                    // Trajectory reads share the file lane but carry typed results.
                    let transport_only = ($wire.starts_with("file/") && stringify!($transfer) == "file") || matches!(
                        $wire,
                        "initialize" | "desktop/streamOpen" | "desktop/streamSend"
                            | "desktop/streamClose" | "desktop/computerIdentity" | "desktop/computerEnroll"
                    );
                    write_client_method(&mut methods, $wire, stringify!($fn), stringify!($param_def) == "null", transport_only);
                    let has_http = http_route_spec($wire, stringify!($target)).is_some();
                    if let Some((prefix, method)) = $wire.rsplit_once('/') {
                        if let Some(group) = groups.get_mut(prefix) {
                            write_group_method(group, $wire, method, stringify!($param_def) == "null");
                        }
                        if has_http {
                            if let Some(http_group) = http_groups.get_mut(prefix) {
                                write_group_method(http_group, $wire, method, stringify!($param_def) == "null");
                            }
                        }
                    }
                }
            )*
            for spec in http_route_specs() {
                if spec.scope == "none" {
                    let _ = writeln!(
                        http_routes,
                        "  {:?}: [{:?}, {:?}, {:?}],",
                        spec.wire, spec.verb, spec.path, spec.mode
                    );
                } else {
                    let _ = writeln!(
                        http_routes,
                        "  {:?}: [{:?}, {:?}, {:?}, {:?}],",
                        spec.wire, spec.verb, spec.path, spec.mode, spec.scope
                    );
                }
            }

            let mut out = String::from(
                "// This file is generated by talos-app-protocol. Do not edit.\n\nimport type * as AppProtocol from \"./app-protocol\";\n\n",
            );
            out.push_str(
                "export interface GatewayRpcTransport {\n  request<T>(method: AppProtocol.ClientMethod, params: unknown): Promise<T>;\n}\n\n",
            );
            out.push_str("interface GatewayRpcResults {\n");
            out.push_str(&entries);
            out.push_str("}\n\n");
            out.push_str(
                "export type GatewayRpcMethodMap = {\n  [M in keyof GatewayRpcResults]: {\n    params: Extract<AppProtocol.ClientRequestParams, { method: M }>[\"params\"];\n    result: GatewayRpcResults[M];\n  };\n};\n\n",
            );
            out.push_str("export type GatewayRpcMethod = keyof GatewayRpcMethodMap;\n\n");
            out.push_str(
                "type OptionalNullableKeys<T> = {\n  [K in keyof T as null extends T[K] ? K : never]?: T[K];\n} & {\n  [K in keyof T as null extends T[K] ? never : K]: T[K];\n};\n\nexport type GatewayRpcParams<M extends GatewayRpcMethod> =\n  GatewayRpcMethodMap[M][\"params\"] extends object\n    ? OptionalNullableKeys<GatewayRpcMethodMap[M][\"params\"]>\n    : GatewayRpcMethodMap[M][\"params\"];\n\nexport function invokeGatewayRpc<M extends GatewayRpcMethod>(\n  transport: GatewayRpcTransport,\n  method: M,\n  params: GatewayRpcParams<M>,\n): Promise<GatewayRpcMethodMap[M][\"result\"]> {\n  return transport.request<GatewayRpcMethodMap[M][\"result\"]>(method, params);\n}\n",
            );
            out.push_str(
                "\nexport type GatewayRpcCall = <M extends GatewayRpcMethod>(\n  method: M,\n  params: GatewayRpcParams<M>,\n) => Promise<GatewayRpcMethodMap[M][\"result\"]>;\n",
            );
            out.push_str("\ntype GatewayGroupCall<P extends string> = <M extends Extract<GatewayRpcMethod, `${P}/${string}`>>(\n  method: M,\n  params: GatewayRpcMethodMap[M][\"params\"],\n) => Promise<GatewayRpcMethodMap[M][\"result\"]>;\n");
            out.push_str("\ntype GatewayHttpGroupCall<P extends string> = <M extends Extract<GatewayHttpMethod, `${P}/${string}`>>(\n  method: M,\n  params: GatewayRpcMethodMap[M][\"params\"],\n) => Promise<GatewayRpcMethodMap[M][\"result\"]>;\n");
            out.push_str("\ntype GatewayHttpRoute = readonly [\n  verb: \"GET\" | \"POST\" | \"PUT\" | \"PATCH\" | \"DELETE\",\n  path: string,\n  mode: \"none\" | \"query\" | \"queryRest\" | \"json\" | \"jsonRest\" | \"emptyObj\",\n  scope?: \"none\" | \"computer\" | \"root\",\n];\n\nexport const GATEWAY_HTTP_ROUTES = {\n");
            out.push_str(&http_routes);
            out.push_str("} as const satisfies Partial<Record<GatewayRpcMethod, GatewayHttpRoute>>;\n\nexport type GatewayHttpMethod = keyof typeof GATEWAY_HTTP_ROUTES;\n");
            out.push_str("\nexport abstract class GeneratedGatewayClient {\n  protected abstract readonly call: GatewayRpcCall;\n\n");
            out.push_str(methods.trim_end());
            out.push_str("\n}\n");
            for (prefix, methods) in groups {
                let name: String = prefix.split('/').map(upper_initial).collect();
                assert!(!methods.is_empty(), "empty gateway RPC group {name}");
                let _ = writeln!(
                    out,
                    "\nexport function create{name}Rpc(call: GatewayGroupCall<{prefix:?}>) {{\n  return {{\n{methods}  }};\n}}"
                );
                if let Some(http_methods) = http_groups.get(prefix) {
                    if !http_methods.is_empty() && http_methods != &methods {
                        let _ = writeln!(
                            out,
                            "\nexport function create{name}HttpRpc(call: GatewayHttpGroupCall<{prefix:?}>) {{\n  return {{\n{http_methods}  }};\n}}"
                        );
                    }
                }
            }
            out
        }
    };
}

gateway_api_manifest!(collect_gateway_client_entries);
