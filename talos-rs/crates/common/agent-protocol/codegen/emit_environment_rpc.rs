use prost_types::FieldDescriptorProto;
use std::{error::Error, fmt::Write};

use crate::{
    codegen::specs::{ONEOF_SPECS, STRUCT_SPECS},
    short_type, to_snake_name, CodegenCtx,
};

fn canonical_type(pb: &str) -> Option<&'static str> {
    STRUCT_SPECS
        .iter()
        .find(|spec| spec.pb_msg == pb)
        .map(|spec| spec.domain_ty)
        .or_else(|| {
            ONEOF_SPECS
                .iter()
                .find(|spec| spec.pb_msg == pb)
                .map(|spec| spec.domain_ty)
        })
}

fn payload_type(ctx: &CodegenCtx, pb: &str) -> Result<String, Box<dyn Error>> {
    match pb {
        "Empty" => Ok("()".into()),
        "ModelListParams" => Ok("Option<String>".into()),
        "ProjectDirectoryParams" | "ValidatedDirectory" => Ok("std::path::PathBuf".into()),
        "WorkspaceDocListParams" => Ok("talos_types::WorkspaceDocListRequest".into()),
        "BrowserParams" => Ok("talos_types::BrowserRequest".into()),
        "McpAuthenticationStartCommand" => {
            Ok("agent_protocol::McpAuthenticationStartParams".into())
        }
        "McpAuthenticationCallbackParams" => {
            Ok("agent_protocol::McpAuthenticationCallbackParams".into())
        }
        _ if ctx.public_messages.contains(pb) => Ok(format!("agent_pb::{pb}")),
        _ => canonical_type(pb)
            .map(|ty| ty.replace("crate::", "agent_protocol::"))
            .ok_or_else(|| format!("missing canonical type for {pb}").into()),
    }
}

/// Bind canonical payload codecs directly in the existing RPC expansion.
fn payload_codecs(
    ctx: &CodegenCtx,
    name: &str,
    suffix: &str,
    pb: &str,
    domain: &str,
    success: &str,
) -> [String; 2] {
    let public_path = |ty: &str| {
        ty.strip_prefix("agent_protocol::")
            .or_else(|| ty.strip_prefix("crate::"))
            .map_or_else(|| ty.to_owned(), |name| format!("$crate::{name}"))
    };
    if pb == "Empty" && domain == "()" {
        return [
            "(|_: ()| -> talos_error::TalosResult<agent_pb::Empty> { Ok(agent_pb::Empty {}) })".into(),
            if suffix == "params" {
                "(|value: Option<agent_pb::Empty>| value.map(|_| ()).ok_or_else($crate::environment_pb::invalid))"
            } else {
                "(|_: agent_pb::Empty| -> talos_error::TalosResult<()> { Ok(()) })"
            }.into(),
        ];
    }
    if pb == "ProjectDirectoryParams" {
        return [
            "$crate::environment_pb::encode_directory".into(),
            "$crate::environment_pb::directory".into(),
        ];
    }
    if pb == "ValidatedDirectory" {
        return [
            "$crate::environment_pb::encode_validated".into(),
            "$crate::environment_pb::decode_validated".into(),
        ];
    }
    let domain = public_path(domain);
    // A structurally different request (e.g. BrowserRequest) owns its projection.
    let canonical = canonical_type(pb)
        .zip(ctx.codec_meta.get(pb))
        .filter(|(ty, _)| !success.is_empty() || domain == public_path(ty));
    let input = if suffix == "params" {
        format!("Option<agent_pb::{pb}>")
    } else {
        format!("agent_pb::{pb}")
    };
    let arg = if suffix == "params" {
        "value.ok_or_else($crate::environment_pb::invalid)?"
    } else {
        "value"
    };
    std::array::from_fn(|index| {
        if pb == "SessionActivityResult" && index == 0 {
            return "$crate::environment_pb::encode_session_activity_result".into();
        }
        let prefix = if index == 0 { "encode" } else { "decode" };
        if ctx.public_messages.contains(pb) {
            return if index == 0 {
                format!("(|value: {domain}| -> talos_error::TalosResult<agent_pb::{pb}> {{ Ok(value) }})")
            } else {
                let body = if suffix == "params" {
                    "value.ok_or_else($crate::environment_pb::invalid)"
                } else {
                    "Ok(value)"
                };
                format!("(|value: {input}| -> talos_error::TalosResult<{domain}> {{ {body} }})")
            };
        }
        let Some((domain_type, codec)) = canonical else {
            return format!("$crate::environment_pb::{prefix}_{name}_{suffix}");
        };
        let wrapped = domain != public_path(domain_type);
        let body = if index == 0 {
            let source = if wrapped {
                format!("value.{success}")
            } else {
                "value".into()
            };
            let call = format!("$crate::generated_pb_codecs::{}({source})", codec.enc_fn);
            if codec.enc_fallible {
                call
            } else {
                format!("Ok({call})")
            }
        } else {
            let argument = if codec.dec_takes_option {
                format!("Some({arg})")
            } else {
                arg.into()
            };
            let call = format!("$crate::generated_pb_codecs::{}({argument})", codec.dec_fn);
            if wrapped {
                let decode_try = if codec.dec_fallible { "?" } else { "" };
                format!("Ok({domain} {{ {success}: {call}{decode_try} }})")
            } else if codec.dec_fallible {
                call
            } else {
                format!("Ok({call})")
            }
        };
        if index == 0 {
            format!("(|value: {domain}| -> talos_error::TalosResult<agent_pb::{pb}> {{ {body} }})")
        } else {
            format!("(|value: {input}| -> talos_error::TalosResult<{domain}> {{ {body} }})")
        }
    })
}

