use prost_types::{
    field_descriptor_proto::{Label, Type},
    DescriptorProto,
};

use crate::codegen::specs::FieldRule;
use crate::{escape_rust_ident, find_map_entry, short_type, to_snake_name, CodegenCtx};

pub fn gen_encode_field(
    ctx: &CodegenCtx,
    parent: &DescriptorProto,
    field: &prost_types::FieldDescriptorProto,
    rule: Option<FieldRule>,
    inv: &str,
    outer_fallible: bool,
    prefix: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let ident = escape_rust_ident(&to_snake_name(field.name()));
    let dom_ident = match rule {
        Some(FieldRule::Rename(n)) => n.to_string(),
        _ => ident,
    };
    let val = format!("{prefix}{dom_ident}");
    let is_rep = field.label() == Label::Repeated;
    let is_opt_scalar = field.proto3_optional == Some(true);

    if matches!(rule, Some(FieldRule::Skip)) {
        return Ok("Default::default()".to_string());
    }
    if let Some(FieldRule::Expr { enc, .. }) = rule {
        return Ok(enc.to_string());
    }
    if let Some(FieldRule::Newtype(_)) = rule {
        return Ok(format!("{val}.0"));
    }
    if let Some(FieldRule::OptNewtype(_)) = rule {
        return Ok(format!("{val}.map(|v| v.0)"));
    }
    if matches!(rule, Some(FieldRule::Path)) {
        return Ok(format!("crate::environment_pb::path({val})?"));
    }
    if matches!(rule, Some(FieldRule::OptPath)) {
        return Ok(format!(
            "{val}.map(crate::environment_pb::path).transpose()?"
        ));
    }
    if matches!(rule, Some(FieldRule::TryInto)) {
        return Ok(format!("{val}.try_into().map_err(|_| {inv}())?"));
    }
    if matches!(rule, Some(FieldRule::OptTryInto)) {
        if field.r#type() == Type::Uint32 {
            return Ok(format!("{val}.map(u32::from)"));
        }
        return Ok(format!(
            "{val}.map(|v| v.try_into().map_err(|_| {inv}())).transpose()?"
        ));
    }
    if matches!(rule, Some(FieldRule::Bytes)) {
        return Ok(format!("{val}.to_vec()"));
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
        if let Some(entry) = find_map_entry(parent, short_type(field.type_name())) {
            let vfield = entry
                .field
                .iter()
                .find(|f| f.name() == "value")
                .ok_or("missing map value")?;
            if vfield.r#type() == Type::Message {
                let vmname = short_type(vfield.type_name());
                let meta = ctx
                    .codec_meta
                    .get(vmname)
                    .ok_or_else(|| format!("missing map value codec {vmname}"))?;
                if outer_fallible && meta.enc_fallible {
                    return Ok(format!("{val}.into_iter().map(|(k, v)| Ok((k, {}(v)?))).collect::<TalosResult<_>>()?", meta.enc_fn));
                }
                return Ok(format!(
                    "{val}.into_iter().map(|(k, v)| (k, {}(v))).collect()",
                    meta.enc_fn
                ));
            }
            return Ok(format!("{val}.into_iter().collect()"));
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

        let (enc_fn, enc_fal, is_opt_rule) = match rule {
            Some(FieldRule::Ext {
                enc, enc_fallible, ..
            }) => (enc, enc_fallible, false),
            Some(FieldRule::OptExt {
                enc, enc_fallible, ..
            }) => (enc, enc_fallible, true),
            _ => {
                let meta = ctx.codec_meta.get(mname).ok_or_else(|| {
                    format!(
                        "missing message codec {mname} for {}.{}",
                        parent.name(),
                        field.name()
                    )
                })?;
                (meta.enc_fn.as_str(), meta.enc_fallible, false)
            }
        };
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
        return Ok(match rule {
            Some(FieldRule::Boxed) => format!("Some({enc_fn}(*{val}){cq})"),
            _ => format!("Some({enc_fn}({val}){cq})"),
        });
    }

    Ok(val)
}

