use super::super::{
    chat_stream_from_model_blocks, drive_sse_json_stream, SseJsonControl, SseJsonInput,
};
use super::{terminal, usage, ResponsesContract, ResponsesModelBlocks, ResponsesUsage};
use crate::http::ModelHttpResponse;
use crate::{ChatStream, ModelBlockStream};
use serde_json::Value;

mod blocks;
mod content;

use blocks::ResponseBlocks;

pub fn stream(response: ModelHttpResponse, provider_name: impl Into<String>) -> ChatStream {
    stream_with_contract(response, provider_name, ResponsesContract::Compatible)
}

/// Projects the shared Responses stream onto the plain-text API.
pub fn stream_with_contract(
    response: ModelHttpResponse,
    provider_name: impl Into<String>,
    contract: ResponsesContract,
) -> ChatStream {
    let provider_name = provider_name.into();
    chat_stream_from_model_blocks(model_blocks_with_contract(
        response,
        ResponsesModelBlocks {
            item_prefix: provider_name.clone(),
            provider_name,
        },
        contract,
    ))
}

pub fn model_blocks(
    response: ModelHttpResponse,
    options: ResponsesModelBlocks,
) -> ModelBlockStream {
    model_blocks_with_contract(response, options, ResponsesContract::Compatible)
}

/// Decodes SSE into model blocks using the selected endpoint's termination contract.
pub fn model_blocks_with_contract(
    response: ModelHttpResponse,
    options: ResponsesModelBlocks,
    contract: ResponsesContract,
) -> ModelBlockStream {
    let official = contract == ResponsesContract::Official;
    let mut blocks = ResponseBlocks::new(options.item_prefix, contract);
    drive_sse_json_stream(
        response,
        options.provider_name,
        move |input, request_context| match input {
            SseJsonInput::Done => {
                if official {
                    return Err(terminal::premature_done(request_context));
                }
                let events = blocks.finish(&Value::Null, "stop".to_owned(), None)?;
                Ok(SseJsonControl::Stop(events))
            }
            SseJsonInput::Eof => {
                if official {
                    return Err(terminal::unterminated_stream(request_context));
                }
                Ok(SseJsonControl::Stop(Vec::new()))
            }
            SseJsonInput::Event(event) => {
                if let Some(terminal) =
                    terminal::stream_terminal(&event, blocks.has_tool_calls(), contract)
                {
                    let reason = terminal.map_err(|error| error.context(request_context))?;
                    let response = &event["response"];
                    let usage = response
                        .get("usage")
                        .and_then(|value| {
                            serde_json::from_value::<ResponsesUsage>(value.clone()).ok()
                        })
                        .map(|value| usage(Some(value)));
                    let events = blocks
                        .finish(response, reason, usage)
                        .map_err(|error| error.context(request_context))?;
                    return Ok(SseJsonControl::Stop(events));
                }
                let events = blocks
                    .apply(&event)
                    .map_err(|error| error.context(request_context))?;
                Ok(SseJsonControl::Continue(events))
            }
        },
    )
}