pub(super) fn variants<'a>(
    ctx: &'a CodegenCtx,
    message: &str,
    oneof: &str,
) -> Result<Vec<&'a FieldDescriptorProto>, Box<dyn Error>> {
    let desc = ctx
        .messages
        .get(message)
        .ok_or_else(|| format!("missing {message}"))?;
    let index = desc
        .oneof_decl
        .iter()
        .position(|decl| decl.name() == oneof)
        .ok_or_else(|| format!("missing {message}.{oneof}"))? as i32;
    Ok(desc
        .field
        .iter()
        .filter(|f| f.oneof_index == Some(index))
        .collect())
}

fn submit_reply<'a>(
    ctx: &'a CodegenCtx,
    reply: &str,
    operation: &str,
) -> Result<&'a FieldDescriptorProto, Box<dyn Error>> {
    variants(ctx, reply, "reply")?
        .into_iter()
        .find(|field| field.name() == operation)
        .ok_or_else(|| format!("missing {reply}.{operation}").into())
}

/// Bind the two-level ingress methods once for both direct and reverse transports.
/// The Rust method belongs to WorkerEnvironment; prost owns message/variant names and boxing.
pub fn emit_submit_routes(ctx: &CodegenCtx) -> Result<String, Box<dyn Error>> {
    let mut out = String::from("#[macro_export] macro_rules! for_each_submit_rpc { ($cb:ident $(, $args:ident)*) => { $cb!{ ($($args),*) ");
    for domain in variants(ctx, "TalosRequest", "payload")? {
        let group = domain.name();
        let reply = variants(ctx, "TalosResponse", "result")?
            .into_iter()
            .find(|f| f.name() == group)
            .ok_or_else(|| format!("missing submit reply {group}"))?;
        let command_msg = short_type(domain.type_name());
        let reply_msg = short_type(reply.type_name());
        write!(
            out,
            "({}, {command_msg}, {}, {reply_msg}, {}) [",
            crate::to_pascal_ident(group),
            to_snake_name(command_msg),
            to_snake_name(reply_msg)
        )?;
        for cmd in variants(ctx, command_msg, "command")? {
            // Browser's operation is named for its snapshot result. Skills name both sides alike.
            let (method, reply_field) = match (group, cmd.name()) {
                ("browser", "execute") => ("browser".to_owned(), "snapshot"),
                ("skill", "read") => ("read_skill".to_owned(), "read"),
                ("skill", operation) => (format!("{operation}_skills"), operation),
                (_, operation) => (operation.to_owned(), operation),
            };
            let result = submit_reply(ctx, reply_msg, reply_field)?;
            let boxed = if ctx
                .boxed_paths
                .contains(&format!(".talos.agent.v1.{reply_msg}.reply.{reply_field}"))
                || ctx
                    .boxed_paths
                    .contains(&format!(".talos.agent.v1.{reply_msg}.reply"))
            {
                "boxed"
            } else {
                "unboxed"
            };
            let request_pb = short_type(cmd.type_name());
            let result_pb = short_type(result.type_name());
            let params = match method.as_str() {
                "reload_config" => "talos_types::ConfigReloadRequest".into(),
                _ => payload_type(ctx, request_pb)?,
            };
            // Northbound responses that wrap the wire document in a named field.
            let (response, field) = match method.as_str() {
                "read_skill" => ("talos_types::SkillsReadResponse".into(), "document"),
                "read_memory_file" => ("talos_types::MemoryFileReadResponse".into(), "file"),
                "write_memory_file" => ("talos_types::MemoryFileWriteResponse".into(), "file"),
                "get_memory" => ("talos_types::MemoryGetResponse".into(), "memory"),
                "read_workspace_doc" => ("talos_types::WorkspaceDocReadResponse".into(), "doc"),
                "write_workspace_doc" => ("talos_types::WorkspaceDocWriteResponse".into(), "doc"),
                _ => (payload_type(ctx, result_pb)?, ""),
            };
            let [ep, dp] = payload_codecs(ctx, &method, "params", request_pb, &params, "");
            let [er, dr] = payload_codecs(ctx, &method, "result", result_pb, &response, field);
            let reserve = match method.as_str() {
                "update_config" => {
                    format!("|params: &{params}| params.value.requires_runtime_reload()")
                }
                "delete_config" | "reload_config" => format!("|_: &{params}| true"),
                _ => format!("|_: &{params}| false"),
            };
            let params = if params == "()" { "" } else { &params };
            let command_box = if ctx
                .boxed_paths
                .contains(&format!(".talos.agent.v1.{command_msg}.command"))
            {
                "boxed"
            } else {
                "unboxed"
            };
            writeln!(
                out,
                "({method}, {params}, {response}, {}, {}, {ep}, {dp}, {er}, {dr}, {boxed}, {command_box}, ({reserve}))",
                crate::to_pascal_ident(cmd.name()),
                crate::to_pascal_ident(reply_field),
            )?;
        }
        out.push(']');
    }
    out.push_str("} }; }");
    Ok(out)
}
