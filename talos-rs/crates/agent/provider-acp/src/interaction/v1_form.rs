//! ACP V1 elicitation schema and response translation onto the shared V2 form model.

use std::collections::BTreeMap;

use agent_client_protocol::v1::schema as api;
use agent_client_protocol::v2::schema;
use agent_client_protocol::Error;

use crate::connection::shared;

pub(super) fn convert_v1_schema(
    input: &api::ElicitationSchema,
) -> Result<schema::ElicitationSchema, Error> {
    let mut out = schema::ElicitationSchema::new()
        .title(input.title.clone())
        .description(input.description.clone())
        .meta(input.meta.clone());
    out.required = input.required.clone();
    for (key, prop) in &input.properties {
        let converted = match prop {
            api::ElicitationPropertySchema::String(s) => {
                if s.pattern.is_some() {
                    return Err(Error::invalid_params().data(format!(
                        "ACP form field `{key}` uses unsupported string pattern constraint"
                    )));
                }
                let one_of = s
                    .one_of
                    .as_ref()
                    .map(|opts| opts.iter().map(shared).collect::<Result<Vec<_>, _>>())
                    .transpose()?;
                let mut dst = schema::StringPropertySchema::new()
                    .title(s.title.clone())
                    .description(s.description.clone())
                    .min_length(s.min_length)
                    .max_length(s.max_length)
                    .default_value(s.default.clone())
                    .enum_values(s.enum_values.clone())
                    .one_of(one_of)
                    .meta(s.meta.clone());
                if let Some(format) = s.format {
                    dst = dst.format(match format {
                        api::StringFormat::Email => schema::StringFormat::Email,
                        api::StringFormat::Uri => schema::StringFormat::Uri,
                        api::StringFormat::Date => schema::StringFormat::Date,
                        api::StringFormat::DateTime => schema::StringFormat::DateTime,
                        _ => schema::StringFormat::Other("plain".into()),
                    });
                }
                schema::ElicitationPropertySchema::String(dst)
            }
            api::ElicitationPropertySchema::Number(n) => {
                schema::ElicitationPropertySchema::Number(shared(n)?)
            }
            api::ElicitationPropertySchema::Integer(i) => {
                schema::ElicitationPropertySchema::Integer(shared(i)?)
            }
            api::ElicitationPropertySchema::Boolean(b) => {
                schema::ElicitationPropertySchema::Boolean(shared(b)?)
            }
            api::ElicitationPropertySchema::Array(a) => {
                let mut dst = match &a.items {
                    api::MultiSelectItems::String(items) => {
                        schema::MultiSelectPropertySchema::new(items.values.clone())
                    }
                    api::MultiSelectItems::Titled(items) => {
                        let options = items
                            .options
                            .iter()
                            .map(shared)
                            .collect::<Result<Vec<_>, _>>()?;
                        schema::MultiSelectPropertySchema::titled(options)
                    }
                    api::MultiSelectItems::Other(_) | _ => {
                        return Err(Error::invalid_params().data(format!(
                            "ACP form field `{key}` uses unsupported multi-select item schema"
                        )));
                    }
                };
                dst = dst
                    .title(a.title.clone())
                    .description(a.description.clone())
                    .min_items(a.min_items)
                    .max_items(a.max_items)
                    .default_value(a.default.clone())
                    .meta(a.meta.clone());
                schema::ElicitationPropertySchema::Array(dst)
            }
            api::ElicitationPropertySchema::Other(_) | _ => {
                return Err(Error::invalid_params().data(format!(
                    "ACP form field `{key}` uses an unsupported property schema"
                )));
            }
        };
        out.properties.insert(key.clone(), converted);
    }
    Ok(out)
}

pub(super) fn v1_response(
    reply: schema::CreateElicitationResponse,
) -> Result<api::CreateElicitationResponse, Error> {
    let action = match reply.action {
        schema::ElicitationAction::Accept(accept) => {
            let content = accept
                .content
                .map(|entries| {
                    entries
                        .into_iter()
                        .map(|(k, v)| Ok((k, shared::<api::ElicitationContentValue>(v)?)))
                        .collect::<Result<BTreeMap<_, _>, Error>>()
                })
                .transpose()?;
            api::ElicitationAction::Accept(api::ElicitationAcceptAction::new().content(content))
        }
        schema::ElicitationAction::Decline => api::ElicitationAction::Decline,
        schema::ElicitationAction::Cancel | _ => api::ElicitationAction::Cancel,
    };
    Ok(api::CreateElicitationResponse::new(action).meta(reply.meta))
}
