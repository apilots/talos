use prost_types::field_descriptor_proto::Type;
use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::codegen::emit_fields::{gen_decode_field, gen_encode_field};
use crate::codegen::emit_structs::message_fields;
use crate::codegen::specs::{FieldRule, OneofSpec, VariantShape, ONEOF_FIELD_SPECS, ONEOF_SPECS};
use crate::{escape_rust_ident, short_type, to_pascal_ident, to_snake_name, CodegenCtx};

pub fn emit_oneof_codecs(
    out: &mut String,
    ctx: &CodegenCtx,
) -> Result<(), Box<dyn std::error::Error>> {
    for (spec, field_only) in ONEOF_SPECS
        .iter()
        .map(|s| (s, false))
        .chain(ONEOF_FIELD_SPECS.iter().map(|s| (s, true)))
    {
        let msg = ctx
            .messages
            .get(spec.pb_msg)
            .ok_or_else(|| format!("missing proto msg {}", spec.pb_msg))?;
        let oneofs: Vec<_> = msg
            .oneof_decl
            .iter()
            .enumerate()
            .filter(|(index, _)| {
                msg.field.iter().any(|field| {
                    field.oneof_index == Some(*index as i32) && !field.proto3_optional()
                })
            })
            .collect();
        let [(oneof_idx, declaration)] = oneofs.as_slice() else {
            return Err(format!("expected exactly one oneof in {}", spec.pb_msg).into());
        };
        let oneof_idx = *oneof_idx as i32;
        let oneof_name = declaration.name();
        let oneof_mod = to_snake_name(spec.pb_msg);
        let oneof_enum = to_pascal_ident(oneof_name);
        let wire_ty = format!("pb::{oneof_mod}::{oneof_enum}");
        let dom_ty = spec.domain_ty;
        let pb_ty = if field_only {
            wire_ty.clone()
        } else {
            format!("pb::{}", spec.pb_msg)
        };
        let inv = spec.invalid_fn;

        let var_rules: BTreeMap<&str, VariantShape> = spec.variants.iter().copied().collect();
        let fields: Vec<_> = msg
            .field
            .iter()
            .filter(|f| f.oneof_index == Some(oneof_idx) && f.proto3_optional != Some(true))
            .collect();

        let enc_fn = if spec.enc_fallible {
            format!("encode_{}", spec.fn_stem)
        } else {
            format!("encode_{}_infallible", spec.fn_stem)
        };
        let dec_fn = if spec.dec_fallible {
            format!("decode_{}", spec.fn_stem)
        } else {
            format!("decode_{}_infallible", spec.fn_stem)
        };

        writeln!(out, "#[allow(dead_code)]")?;
        if spec.enc_fallible {
            writeln!(
                out,
                "pub fn {enc_fn}(value: {dom_ty}) -> TalosResult<{pb_ty}> {{"
            )?;
        } else {
            writeln!(out, "pub fn {enc_fn}(value: {dom_ty}) -> {pb_ty} {{")?;
        }
        writeln!(out, "    use {wire_ty} as Wire;")?;
        writeln!(out, "    type Dom = {dom_ty};")?;
        let mut encoded = String::from("match value {\n");
        for field in &fields {
            let shape = var_rules
                .get(field.name())
                .copied()
                .unwrap_or(VariantShape::Auto);
            let arm = emit_oneof_encode_arm(ctx, spec, oneof_name, field, shape)?;
            writeln!(encoded, "        {arm}")?;
        }
        encoded.push_str("    }");
        if !field_only {
            encoded = format!("{pb_ty} {{ {oneof_name}: Some({encoded}) }}");
        }
        if spec.enc_fallible {
            writeln!(out, "    Ok({encoded})")?;
        } else {
            writeln!(out, "    {encoded}")?;
        }
        writeln!(out, "}}")?;

        writeln!(out, "#[allow(dead_code)]")?;
        if spec.dec_fallible {
            writeln!(
                out,
                "pub fn {dec_fn}(value: {pb_ty}) -> TalosResult<{dom_ty}> {{"
            )?;
        } else {
            writeln!(out, "pub fn {dec_fn}(value: {pb_ty}) -> {dom_ty} {{")?;
        }
        writeln!(out, "    use {wire_ty} as Wire;")?;
        writeln!(out, "    type Dom = {dom_ty};")?;
        let match_head = if field_only {
            "match value {".to_owned()
        } else if spec.dec_fallible {
            format!("match value.{}.ok_or_else({inv})? {{", oneof_name)
        } else {
            format!(
                "match value.{}.expect(\"oneof field present\") {{",
                oneof_name
            )
        };
        writeln!(
            out,
            "    {}",
            if spec.post_decode.is_some() {
                format!("let decoded = {match_head}")
            } else {
                format!("{}{match_head}", if spec.dec_fallible { "Ok(" } else { "" })
            }
        )?;
        for field in &fields {
            let shape = var_rules
                .get(field.name())
                .copied()
                .unwrap_or(VariantShape::Auto);
            for line in emit_oneof_decode_arm(ctx, spec, oneof_name, field, shape)? {
                writeln!(out, "        {line}")?;
            }
        }
        if let Some(check) = spec.post_decode {
            writeln!(out, "    }};")?;
            writeln!(out, "    {check}(&decoded)?;")?;
            writeln!(out, "    Ok(decoded)")?;
        } else if spec.dec_fallible {
            writeln!(out, "    }})")?;
        } else {
            writeln!(out, "    }}")?;
        }
        writeln!(out, "}}")?;
    }
    Ok(())
}

