use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::codegen::emit_fields::{gen_decode_field, gen_encode_field};
use crate::codegen::specs::{enum_domain, FieldRule, ONEOF_FIELD_SPECS, STRUCT_SPECS};
use crate::{
    codec_fn_name, escape_rust_ident, short_type, to_pascal_ident, to_snake_name, to_upper_snake,
    CodegenCtx,
};

pub fn emit_enum_codecs(
    out: &mut String,
    ctx: &CodegenCtx,
) -> Result<(), Box<dyn std::error::Error>> {
    for (name, desc) in &ctx.enums {
        let pb_enum = name.as_str();
        let Some(domain_ty) = enum_domain(pb_enum) else {
            continue;
        };
        let fn_stem = to_snake_name(pb_enum);
        let zero_variant = match pb_enum {
            "ReasoningReplay" => Some("ProtocolDefault"),
            "AgentAuthenticationState"
            | "AgentBillingMode"
            | "AgentQuotaPoolState"
            | "ExternalPermissionOptionKind" => Some("Unknown"),
            _ => None,
        };
        let prefix = format!("{}_", to_upper_snake(pb_enum));
        let mut pairs = Vec::new();
        let mut zero_pb_ident = None;

        for val in &desc.value {
            let raw_name = val.name();
            let stripped = raw_name.strip_prefix(&prefix).unwrap_or(raw_name);
            let pb_variant = to_pascal_ident(stripped);
            if val.number() == 0 {
                zero_pb_ident = Some(pb_variant.clone());
                if let Some(domain_zero) = zero_variant {
                    pairs.push((domain_zero.to_string(), pb_variant));
                }
                continue;
            }
            let domain_variant = match (pb_enum, pb_variant.as_str()) {
                ("ReasoningEffort", "Xhigh") => "XHigh".to_owned(),
                _ => pb_variant.clone(),
            };
            pairs.push((domain_variant, pb_variant));
        }

        let pb_ty = format!("pb::{pb_enum}");
        writeln!(out, "pub fn encode_{fn_stem}(value: {domain_ty}) -> i32 {{")?;
        writeln!(out, "    match value {{")?;
        for (dom_var, pb_var) in &pairs {
            writeln!(
                out,
                "        {domain_ty}::{dom_var} => {pb_ty}::{pb_var} as i32,"
            )?;
        }
        writeln!(out, "    }}")?;
        writeln!(out, "}}")?;

        // Future account observations have no effect on permissions or execution.
        let allow_unknown = matches!(
            pb_enum,
            "AgentAuthenticationState" | "AgentBillingMode" | "AgentQuotaPoolState"
        );
        let invalid_arg = if allow_unknown { "_" } else { "invalid" };
        writeln!(
            out,
            "pub fn decode_{fn_stem}(value: i32, {invalid_arg}: impl FnOnce() -> TalosError) -> TalosResult<{domain_ty}> {{"
        )?;
        writeln!(out, "    match {pb_ty}::try_from(value) {{")?;
        for (dom_var, pb_var) in &pairs {
            writeln!(
                out,
                "        Ok({pb_ty}::{pb_var}) => Ok({domain_ty}::{dom_var}),"
            )?;
        }
        if allow_unknown {
            writeln!(out, "        Err(_) => Ok({domain_ty}::Unknown),")?;
        } else if zero_variant.is_none() {
            if let Some(zero_ident) = zero_pb_ident {
                writeln!(
                    out,
                    "        Ok({pb_ty}::{zero_ident}) | Err(_) => Err(invalid()),"
                )?;
            } else {
                writeln!(out, "        Err(_) => Err(invalid()),")?;
            }
        } else {
            writeln!(out, "        Err(_) => Err(invalid()),")?;
        }
        writeln!(out, "    }}")?;
        writeln!(out, "}}")?;
    }
    Ok(())
}

