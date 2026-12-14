use prost_types::{
    field_descriptor_proto::{Label, Type},
    DescriptorProto, FieldDescriptorProto,
};

use crate::codegen::specs::FieldRule;
use crate::{escape_rust_ident, find_map_entry, short_type, to_snake_name, CodegenCtx};

fn field_val(
    field: &FieldDescriptorProto,
    rule: Option<FieldRule>,
    encode: bool,
    prefix: &str,
) -> String {
    let ident = escape_rust_ident(&to_snake_name(field.name()));
    let dom_ident = match (encode, rule) {
        (true, Some(FieldRule::Rename(n))) => n.to_string(),
        _ => ident,
    };
    format!("{prefix}{dom_ident}")
}

fn map_field_expr(
    ctx: &CodegenCtx,
    parent: &DescriptorProto,
    field: &FieldDescriptorProto,
    val: &str,
    inv: &str,
    outer_fallible: bool,
    encode: bool,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let Some(entry) = find_map_entry(parent, short_type(field.type_name())) else {
        return Ok(None);
    };
    let vfield = entry
        .field
        .iter()
        .find(|f| f.name() == "value")
        .ok_or("missing map value")?;
    if vfield.r#type() != Type::Message {
        return Ok(Some(format!("{val}.into_iter().collect()")));
    }
    let vmname = short_type(vfield.type_name());
    let meta = ctx
        .codec_meta
        .get(vmname)
        .ok_or_else(|| format!("missing map value codec {vmname}"))?;
    let (fn_name, fallible, propagate) = if encode {
        (&meta.enc_fn, meta.enc_fallible, outer_fallible)
    } else {
        (&meta.dec_fn, meta.dec_fallible, true)
    };
    let _ = inv;
    Ok(Some(if propagate && fallible {
        format!(
            "{val}.into_iter().map(|(k, v)| Ok((k, {fn_name}(v)?))).collect::<TalosResult<_>>()?"
        )
    } else {
        format!("{val}.into_iter().map(|(k, v)| (k, {fn_name}(v))).collect()")
    }))
}

fn resolve_message_codec<'a>(
    ctx: &'a CodegenCtx,
    parent: &DescriptorProto,
    field: &FieldDescriptorProto,
    rule: Option<FieldRule>,
    encode: bool,
) -> Result<(&'a str, bool, bool, bool), Box<dyn std::error::Error>> {
    match rule {
        Some(FieldRule::Ext {
            enc,
            dec,
            enc_fallible,
            dec_fallible,
            dec_takes_option,
        }) => Ok((
            if encode { enc } else { dec },
            if encode { enc_fallible } else { dec_fallible },
            dec_takes_option,
            false,
        )),
        Some(FieldRule::OptExt {
            enc,
            dec,
            enc_fallible,
            dec_fallible,
            dec_takes_option,
        }) => Ok((
            if encode { enc } else { dec },
            if encode { enc_fallible } else { dec_fallible },
            dec_takes_option,
            true,
        )),
        _ => {
            let mname = short_type(field.type_name());
            let meta = ctx.codec_meta.get(mname).ok_or_else(|| {
                format!(
                    "missing message codec {mname} for {}.{}",
                    parent.name(),
                    field.name()
                )
            })?;
            Ok((
                if encode { &meta.enc_fn } else { &meta.dec_fn },
                if encode {
                    meta.enc_fallible
                } else {
                    meta.dec_fallible
                },
                meta.dec_takes_option,
                false,
            ))
        }
    }
}

pub fn gen_encode_field(
    ctx: &CodegenCtx,
    parent: &DescriptorProto,
    field: &FieldDescriptorProto,
    rule: Option<FieldRule>,
    inv: &str,
    outer_fallible: bool,
    prefix: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let val = field_val(field, rule, true, prefix);
    let is_rep = field.label() == Label::Repeated;
    let is_opt_scalar = field.proto3_optional == Some(true);

    match rule {
        Some(FieldRule::Skip) => return Ok("Default::default()".to_string()),
        Some(FieldRule::Expr { enc, .. }) => return Ok(enc.to_string()),
        Some(FieldRule::Newtype(_)) => return Ok(format!("{val}.0")),
        Some(FieldRule::OptNewtype(_)) => return Ok(format!("{val}.map(|v| v.0)")),
        Some(FieldRule::Path) => return Ok(format!("crate::environment_pb::path({val})?")),
        Some(FieldRule::OptPath) => {
            return Ok(format!(
                "{val}.map(crate::environment_pb::path).transpose()?"
            ))
        }
        Some(FieldRule::TryInto) => return Ok(format!("{val}.try_into().map_err(|_| {inv}())?")),
        Some(FieldRule::OptTryInto) if field.r#type() == Type::Uint32 => {
            return Ok(format!("{val}.map(u32::from)"))
        }
        Some(FieldRule::OptTryInto) => {
            return Ok(format!(
                "{val}.map(|v| v.try_into().map_err(|_| {inv}())).transpose()?"
            ))
        }
        Some(FieldRule::Bytes) => return Ok(format!("{val}.to_vec()")),
        _ => {}
    }

    if field.r#type() == Type::Enum {
        let stem = to_snake_name(short_type(field.type_name()));
        return Ok(if is_rep {
            format!("{val}.into_iter().map(encode_{stem}).collect()")
        } else if is_opt_scalar {
            format!("{val}.map(encode_{stem})")
        } else {
            format!("encode_{stem}({val})")
        });
    }

    if field.r#type() == Type::Message {
        if let Some(expr) = map_field_expr(ctx, parent, field, &val, inv, outer_fallible, true)? {
            return Ok(expr);
        }
        let mname = short_type(field.type_name());
        if ctx.public_messages.contains(mname) {
            return Ok(if is_rep || matches!(rule, Some(FieldRule::Opt)) {
                val
            } else {
                format!("Some({val})")
            });
        }
        if mname == "OptionalStringMap" {
            return Ok(format!(
                "{val}.map(|v| pb::OptionalStringMap {{ values: v.into_iter().collect() }})"
            ));
        }
        if mname == "MemoryKindFilter" {
            return Ok(format!("{val}.map(|vs| pb::MemoryKindFilter {{ values: vs.into_iter().map(encode_memory_kind).collect() }})"));
        }

        let (enc_fn, enc_fal, _, is_opt_rule) =
            resolve_message_codec(ctx, parent, field, rule, true)?;
        let cq = if outer_fallible && enc_fal { "?" } else { "" };
        if is_rep {
            return Ok(if outer_fallible && enc_fal {
                format!("{val}.into_iter().map({enc_fn}).collect::<TalosResult<Vec<_>>>()?")
            } else {
                format!("{val}.into_iter().map({enc_fn}).collect()")
            });
        }
        if is_opt_rule || matches!(rule, Some(FieldRule::Opt)) {
            return Ok(if outer_fallible && enc_fal {
                format!("{val}.map({enc_fn}).transpose()?")
            } else {
                format!("{val}.map({enc_fn})")
            });
        }
        let arg = if matches!(rule, Some(FieldRule::Boxed)) {
            format!("*{val}")
        } else {
            val
        };
        return Ok(format!("Some({enc_fn}({arg}){cq})"));
    }

    Ok(val)
}