fn is_variant_boxed(ctx: &CodegenCtx, pb_msg: &str, oneof_name: &str, field_name: &str) -> bool {
    let oneof_path = format!(".talos.agent.v1.{pb_msg}.{oneof_name}");
    let field_path = format!("{oneof_path}.{field_name}");
    ctx.boxed_paths.contains(&oneof_path) || ctx.boxed_paths.contains(&field_path)
}

fn emit_oneof_encode_arm(
    ctx: &CodegenCtx,
    spec: &OneofSpec,
    oneof_name: &str,
    field: &prost_types::FieldDescriptorProto,
    shape: VariantShape,
) -> Result<String, Box<dyn std::error::Error>> {
    let wire_var = to_pascal_ident(field.name());
    let boxed = is_variant_boxed(ctx, spec.pb_msg, oneof_name, field.name());
    let wrap_box = |expr: String| {
        if boxed {
            format!("Box::new({expr})")
        } else {
            expr
        }
    };
    let msg_name = short_type(field.type_name());
    let dom = "Dom";

    let resolved = resolve_variant_shape(ctx, msg_name, field, shape);
    Ok(match resolved {
        ResolvedVariant::Wrapped(variant, ty, field_name) => {
            let expr = encode_oneof_payload(
                ctx,
                field,
                field_name,
                spec.invalid_fn,
                spec.enc_fallible,
                false,
            )?;
            format!(
                "{dom}::{variant}({ty} {{ {field_name} }}) => Wire::{wire_var}({}),",
                wrap_box(expr)
            )
        }
        ResolvedVariant::Empty(ren) => {
            let dvar = ren.unwrap_or(wire_var.clone());
            format!("{dom}::{dvar} => Wire::{wire_var}(pb::Empty {{}}),")
        }
        ResolvedVariant::TrueOnly(ren) => {
            let dvar = ren.unwrap_or(wire_var.clone());
            format!("{dom}::{dvar} => Wire::{wire_var}(true),")
        }
        ResolvedVariant::Tuple => {
            let dvar = &wire_var;
            let inner = encode_oneof_payload(
                ctx,
                field,
                "v",
                spec.invalid_fn,
                spec.enc_fallible,
                matches!(shape, VariantShape::BoxedTuple),
            )?;
            format!("{dom}::{dvar}(v) => Wire::{wire_var}({}),", wrap_box(inner))
        }
        ResolvedVariant::Named {
            dom_var,
            field_name,
        } => {
            let inner = encode_oneof_payload(
                ctx,
                field,
                field_name,
                spec.invalid_fn,
                spec.enc_fallible,
                matches!(shape, VariantShape::BoxedNamed(_)),
            )?;
            format!(
                "{dom}::{dom_var} {{ {field_name} }} => Wire::{wire_var}({}),",
                wrap_box(inner)
            )
        }
        ResolvedVariant::Struct {
            dom_var,
            rules,
            payload_ty,
        } => {
            let sub = ctx
                .messages
                .get(msg_name)
                .ok_or_else(|| format!("missing submsg {msg_name}"))?;
            let rmap: BTreeMap<&str, FieldRule> = rules.iter().copied().collect();
            let mut pat_fields = Vec::new();
            let mut body_fields = Vec::new();
            let (fields, group) = message_fields(sub, &rmap, "", spec.invalid_fn)?;
            if let Some(group) = group {
                pat_fields.push(group.domain.to_owned());
                body_fields.push(format!("{}: {}", group.wire, group.encode));
            }
            for sf in fields {
                let sident = escape_rust_ident(&to_snake_name(sf.name()));
                let r = rmap.get(sf.name()).copied();
                let dom_f = match r {
                    Some(FieldRule::Rename(n)) => n.to_string(),
                    _ => sident.clone(),
                };
                if !matches!(r, Some(FieldRule::Skip)) {
                    pat_fields.push(dom_f);
                }
                let expr =
                    gen_encode_field(ctx, sub, sf, r, spec.invalid_fn, spec.enc_fallible, "")?;
                if expr == sident {
                    body_fields.push(sident);
                } else {
                    body_fields.push(format!("{sident}: {expr}"));
                }
            }
            let ctor = format!("pb::{msg_name} {{ {} }}", body_fields.join(", "));
            let pat = record_variant(dom, &dom_var, payload_ty, pat_fields);
            format!("{pat} => Wire::{wire_var}({}),", wrap_box(ctor))
        }
    })
}