pub fn emit_connection_auth(
    out: &mut String,
    ctx: &CodegenCtx,
) -> Result<(), Box<dyn std::error::Error>> {
    let call_msg = ctx
        .messages
        .get("WorkerRpcCall")
        .ok_or("missing WorkerRpcCall in descriptor")?;
    let req_idx = call_msg
        .oneof_decl
        .iter()
        .position(|o| o.name() == "request")
        .ok_or("missing WorkerRpcCall.request oneof")? as i32;

    writeln!(
        out,
        "pub fn connection_auth(request: &pb::worker_rpc_call::Request) -> Option<&pb::NodeAuth> {{"
    )?;
    writeln!(out, "    use pb::worker_rpc_call::Request as Call;")?;
    writeln!(out, "    match request {{")?;
    for field in &call_msg.field {
        if field.oneof_index != Some(req_idx) || field.proto3_optional == Some(true) {
            continue;
        }
        let variant_ident = to_pascal_ident(field.name());
        let target_name = short_type(field.type_name());
        let target_desc = ctx
            .messages
            .get(target_name)
            .ok_or_else(|| format!("missing message {target_name}"))?;
        let has_auth = target_desc
            .field
            .iter()
            .any(|f| f.name() == "auth" && f.type_name().ends_with(".NodeAuth"));
        let has_header = target_desc
            .field
            .iter()
            .any(|f| f.name() == "header" && f.type_name().ends_with(".RequestHeader"));
        if has_auth {
            writeln!(
                out,
                "        Call::{variant_ident}(value) => value.auth.as_ref(),"
            )?;
        } else if has_header {
            writeln!(
                out,
                "        Call::{variant_ident}(value) => value.header.as_ref().and_then(|header| header.auth.as_ref()),"
            )?;
        } else {
            writeln!(out, "        Call::{variant_ident}(_) => None,")?;
        }
    }
    writeln!(out, "    }}")?;
    writeln!(out, "}}")?;
    Ok(())
}

pub(super) struct GroupField<'a> {
    pub wire: &'a str,
    pub domain: &'a str,
    pub encode: String,
    pub decode: String,
}
type MessageFields<'a> = (
    Vec<&'a prost_types::FieldDescriptorProto>,
    Option<GroupField<'a>>,
);

/// A real oneof occupies one prost field, while proto3 optional scalars stay ordinary fields.
pub(super) fn message_fields<'a>(
    msg: &'a prost_types::DescriptorProto,
    rules: &BTreeMap<&str, FieldRule>,
    encode_prefix: &str,
    invalid: &str,
) -> Result<MessageFields<'a>, Box<dyn std::error::Error>> {
    let mut fields = Vec::new();
    let mut group_index = None;
    for field in &msg.field {
        if let Some(index) = field.oneof_index.filter(|_| !field.proto3_optional()) {
            if group_index
                .replace(index)
                .is_some_and(|previous| previous != index)
            {
                return Err(format!("multiple oneofs in {}", msg.name()).into());
            }
        } else {
            fields.push(field);
        }
    }
    let Some(index) = group_index else {
        return Ok((fields, None));
    };
    let wire = msg.oneof_decl[index as usize].name();
    let domain = match rules.get(wire) {
        Some(FieldRule::Rename(name)) => *name,
        _ => wire,
    };
    let (encode, decode) = match rules.get(wire) {
        Some(FieldRule::Expr { enc, dec }) => (enc.to_string(), dec.to_string()),
        None | Some(FieldRule::Rename(_)) => {
            let codec = ONEOF_FIELD_SPECS
                .iter()
                .find(|oneof| oneof.pb_msg == msg.name())
                .ok_or_else(|| format!("missing oneof field codec for {}", msg.name()))?;
            let enc = codec_fn_name("encode", codec.fn_stem, codec.enc_fallible);
            let dec = codec_fn_name("decode", codec.fn_stem, codec.dec_fallible);
            let enc_try = if codec.enc_fallible { "?" } else { "" };
            let dec_try = if codec.dec_fallible { "?" } else { "" };
            (
                format!("Some({enc}({encode_prefix}{domain}){enc_try})"),
                format!("{dec}(value.{wire}.ok_or_else({invalid})?){dec_try}"),
            )
        }
        _ => return Err(format!("unsupported oneof field rule on {}.{wire}", msg.name()).into()),
    };
    Ok((
        fields,
        Some(GroupField {
            wire,
            domain,
            encode,
            decode,
        }),
    ))
}

pub(super) fn emit_codec_signature(
    out: &mut String,
    fn_name: &str,
    param: &str,
    input_ty: &str,
    return_ty: &str,
    fallible: bool,
) -> std::fmt::Result {
    writeln!(out, "#[allow(dead_code)]")?;
    if fallible {
        writeln!(
            out,
            "pub fn {fn_name}({param}: {input_ty}) -> TalosResult<{return_ty}> {{"
        )
    } else {
        writeln!(
            out,
            "pub fn {fn_name}({param}: {input_ty}) -> {return_ty} {{"
        )
    }
}

