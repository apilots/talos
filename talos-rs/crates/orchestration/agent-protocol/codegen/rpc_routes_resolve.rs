use prost_types::{field_descriptor_proto::Type, FieldDescriptorProto, FileDescriptorSet};
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
};

use super::emit_environment_rpc::{emit_standard_entry, variants};
use super::rpc_routes_specs::{
    ResolvedRpc, StreamDir, TimeoutSpec, ENV_RPCS, HARNESS_RPCS, TALOS_RPCS,
};
use crate::{short_type, to_pascal_ident, to_snake_name, CodegenCtx};

/// SessionRequest is shared by several methods. Other messages may have a
/// different envelope field name, but a unique wire type.
fn envelope_field<'a>(
    fields: &[&'a FieldDescriptorProto],
    wire_type: &str,
    method: &str,
) -> Result<&'a str, Box<dyn Error>> {
    let candidates: Vec<_> = fields
        .iter()
        .filter(|field| field.r#type() == Type::Message && field.type_name() == wire_type)
        .map(|field| field.name())
        .collect();
    match candidates.as_slice() {
        [name] => Ok(name),
        _ => candidates
            .into_iter()
            .find(|name| *name == method)
            .ok_or_else(|| format!("no unique envelope field for {method} ({wire_type})").into()),
    }
}

pub fn resolve_all(
    fds: &FileDescriptorSet,
    ctx: &CodegenCtx,
) -> Result<(Vec<ResolvedRpc>, String), Box<dyn Error>> {
    let calls = variants(ctx, "WorkerRpcCall", "request")?;
    let replies = variants(ctx, "WorkerRpcResult", "response")?;
    let plugins = variants(ctx, "PluginCommand", "command")?;
    let mut seen_calls = BTreeSet::new();
    let mut resolved = Vec::new();
    let mut standard_entries = String::new();
    for (service, specs) in [
        ("AgentHarnessRpc", HARNESS_RPCS),
        ("WorkerEnvironmentRpc", ENV_RPCS),
        ("TalosServerService", TALOS_RPCS),
    ] {
        let descriptor = fds
            .file
            .iter()
            .filter(|f| f.package() == "talos.agent.v1")
            .flat_map(|f| &f.service)
            .find(|s| s.name() == service)
            .ok_or_else(|| format!("missing service {service}"))?;
        let mut methods: BTreeMap<_, _> = descriptor.method.iter().map(|m| (m.name(), m)).collect();
        for spec in specs {
            let method_snake = to_snake_name(spec.proto_method);
            if service == "WorkerEnvironmentRpc"
                && plugins.iter().any(|field| field.name() == method_snake)
            {
                continue;
            }
            let method = methods
                .remove(spec.proto_method)
                .ok_or_else(|| format!("unknown or duplicate {service}.{}", spec.proto_method))?;
            let stream = match (method.client_streaming(), method.server_streaming()) {
                (false, false) => StreamDir::Unary,
                (true, true) => StreamDir::BidiStreaming,
                (false, true) => StreamDir::ServerStreaming,
                (true, false) => {
                    return Err(format!("unsupported client-streaming RPC: {method_snake}").into())
                }
            };
            if !spec.mode.matches_stream(stream) {
                return Err(
                    format!("request mode does not match stream for {method_snake}").into(),
                );
            }
            let call = envelope_field(&calls, method.input_type(), &method_snake)?;
            let reply = envelope_field(&replies, method.output_type(), &method_snake)?;
            if !seen_calls.insert(call) {
                return Err(format!("duplicate WorkerRpcCall.request field: {call}").into());
            }
            let req_msg = short_type(method.input_type()).to_owned();
            let resp_msg = short_type(method.output_type()).to_owned();
            let (timeout_expr, timeout_ms_expr) = match spec.timeout {
                TimeoutSpec::Secs(s) => (
                    format!("|_: &agent_pb::{req_msg}| std::time::Duration::from_secs({s})"),
                    format!("{s}_000"),
                ),
                TimeoutSpec::Ms(ms) => (
                    format!("|_: &agent_pb::{req_msg}| std::time::Duration::from_millis({ms})"),
                    format!("{ms}"),
                ),
                TimeoutSpec::Expr(expr) => (
                    expr.to_string(),
                    format!("u64::try_from((({expr})(&request)).as_millis()).unwrap_or(u64::MAX)"),
                ),
            };
            let connect_handler = match stream {
                StreamDir::BidiStreaming if method.name() == "FormDreamMemory" => {
                    "serve_dream_memory".into()
                }
                StreamDir::BidiStreaming => format!("serve_{method_snake}"),
                _ => method_snake.clone(),
            };
            let r = ResolvedRpc {
                client_mod: format!("{}_client", to_snake_name(service)),
                client_ty: format!("{service}Client"),
                method_ident: method_snake,
                req_msg,
                resp_msg,
                call_variant: to_pascal_ident(call),
                reply_variant: to_pascal_ident(reply),
                stream,
                mode: spec.mode,
                timeout_expr,
                timeout_ms_expr,
                apply_timeout: service != "AgentHarnessRpc" && stream == StreamDir::Unary,
                connect_handler,
                capability: spec.capability,
            };
            emit_standard_entry(&mut standard_entries, ctx, &r, spec.flavor)?;
            resolved.push(r);
        }
        if !methods.is_empty() {
            return Err(format!("uncovered {service} methods: {:?}", methods.keys()).into());
        }
    }
    for field in calls {
        if !seen_calls.contains(field.name()) {
            return Err(format!("unmapped WorkerRpcCall.request field: {}", field.name()).into());
        }
    }
    Ok((resolved, standard_entries))
}