fn emit_oneof_decode_arm(
    ctx: &CodegenCtx,
    spec: &OneofSpec,
    oneof_name: &str,
    field: &prost_types::FieldDescriptorProto,
    shape: VariantShape,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let wire_var = to_pascal_ident(field.name());
    let boxed = is_variant_boxed(ctx, spec.pb_msg, oneof_name, field.name());
    let msg_name = short_type(field.type_name());
    let dom = "Dom";
    let inv = spec.invalid_fn;

    let resolved = resolve_variant_shape(ctx, msg_name, field, shape);
    Ok(match resolved {
        ResolvedVariant::Wrapped(variant, ty, field_name) => {
            let var = if boxed { "*value" } else { "value" };
            let expr = decode_oneof_payload(ctx, field, var, inv, spec.dec_fallible)?;
            vec![format!(
                "Wire::{wire_var}(value) => {dom}::{variant}({ty} {{ {field_name}: {expr} }}),"
            )]
        }
        ResolvedVariant::Empty(ren) => {
            let dvar = ren.unwrap_or(wire_var.clone());
            vec![format!("Wire::{wire_var}(_) => {dom}::{dvar},")]
        }
        ResolvedVariant::TrueOnly(ren) => {
            let dvar = ren.unwrap_or(wire_var.clone());
            vec![
                format!("Wire::{wire_var}(true) => {dom}::{dvar},"),
                format!("Wire::{wire_var}(false) => return Err({inv}()),"),
            ]
        }
        ResolvedVariant::Tuple => {
            let dvar = &wire_var;
            let inner_var = if boxed { "*value" } else { "value" };
            let expr = decode_oneof_payload(ctx, field, inner_var, inv, spec.dec_fallible)?;
            let expr = if matches!(shape, VariantShape::BoxedTuple) {
                format!("Box::new({expr})")
            } else {
                expr
            };
            vec![format!("Wire::{wire_var}(value) => {dom}::{dvar}({expr}),")]
        }
        ResolvedVariant::Named {
            dom_var,
            field_name,
        } => {
            let inner_var = if boxed { "*value" } else { "value" };
            let expr = decode_oneof_payload(ctx, field, inner_var, inv, spec.dec_fallible)?;
            let expr = if matches!(shape, VariantShape::BoxedNamed(_)) {
                format!("Box::new({expr})")
            } else {
                expr
            };
            vec![format!(
                "Wire::{wire_var}(value) => {dom}::{dom_var} {{ {field_name}: {expr} }},"
            )]
        }
        ResolvedVariant::Struct {
            dom_var,
            rules,
            payload_ty,
        } => {
            let sub = ctx
                .messages
                .get(msg_name)
                .ok_or_else(|| format!("missing submsg {msg_name}"))?;
            let rmap: BTreeMap<&str, FieldRule> = rules.iter().copied().collect();
            let prefix = "value.";
            let mut body_fields = Vec::new();
            let (fields, group) = message_fields(sub, &rmap, "", inv)?;
            if let Some(group) = group {
                body_fields.push(format!("{}: {}", group.domain, group.decode));
            }
            for sf in fields {
                let r = rmap.get(sf.name()).copied();
                if matches!(r, Some(FieldRule::Skip)) {
                    continue;
                }
                let sident = escape_rust_ident(&to_snake_name(sf.name()));
                let dom_f = match r {
                    Some(FieldRule::Rename(n)) => n.to_string(),
                    _ => sident,
                };
                let expr = gen_decode_field(ctx, sub, sf, r, inv, spec.dec_fallible, prefix)?;
                if expr == dom_f {
                    body_fields.push(dom_f);
                } else {
                    body_fields.push(format!("{dom_f}: {expr}"));
                }
            }
            let payload = if body_fields.is_empty() { "_" } else { "value" };
            let value = record_variant(dom, &dom_var, payload_ty, body_fields);
            vec![format!("Wire::{wire_var}({payload}) => {value},")]
        }
    })
}