pub fn gen_decode_field(
    ctx: &CodegenCtx,
    parent: &DescriptorProto,
    field: &prost_types::FieldDescriptorProto,
    rule: Option<FieldRule>,
    inv: &str,
    outer_fallible: bool,
    prefix: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let ident = escape_rust_ident(&to_snake_name(field.name()));
    let val = format!("{prefix}{ident}");
    let is_rep = field.label() == Label::Repeated;
    let is_opt_scalar = field.proto3_optional == Some(true);

    if let Some(FieldRule::Expr { dec, .. }) = rule {
        return Ok(dec.to_string());
    }
    if let Some(FieldRule::Newtype(ty)) = rule {
        return Ok(format!("{ty}({val})"));
    }
    if let Some(FieldRule::OptNewtype(ty)) = rule {
        return Ok(format!("{val}.map({ty})"));
    }
    if matches!(rule, Some(FieldRule::Path)) {
        return Ok(format!("{val}.into()"));
    }
    if matches!(rule, Some(FieldRule::OptPath)) {
        return Ok(format!("{val}.map(Into::into)"));
    }
    if matches!(rule, Some(FieldRule::TryInto)) {
        return Ok(format!("{val}.try_into().map_err(|_| {inv}())?"));
    }
    if matches!(rule, Some(FieldRule::OptTryInto)) {
        return Ok(format!(
            "{val}.map(|v| v.try_into().map_err(|_| {inv}())).transpose()?"
        ));
    }
    if let Some(FieldRule::Checked(chk)) = rule {
        return Ok(format!("{chk}({val})?"));
    }
    if matches!(rule, Some(FieldRule::Bytes)) {
        return Ok(format!("{val}.into()"));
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
        if let Some(entry) = find_map_entry(parent, short_type(field.type_name())) {
            let value = entry
                .field
                .iter()
                .find(|f| f.name() == "value")
                .ok_or("missing map value")?;
            if value.r#type() == Type::Message {
                let name = short_type(value.type_name());
                let meta = ctx
                    .codec_meta
                    .get(name)
                    .ok_or_else(|| format!("missing map value codec {name}"))?;
                if meta.dec_fallible {
                    return Ok(format!("{val}.into_iter().map(|(k, v)| Ok((k, {}(v)?))).collect::<TalosResult<_>>()?", meta.dec_fn));
                }
                return Ok(format!(
                    "{val}.into_iter().map(|(k, v)| (k, {}(v))).collect()",
                    meta.dec_fn
                ));
            }
            return Ok(format!("{val}.into_iter().collect()"));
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

        let (dec_fn, dec_fal, dec_takes_opt, is_opt_rule) = match rule {
            Some(FieldRule::Ext {
                dec,
                dec_fallible,
                dec_takes_option,
                ..
            }) => (dec, dec_fallible, dec_takes_option, false),
            Some(FieldRule::OptExt {
                dec,
                dec_fallible,
                dec_takes_option,
                ..
            }) => (dec, dec_fallible, dec_takes_option, true),
            _ => {
                let meta = ctx.codec_meta.get(mname).ok_or_else(|| {
                    format!(
                        "missing message codec {mname} for {}.{}",
                        parent.name(),
                        field.name()
                    )
                })?;
                (
                    meta.dec_fn.as_str(),
                    meta.dec_fallible,
                    meta.dec_takes_option,
                    false,
                )
            }
        };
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
            return Ok(if dec_takes_opt {
                if outer_fallible && dec_fal {
                    format!("{val}.map(|v| {dec_fn}(Some(v))).transpose()?")
                } else {
                    format!("{val}.map(|v| {dec_fn}(Some(v)))")
                }
            } else if outer_fallible && dec_fal {
                format!("{val}.map({dec_fn}).transpose()?")
            } else {
                format!("{val}.map({dec_fn})")
            });
        }
        return Ok(match rule {
            Some(FieldRule::Boxed) => {
                if dec_takes_opt {
                    format!("Box::new({dec_fn}({val}){cq})")
                } else {
                    format!("Box::new({dec_fn}({val}.ok_or_else({inv})?){cq})")
                }
            }
            _ => {
                if dec_takes_opt {
                    format!("{dec_fn}({val}){cq}")
                } else {
                    format!("{dec_fn}({val}.ok_or_else({inv})?){cq}")
                }
            }
        });
    }

    Ok(val)
}