pub fn gen_decode_field(
    ctx: &CodegenCtx,
    parent: &DescriptorProto,
    field: &FieldDescriptorProto,
    rule: Option<FieldRule>,
    inv: &str,
    outer_fallible: bool,
    prefix: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let val = field_val(field, rule, false, prefix);
    let is_rep = field.label() == Label::Repeated;
    let is_opt_scalar = field.proto3_optional == Some(true);

    match rule {
        Some(FieldRule::Expr { dec, .. }) => return Ok(dec.to_string()),
        Some(FieldRule::Newtype(ty)) => return Ok(format!("{ty}({val})")),
        Some(FieldRule::OptNewtype(ty)) => return Ok(format!("{val}.map({ty})")),
        Some(FieldRule::Path) | Some(FieldRule::Bytes) => return Ok(format!("{val}.into()")),
        Some(FieldRule::OptPath) => return Ok(format!("{val}.map(Into::into)")),
        Some(FieldRule::TryInto) => return Ok(format!("{val}.try_into().map_err(|_| {inv}())?")),
        Some(FieldRule::OptTryInto) => {
            return Ok(format!(
                "{val}.map(|v| v.try_into().map_err(|_| {inv}())).transpose()?"
            ))
        }
        Some(FieldRule::Checked(chk)) => return Ok(format!("{chk}({val})?")),
        _ => {}
    }

    if field.r#type() == Type::Enum {
        let stem = to_snake_name(short_type(field.type_name()));
        return Ok(if is_rep {
            format!("{val}.into_iter().map(|v| decode_{stem}(v, {inv})).collect::<TalosResult<Vec<_>>>()?")
        } else if is_opt_scalar {
            format!("{val}.map(|v| decode_{stem}(v, {inv})).transpose()?")
        } else {
            format!("decode_{stem}({val}, {inv})?")
        });
    }

    if field.r#type() == Type::Message {
        if let Some(expr) = map_field_expr(ctx, parent, field, &val, inv, outer_fallible, false)? {
            return Ok(expr);
        }
        let mname = short_type(field.type_name());
        if ctx.public_messages.contains(mname) {
            return Ok(if is_rep || matches!(rule, Some(FieldRule::Opt)) {
                val
            } else {
                format!("{val}.ok_or_else({inv})?")
            });
        }
        if mname == "OptionalStringMap" {
            return Ok(format!("{val}.map(|v| v.values.into_iter().collect())"));
        }
        if mname == "MemoryKindFilter" {
            return Ok(format!("{val}.map(|f| f.values.into_iter().map(|v| decode_memory_kind(v, {inv})).collect::<TalosResult<Vec<_>>>()).transpose()?"));
        }

        let (dec_fn, dec_fal, dec_takes_opt, is_opt_rule) =
            resolve_message_codec(ctx, parent, field, rule, false)?;
        let cq = if outer_fallible && dec_fal { "?" } else { "" };
        if is_rep {
            return Ok(if outer_fallible && dec_fal {
                let map_fn = if dec_takes_opt {
                    format!("|v| {dec_fn}(Some(v))")
                } else {
                    dec_fn.to_string()
                };
                format!("{val}.into_iter().map({map_fn}).collect::<TalosResult<Vec<_>>>()?")
            } else {
                format!("{val}.into_iter().map({dec_fn}).collect()")
            });
        }
        if is_opt_rule || matches!(rule, Some(FieldRule::Opt)) {
            let call = if dec_takes_opt {
                format!("{val}.map(|v| {dec_fn}(Some(v)))")
            } else {
                format!("{val}.map({dec_fn})")
            };
            return Ok(if outer_fallible && dec_fal {
                format!("{call}.transpose()?")
            } else {
                call
            });
        }
        let arg = if dec_takes_opt {
            val
        } else {
            format!("{val}.ok_or_else({inv})?")
        };
        let call = format!("{dec_fn}({arg}){cq}");
        return Ok(if matches!(rule, Some(FieldRule::Boxed)) {
            format!("Box::new({call})")
        } else {
            call
        });
    }

    Ok(val)
}