fn record_variant(
    domain: &str,
    variant: &str,
    payload_ty: Option<&str>,
    fields: Vec<String>,
) -> String {
    let fields = fields.join(", ");
    match payload_ty {
        Some(ty) => format!("{domain}::{variant}({ty} {{ {fields} }})"),
        None => format!("{domain}::{variant} {{ {fields} }}"),
    }
}

enum ResolvedVariant<'a> {
    Wrapped(&'a str, &'a str, &'a str),
    Empty(Option<String>),
    TrueOnly(Option<String>),
    Tuple,
    Named {
        dom_var: String,
        field_name: &'a str,
    },
    Struct {
        payload_ty: Option<&'a str>,
        dom_var: String,
        rules: &'a [(&'a str, FieldRule)],
    },
}

fn resolve_variant_shape<'a>(
    ctx: &CodegenCtx,
    msg_name: &str,
    field: &prost_types::FieldDescriptorProto,
    shape: VariantShape,
) -> ResolvedVariant<'a> {
    let wire_var = to_pascal_ident(field.name());
    match shape {
        VariantShape::Wrapped(v, ty, field) => ResolvedVariant::Wrapped(v, ty, field),
        VariantShape::Record(ty) => ResolvedVariant::Struct {
            dom_var: wire_var,
            payload_ty: Some(ty),
            rules: &[],
        },
        VariantShape::TrueOnly => ResolvedVariant::TrueOnly(None),
        VariantShape::BoxedTuple => ResolvedVariant::Tuple,
        VariantShape::Named(fnm) | VariantShape::BoxedNamed(fnm) => ResolvedVariant::Named {
            dom_var: wire_var,
            field_name: fnm,
        },
        VariantShape::RenamedNamed(dvar, fnm) => ResolvedVariant::Named {
            dom_var: dvar.to_string(),
            field_name: fnm,
        },
        VariantShape::Struct { rename, rules } => ResolvedVariant::Struct {
            payload_ty: None,
            dom_var: rename.map(str::to_string).unwrap_or(wire_var),
            rules,
        },
        VariantShape::Auto => {
            if field.r#type() == Type::Message {
                if msg_name == "Empty" {
                    ResolvedVariant::Empty(None)
                } else if ctx.codec_meta.contains_key(msg_name)
                    || ctx.public_messages.contains(msg_name)
                {
                    ResolvedVariant::Tuple
                } else {
                    ResolvedVariant::Struct {
                        payload_ty: None,
                        dom_var: wire_var,
                        rules: &[],
                    }
                }
            } else {
                ResolvedVariant::Tuple
            }
        }
    }
}

fn encode_oneof_payload(
    ctx: &CodegenCtx,
    field: &prost_types::FieldDescriptorProto,
    var: &str,
    _inv: &str,
    outer_fallible: bool,
    is_boxed: bool,
) -> Result<String, Box<dyn std::error::Error>> {
    if field.r#type() == Type::Enum {
        let stem = to_snake_name(short_type(field.type_name()));
        return Ok(format!("encode_{stem}({var})"));
    }
    if field.r#type() == Type::Message {
        let mname = short_type(field.type_name());
        if let Some(meta) = ctx.codec_meta.get(mname) {
            let q = if outer_fallible && meta.enc_fallible {
                "?"
            } else {
                ""
            };
            let arg = if is_boxed {
                format!("*{var}")
            } else {
                var.to_string()
            };
            return Ok(format!("{}({arg}){q}", meta.enc_fn));
        }
    }
    Ok(var.to_string())
}

fn decode_oneof_payload(
    ctx: &CodegenCtx,
    field: &prost_types::FieldDescriptorProto,
    var: &str,
    inv: &str,
    outer_fallible: bool,
) -> Result<String, Box<dyn std::error::Error>> {
    if field.r#type() == Type::Enum {
        let stem = to_snake_name(short_type(field.type_name()));
        return Ok(format!("decode_{stem}({var}, {inv})?"));
    }
    if field.r#type() == Type::Message {
        let mname = short_type(field.type_name());
        if let Some(meta) = ctx.codec_meta.get(mname) {
            let q = if outer_fallible && meta.dec_fallible {
                "?"
            } else {
                ""
            };
            let arg = if meta.dec_takes_option {
                format!("Some({var})")
            } else {
                var.to_string()
            };
            return Ok(format!("{}({arg}){q}", meta.dec_fn));
        }
    }
    Ok(var.to_string())
}
