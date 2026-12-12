//! Lossless projections of existing configuration DTOs; no configuration mirror.
pub use crate::generated_pb_codecs::encode_config_get_params as encode_get_config_params;
use crate::generated_pb_codecs::encode_llm_protocol as protocol;

use super::environment_pb::invalid;
use crate::generated_pb_codecs::{
    decode_provider_http_timeouts, encode_provider_http_timeouts_infallible,
};
use crate::harness_pb::{decode_model, encode_model};
use agent_pb as pb;
use talos_config::{CustomProviderConfig, LlmConfig, LlmProtocol, ProviderConfig};
use talos_error::TalosResult;
use talos_types::*;
fn decode_protocol(value: i32) -> TalosResult<LlmProtocol> {
    crate::generated_pb_codecs::decode_llm_protocol(value, invalid)
}
fn encode_provider(name: &str, value: ProviderConfig) -> pb::ProviderConfig {
    pb::ProviderConfig {
        tls_insecure_skip_verify: value.tls_insecure_skip_verify,
        http_timeouts: value
            .http_timeouts
            .map(encode_provider_http_timeouts_infallible),
        api_key: value.api_key,
        base_url: value.base_url,
        protocol: value.protocol.map(protocol),
        models: value
            .models
            .into_iter()
            .map(|model| encode_model(ModelInfo::from_provider_model(name.to_owned(), model)))
            .collect(),
    }
}
fn decode_provider(value: Option<pb::ProviderConfig>) -> TalosResult<ProviderConfig> {
    let value = value.ok_or_else(invalid)?;
    Ok(ProviderConfig {
        tls_insecure_skip_verify: value.tls_insecure_skip_verify,
        http_timeouts: value
            .http_timeouts
            .map(decode_provider_http_timeouts)
            .transpose()?,
        api_key: value.api_key,
        base_url: value.base_url,
        protocol: value.protocol.map(decode_protocol).transpose()?,
        models: value
            .models
            .into_iter()
            .map(|model| Ok(decode_model(Some(model))?.model))
            .collect::<TalosResult<_>>()?,
    })
}
pub(crate) fn encode_llm(value: LlmConfig) -> pb::LlmConfig {
    pb::LlmConfig {
        provider: value.provider,
        model: value.model,
        custom_providers: value
            .custom_providers
            .into_iter()
            .map(|(id, entry)| {
                let config = encode_provider(&id, entry.config);
                (
                    id,
                    pb::CustomProviderConfig {
                        name: entry.name,
                        config: Some(config),
                    },
                )
            })
            .collect(),
        anthropic: Some(encode_provider("anthropic", value.anthropic)),
        openai: Some(encode_provider("openai", value.openai)),
        bailian: Some(encode_provider("bailian", value.bailian)),
        deepseek: Some(encode_provider("deepseek", value.deepseek)),
        ollama: Some(encode_provider("ollama", value.ollama)),
        openrouter: Some(encode_provider("openrouter", value.openrouter)),
    }
}
pub(crate) fn decode_llm(value: pb::LlmConfig) -> TalosResult<LlmConfig> {
    Ok(LlmConfig {
        custom_providers: value
            .custom_providers
            .into_iter()
            .map(|(id, entry)| {
                Ok((
                    id,
                    CustomProviderConfig {
                        name: entry.name,
                        config: decode_provider(entry.config)?,
                    },
                ))
            })
            .collect::<TalosResult<_>>()?,
        provider: value.provider,
        model: value.model,
        anthropic: decode_provider(value.anthropic)?,
        openai: decode_provider(value.openai)?,
        bailian: decode_provider(value.bailian)?,
        deepseek: decode_provider(value.deepseek)?,
        ollama: decode_provider(value.ollama)?,
        openrouter: decode_provider(value.openrouter)?,
    })
}
pub fn decode_get_config_params(
    value: Option<pb::ConfigGetParams>,
) -> TalosResult<ConfigGetRequest> {
    crate::generated_pb_codecs::decode_config_get_params(value.ok_or_else(invalid)?)
}
pub use crate::generated_pb_codecs::{
    decode_config_read as decode_config_result, encode_config_read as encode_config_result,
    encode_config_update_params as encode_update_config_params,
};

pub fn decode_update_config_params(
    value: Option<pb::ConfigUpdateParams>,
) -> TalosResult<ConfigUpdateRequest> {
    crate::generated_pb_codecs::decode_config_update_params(value.ok_or_else(invalid)?)
}
pub fn encode_reload_config_params(_: ConfigReloadRequest) -> TalosResult<pb::Empty> {
    Ok(pb::Empty {})
}
pub fn decode_reload_config_params(value: Option<pb::Empty>) -> TalosResult<ConfigReloadRequest> {
    value.ok_or_else(invalid)?;
    Ok(ConfigReloadRequest::default())
}
#[cfg(test)]
#[path = "environment_config_pb_tests.rs"]
mod tests;
