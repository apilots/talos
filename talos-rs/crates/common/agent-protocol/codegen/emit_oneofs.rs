use prost_types::{field_descriptor_proto::Type, FieldDescriptorProto};
use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::codegen::emit_fields::{gen_decode_field, gen_encode_field};
use crate::codegen::emit_structs::{emit_codec_signature, emit_post_decode_footer, message_fields};
use crate::codegen::specs::{FieldRule, OneofSpec, VariantShape, ONEOF_FIELD_SPECS, ONEOF_SPECS};
use crate::{
    codec_fn_name, escape_rust_ident, short_type, to_pascal_ident, to_snake_name, CodegenCtx,
};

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
                msg.field
                    .iter()
                    .any(|f| f.oneof_index == Some(*index as i32) && !f.proto3_optional())
            })
            .collect();
        let [(oneof_idx, declaration)] = oneofs.as_slice() else {
            return Err(format!("expected exactly one oneof in {}", spec.pb_msg).into());
        };
        let oneof_idx = *oneof_idx as i32;
        let oneof_name = declaration.name();
        let wire_ty = format!(
            "pb::{}::{}",
            to_snake_name(spec.pb_msg),
            to_pascal_ident(oneof_name)
        );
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

        let enc_fn = codec_fn_name("encode", spec.fn_stem, spec.enc_fallible);
        let dec_fn = codec_fn_name("decode", spec.fn_stem, spec.dec_fallible);

        emit_codec_signature(out, &enc_fn, "value", dom_ty, &pb_ty, spec.enc_fallible)?;
        writeln!(out, "    use {wire_ty} as Wire;\n    type Dom = {dom_ty};")?;
        let mut encoded = String::from("match value {\n");
        for field in &fields {
            let shape = var_rules
                .get(field.name())
                .copied()
                .unwrap_or(VariantShape::Auto);
            let arm = ArmCtx::new(ctx, spec, oneof_name, field, shape);
            writeln!(encoded, "        {}", arm.encode()?)?;
        }
        encoded.push_str("    }");
        if !field_only {
            encoded = format!("{pb_ty} {{ {oneof_name}: Some({encoded}) }}");
        }
        let body = if spec.enc_fallible {
            format!("Ok({encoded})")
        } else {
            encoded
        };
        writeln!(out, "    {body}\n}}")?;

        emit_codec_signature(out, &dec_fn, "value", &pb_ty, dom_ty, spec.dec_fallible)?;
        writeln!(out, "    use {wire_ty} as Wire;\n    type Dom = {dom_ty};")?;
        let match_head = if field_only {
            "match value {".to_owned()
        } else if spec.dec_fallible {
            format!("match value.{oneof_name}.ok_or_else({inv})? {{")
        } else {
            format!("match value.{oneof_name}.expect(\"oneof field present\") {{")
        };
        let header = if spec.post_decode.is_some() {
            format!("let decoded = {match_head}")
        } else if spec.dec_fallible {
            format!("Ok({match_head}")
        } else {
            match_head
        };
        writeln!(out, "    {header}")?;
        for field in &fields {
            let shape = var_rules
                .get(field.name())
                .copied()
                .unwrap_or(VariantShape::Auto);
            let arm = ArmCtx::new(ctx, spec, oneof_name, field, shape);
            for line in arm.decode()? {
                writeln!(out, "        {line}")?;
            }
        }
        emit_post_decode_footer(out, spec.post_decode, spec.dec_fallible)?;
    }
    Ok(())
}

struct ArmCtx<'a> {
    ctx: &'a CodegenCtx,
    spec: &'a OneofSpec,
    field: &'a FieldDescriptorProto,
    wire_var: String,
    msg_name: &'a str,
    boxed: bool,
    shape: VariantShape,
}

impl<'a> ArmCtx<'a> {
    fn new(
        ctx: &'a CodegenCtx,
        spec: &'a OneofSpec,
        oneof_name: &str,
        field: &'a FieldDescriptorProto,
        shape: VariantShape,
    ) -> Self {
        let oneof_path = format!(".talos.agent.v1.{}.{oneof_name}", spec.pb_msg);
        let boxed = ctx.boxed_paths.contains(&oneof_path)
            || ctx
                .boxed_paths
                .contains(&format!("{oneof_path}.{}", field.name()));
        Self {
            ctx,
            spec,
            field,
            wire_var: to_pascal_ident(field.name()),
            msg_name: short_type(field.type_name()),
            boxed,
            shape,
        }
    }