pub(super) fn emit_post_decode_footer(
    out: &mut String,
    post_decode: Option<&str>,
    dec_fallible: bool,
) -> std::fmt::Result {
    if let Some(check) = post_decode {
        writeln!(out, "    }};")?;
        writeln!(out, "    {check}(&decoded)?;")?;
        writeln!(out, "    Ok(decoded)")?;
    } else if dec_fallible {
        writeln!(out, "    }})")?;
    } else {
        writeln!(out, "    }}")?;
    }
    writeln!(out, "}}")
}

pub fn emit_struct_codecs(
    out: &mut String,
    ctx: &CodegenCtx,
) -> Result<(), Box<dyn std::error::Error>> {
    for spec in STRUCT_SPECS {
        let msg = ctx
            .messages
            .get(spec.pb_msg)
            .ok_or_else(|| format!("missing proto message {}", spec.pb_msg))?;
        let rules: BTreeMap<&str, FieldRule> = spec.rules.iter().copied().collect();
        let pb_ty = format!("pb::{}", spec.pb_msg);
        let fn_stem = spec.fn_stem();
        let enc_fn = codec_fn_name("encode", &fn_stem, spec.enc_fallible);
        let dec_fn = codec_fn_name("decode", &fn_stem, spec.dec_fallible);

        let (fields, group) = message_fields(msg, &rules, "value.", spec.invalid_fn)?;
        let enc_used = msg
            .field
            .iter()
            .any(|f| !matches!(rules.get(f.name()).copied(), Some(FieldRule::Skip)))
            || spec.pre_encode.is_some();
        let enc_param = if enc_used { "value" } else { "_value" };
        emit_codec_signature(
            out,
            &enc_fn,
            enc_param,
            spec.domain_ty,
            &pb_ty,
            spec.enc_fallible,
        )?;
        if let Some(check) = spec.pre_encode {
            writeln!(out, "    {check}(&value)?;")?;
        }
        writeln!(
            out,
            "    {}{pb_ty} {{",
            if spec.enc_fallible { "Ok(" } else { "" }
        )?;
        if let Some(group) = &group {
            writeln!(out, "        {}: {},", group.wire, group.encode)?;
        }
        for field in &fields {
            let ident = escape_rust_ident(&to_snake_name(field.name()));
            let rule = rules.get(field.name()).copied();
            let expr = gen_encode_field(
                ctx,
                msg,
                field,
                rule,
                spec.invalid_fn,
                spec.enc_fallible,
                "value.",
            )?;
            writeln!(out, "        {ident}: {expr},")?;
        }
        writeln!(out, "    }}{}", if spec.enc_fallible { ")" } else { "" })?;
        writeln!(out, "}}")?;

        let dec_used = msg
            .field
            .iter()
            .any(|f| !matches!(rules.get(f.name()).copied(), Some(FieldRule::Skip)))
            || spec.post_decode.is_some();
        let dec_param = if dec_used { "value" } else { "_value" };
        emit_codec_signature(
            out,
            &dec_fn,
            dec_param,
            &pb_ty,
            spec.domain_ty,
            spec.dec_fallible,
        )?;
        if spec.post_decode.is_some() {
            writeln!(out, "    let decoded = {} {{", spec.domain_ty)?;
        } else if spec.dec_fallible {
            writeln!(out, "    Ok({} {{", spec.domain_ty)?;
        } else {
            writeln!(out, "    {} {{", spec.domain_ty)?;
        }
        for &(ek, ev) in spec.extra_decode {
            writeln!(out, "        {ek}: {ev},")?;
        }
        if let Some(group) = &group {
            writeln!(out, "        {}: {},", group.domain, group.decode)?;
        }
        for field in &fields {
            let rule = rules.get(field.name()).copied();
            if matches!(rule, Some(FieldRule::Skip)) {
                continue;
            }
            let ident = escape_rust_ident(&to_snake_name(field.name()));
            let dom_field = match rule {
                Some(FieldRule::Rename(name)) => name.to_string(),
                _ => ident.clone(),
            };
            let expr = gen_decode_field(
                ctx,
                msg,
                field,
                rule,
                spec.invalid_fn,
                spec.dec_fallible,
                "value.",
            )?;
            writeln!(out, "        {dom_field}: {expr},")?;
        }
        emit_post_decode_footer(out, spec.post_decode, spec.dec_fallible)?;
    }
    Ok(())
}
