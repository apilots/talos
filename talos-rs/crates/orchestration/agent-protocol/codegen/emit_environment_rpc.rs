use std::{collections::BTreeMap, error::Error, fmt::Write};

use prost_types::{DescriptorProto, FieldDescriptorProto};

use super::rpc_routes_specs::{EnvFlavor, ResolvedRpc, ENV_RPCS};

use crate::{
    codegen::specs::{ONEOF_SPECS, STRUCT_SPECS},
    short_type, to_snake_name, CodegenCtx,
};

fn message_field_type<'a>(
    messages: &'a BTreeMap<String, DescriptorProto>,
    message: &str,
    field: &str,
) -> Result<&'a str, Box<dyn Error>> {
    messages
        .get(message)
        .and_then(|descriptor| descriptor.field.iter().find(|f| f.name() == field))
        .map(|f| short_type(f.type_name()))
        .ok_or_else(|| format!("missing {message}.{field}").into())
}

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
    overrides: (&str, &str),
) -> [String; 2] {
    let public_path = |ty: &str| {
        ty.strip_prefix("agent_protocol::")
            .or_else(|| ty.strip_prefix("crate::"))
            .map_or_else(|| ty.to_owned(), |name| format!("$crate::{name}"))
    };
    if suffix == "result" && pb == "Empty" {
        return [
            "(|_: ()| -> talos_error::TalosResult<agent_pb::Empty> { Ok(agent_pb::Empty {}) })"
                .into(),
            "(|_: agent_pb::Empty| -> talos_error::TalosResult<()> { Ok(()) })".into(),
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
        let override_name = if index == 0 { overrides.0 } else { overrides.1 };
        let prefix = if index == 0 { "encode" } else { "decode" };
        if ctx.public_messages.contains(pb) && override_name.is_empty() {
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
        if !override_name.is_empty() || canonical.is_none() {
            let function = if override_name.is_empty() {
                format!("{prefix}_{name}_{suffix}")
            } else {
                override_name.to_owned()
            };
            return format!("$crate::environment_pb::{function}");
        }
        let (domain_type, codec) = canonical.unwrap();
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

pub(super) fn emit_standard_entry(
    standard_entries: &mut String,
    ctx: &CodegenCtx,
    r: &ResolvedRpc,
    flavor: EnvFlavor,
) -> Result<(), Box<dyn Error>> {
    let EnvFlavor::Standard {
        types,
        enc_params,
        dec_params,
        enc_result,
        dec_result,
        reserve,
    } = flavor
    else {
        return Ok(());
    };
    let method_snake = &r.method_ident;
    let mut results = variants(ctx, &r.resp_msg, "result")?;
    results.retain(|field| field.name() != "failure");
    let [success] = results.as_slice() else {
        return Err(format!("expected one success variant in {}.result", r.resp_msg).into());
    };
    let success_field = success.name();
    let params = message_field_type(&ctx.messages, &r.req_msg, "params")?;
    let response = short_type(success.type_name());
    let (params_ty, resp_ty) = match types {
        Some((params, response)) => (params.to_owned(), response.to_owned()),
        None => (payload_type(ctx, params)?, payload_type(ctx, response)?),
    };
    let success_variant = crate::to_pascal_ident(success_field);
    let resp_mod = crate::to_snake_name(&r.resp_msg);
    let is_boxed = ctx
        .boxed_paths
        .contains(&format!(".talos.agent.v1.{}.result", r.resp_msg));
    let [ep, dp] = payload_codecs(
        ctx,
        method_snake,
        "params",
        params,
        &params_ty,
        success_field,
        (enc_params, dec_params),
    );
    let [er, dr] = payload_codecs(
        ctx,
        method_snake,
        "result",
        response,
        &resp_ty,
        success_field,
        (enc_result, dec_result),
    );
    let reserve_expr = if reserve.is_empty() {
        format!("|_: &{params_ty}| false")
    } else {
        reserve.to_string()
    };
    let req_msg = &r.req_msg;
    let resp_msg = &r.resp_msg;
    let boxed_flag = if is_boxed { "boxed" } else { "unboxed" };
    writeln!(
        standard_entries,
        "        $cb!({method_snake}, {params_ty}, {resp_ty}, {req_msg}, {resp_msg}, {resp_mod}, {success_variant}, {ep}, {dp}, {er}, {dr}, {boxed_flag}, ({reserve_expr}));"
    )?;
    Ok(())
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
            let domain_type =
                |f: &prost_types::FieldDescriptorProto| -> Result<String, Box<dyn Error>> {
                    let pb = short_type(f.type_name());
                    match pb {
                        "BrowserParams" => Ok("talos_types::BrowserRequest".into()),
                        "SkillDocument" => Ok("talos_types::SkillsReadResponse".into()),
                        _ => payload_type(ctx, pb),
                    }
                };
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
            let policy = ENV_RPCS
                .iter()
                .find(|spec| to_snake_name(spec.proto_method) == method);
            let (types, encode_params, decode_params, encode_result, decode_result) =
                match policy.map(|policy| policy.flavor) {
                    Some(EnvFlavor::Standard {
                        types,
                        enc_params,
                        dec_params,
                        enc_result,
                        dec_result,
                        ..
                    }) => (types, enc_params, dec_params, enc_result, dec_result),
                    _ => (None, "", "", "", ""),
                };
            let params = match types {
                Some((params, _)) => params.to_owned(),
                None => domain_type(cmd)?,
            };
            let response = match types {
                Some((_, result)) => result.to_owned(),
                None => domain_type(result)?,
            };
            let [ep, dp] = payload_codecs(
                ctx,
                &method,
                "params",
                short_type(cmd.type_name()),
                &params,
                "",
                (encode_params, decode_params),
            );
            let [er, dr] = payload_codecs(
                ctx,
                &method,
                "result",
                short_type(result.type_name()),
                &response,
                if result.type_name().ends_with(".SkillDocument") {
                    "document"
                } else {
                    ""
                },
                (encode_result, decode_result),
            );
            let codecs = [ep, dp, er, dr];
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
                "({method}, {params}, {response}, {}, {}, {}, {}, {}, {}, {boxed}, {command_box})",
                crate::to_pascal_ident(cmd.name()),
                crate::to_pascal_ident(reply_field),
                codecs[0],
                codecs[1],
                codecs[2],
                codecs[3]
            )?;
        }
        out.push(']');
    }
    out.push_str("} }; }");
    Ok(out)
}