    fn resolved(&self) -> ResolvedVariant<'a> {
        let w = &self.wire_var;
        match self.shape {
            VariantShape::Wrapped(v, ty, field) => ResolvedVariant::Wrapped(v, ty, field),
            VariantShape::Record(ty) => ResolvedVariant::Struct {
                dom_var: w.clone(),
                payload_ty: Some(ty),
                rules: &[],
            },
            VariantShape::TrueOnly => ResolvedVariant::TrueOnly,
            VariantShape::BoxedTuple => ResolvedVariant::Tuple,
            VariantShape::Named(f) | VariantShape::BoxedNamed(f) => ResolvedVariant::Named {
                dom_var: w.clone(),
                field_name: f,
            },
            VariantShape::RenamedNamed(v, f) => ResolvedVariant::Named {
                dom_var: v.into(),
                field_name: f,
            },
            VariantShape::Struct { rename, rules } => ResolvedVariant::Struct {
                payload_ty: None,
                dom_var: rename.map(str::to_string).unwrap_or_else(|| w.clone()),
                rules,
            },
            VariantShape::Auto if self.field.r#type() != Type::Message => ResolvedVariant::Tuple,
            VariantShape::Auto if self.msg_name == "Empty" => ResolvedVariant::Empty,
            VariantShape::Auto
                if self.ctx.codec_meta.contains_key(self.msg_name)
                    || self.ctx.public_messages.contains(self.msg_name) =>
            {
                ResolvedVariant::Tuple
            }
            VariantShape::Auto => ResolvedVariant::Struct {
                payload_ty: None,
                dom_var: w.clone(),
                rules: &[],
            },
        }
    }

    fn payload(
        &self,
        var: &str,
        unbox_arg: bool,
        encode: bool,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let inv = self.spec.invalid_fn;
        if self.field.r#type() == Type::Enum {
            let stem = to_snake_name(short_type(self.field.type_name()));
            return Ok(if encode {
                format!("encode_{stem}({var})")
            } else {
                format!("decode_{stem}({var}, {inv})?")
            });
        }
        if self.field.r#type() == Type::Message {
            if let Some(meta) = self.ctx.codec_meta.get(self.msg_name) {
                let (fn_name, fallible) = if encode {
                    (&meta.enc_fn, meta.enc_fallible)
                } else {
                    (&meta.dec_fn, meta.dec_fallible)
                };
                let outer = if encode {
                    self.spec.enc_fallible
                } else {
                    self.spec.dec_fallible
                };
                let q = if outer && fallible { "?" } else { "" };
                let arg = if encode && unbox_arg {
                    format!("*{var}")
                } else if !encode && meta.dec_takes_option {
                    format!("Some({var})")
                } else {
                    var.to_string()
                };
                return Ok(format!("{fn_name}({arg}){q}"));
            }
        }
        Ok(var.to_string())
    }

    fn struct_fields(
        &self,
        rules: &[(&str, FieldRule)],
        encode: bool,
    ) -> Result<(Vec<String>, Vec<String>), Box<dyn std::error::Error>> {
        let sub = self
            .ctx
            .messages
            .get(self.msg_name)
            .ok_or_else(|| format!("missing submsg {}", self.msg_name))?;
        let rmap: BTreeMap<&str, FieldRule> = rules.iter().copied().collect();
        let prefix = if encode { "" } else { "value." };
        let (fields, group) = message_fields(sub, &rmap, "", self.spec.invalid_fn)?;
        let (mut pat_fields, mut out_fields) = (Vec::new(), Vec::new());
        if let Some(group) = group {
            if encode {
                pat_fields.push(group.domain.to_owned());
                out_fields.push(format!("{}: {}", group.wire, group.encode));
            } else {
                out_fields.push(format!("{}: {}", group.domain, group.decode));
            }
        }
        for sf in fields {
            let sident = escape_rust_ident(&to_snake_name(sf.name()));
            let r = rmap.get(sf.name()).copied();
            if !encode && matches!(r, Some(FieldRule::Skip)) {
                continue;
            }
            let dom_f = match r {
                Some(FieldRule::Rename(n)) => n.to_string(),
                _ => sident.clone(),
            };
            if encode {
                if !matches!(r, Some(FieldRule::Skip)) {
                    pat_fields.push(dom_f);
                }
                let expr = gen_encode_field(
                    self.ctx,
                    sub,
                    sf,
                    r,
                    self.spec.invalid_fn,
                    self.spec.enc_fallible,
                    prefix,
                )?;
                out_fields.push(if expr == sident {
                    sident
                } else {
                    format!("{sident}: {expr}")
                });
            } else {
                let expr = gen_decode_field(
                    self.ctx,
                    sub,
                    sf,
                    r,
                    self.spec.invalid_fn,
                    self.spec.dec_fallible,
                    prefix,
                )?;
                out_fields.push(if expr == dom_f {
                    dom_f
                } else {
                    format!("{dom_f}: {expr}")
                });
            }
        }
        Ok((pat_fields, out_fields))
    }

    fn encode(&self) -> Result<String, Box<dyn std::error::Error>> {
        let w = &self.wire_var;
        let wrap = |expr: String| {
            if self.boxed {
                format!("Box::new({expr})")
            } else {
                expr
            }
        };
        Ok(match self.resolved() {
            ResolvedVariant::Wrapped(v, ty, f) => format!(
                "Dom::{v}({ty} {{ {f} }}) => Wire::{w}({}),",
                wrap(self.payload(f, false, true)?)
            ),
            ResolvedVariant::Empty => format!("Dom::{w} => Wire::{w}(pb::Empty {{}}),"),
            ResolvedVariant::TrueOnly => format!("Dom::{w} => Wire::{w}(true),"),
            ResolvedVariant::Tuple => format!(
                "Dom::{w}(v) => Wire::{w}({}),",
                wrap(self.payload("v", matches!(self.shape, VariantShape::BoxedTuple), true)?)
            ),
            ResolvedVariant::Named {
                dom_var,
                field_name,
            } => format!(
                "Dom::{dom_var} {{ {field_name} }} => Wire::{w}({}),",
                wrap(self.payload(
                    field_name,
                    matches!(self.shape, VariantShape::BoxedNamed(_)),
                    true
                )?)
            ),
            ResolvedVariant::Struct {
                dom_var,
                rules,
                payload_ty,
            } => {
                let (pat_fields, body_fields) = self.struct_fields(rules, true)?;
                let ctor = format!("pb::{} {{ {} }}", self.msg_name, body_fields.join(", "));
                format!(
                    "{} => Wire::{w}({}),",
                    record_variant(&dom_var, payload_ty, pat_fields),
                    wrap(ctor)
                )
            }
        })
    }

    fn decode(&self) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let w = &self.wire_var;
        let var = if self.boxed { "*value" } else { "value" };
        let inv = self.spec.invalid_fn;
        let wrap = |expr: String, flag: bool| {
            if flag {
                format!("Box::new({expr})")
            } else {
                expr
            }
        };
        Ok(match self.resolved() {
            ResolvedVariant::Wrapped(v, ty, f) => vec![format!(
                "Wire::{w}(value) => Dom::{v}({ty} {{ {f}: {} }}),",
                self.payload(var, false, false)?
            )],
            ResolvedVariant::Empty => vec![format!("Wire::{w}(_) => Dom::{w},")],
            ResolvedVariant::TrueOnly => vec![
                format!("Wire::{w}(true) => Dom::{w},"),
                format!("Wire::{w}(false) => return Err({inv}()),"),
            ],
            ResolvedVariant::Tuple => vec![format!(
                "Wire::{w}(value) => Dom::{w}({}),",
                wrap(
                    self.payload(var, false, false)?,
                    matches!(self.shape, VariantShape::BoxedTuple)
                )
            )],
            ResolvedVariant::Named {
                dom_var,
                field_name,
            } => vec![format!(
                "Wire::{w}(value) => Dom::{dom_var} {{ {field_name}: {} }},",
                wrap(
                    self.payload(var, false, false)?,
                    matches!(self.shape, VariantShape::BoxedNamed(_))
                )
            )],
            ResolvedVariant::Struct {
                dom_var,
                rules,
                payload_ty,
            } => {
                let (_, body_fields) = self.struct_fields(rules, false)?;
                let payload = if body_fields.is_empty() { "_" } else { "value" };
                vec![format!(
                    "Wire::{w}({payload}) => {},",
                    record_variant(&dom_var, payload_ty, body_fields)
                )]
            }
        })
    }
}

fn record_variant(variant: &str, payload_ty: Option<&str>, fields: Vec<String>) -> String {
    let fields = fields.join(", ");
    match payload_ty {
        Some(ty) => format!("Dom::{variant}({ty} {{ {fields} }})"),
        None => format!("Dom::{variant} {{ {fields} }}"),
    }
}

enum ResolvedVariant<'a> {
    Wrapped(&'a str, &'a str, &'a str),
    Empty,
    TrueOnly,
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
