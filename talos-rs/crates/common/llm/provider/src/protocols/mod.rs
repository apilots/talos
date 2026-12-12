pub mod chat;
pub mod messages;
pub mod responses;

use crate::{http::ModelHttpResponse, ChatResponse};
use base64::Engine;
use talos_error::TalosResult;

pub(super) fn base64_data(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub(super) fn data_url(media_type: &str, bytes: &[u8]) -> String {
    format!("data:{media_type};base64,{}", base64_data(bytes))
}

/// Decode a successful Chat Completions response with the adapter's diagnostic labels.
pub async fn decode_chat(
    response: ModelHttpResponse,
    operation: &'static str,
    provider: &str,
) -> TalosResult<ChatResponse> {
    chat::chat_response(response.json(operation).await?, provider)
}

pub async fn decode_messages(
    response: ModelHttpResponse,
    operation: &'static str,
) -> TalosResult<ChatResponse> {
    messages::chat_response(response.json(operation).await?)
}

pub async fn decode_responses(
    response: ModelHttpResponse,
    operation: &'static str,
) -> TalosResult<ChatResponse> {
    let context = response.request_context();
    responses::chat_response(response.json(operation).await?)
        .map_err(|error| error.context(context))
}

fn response_lines(
    response: ModelHttpResponse,
    request_context: &str,
) -> impl futures_util::Stream<Item = TalosResult<String>> + '_ {
    use futures_util::StreamExt;
    let mut decoder = crate::SseLineDecoder::new();
    crate::http::response_bytes_stream(response).flat_map(move |chunk| {
        let lines = match chunk {
            Ok(bytes) => decoder.push(&bytes),
            Err(error) => vec![Err(crate::error::transport_error(
                "Model response stream",
                error,
            )
            .context(request_context))],
        };
        futures_util::stream::iter(lines)
    })
}

async fn next_sse_line<T>(
    stream: &mut (impl futures_util::Stream<Item = TalosResult<String>> + Unpin),
    tx: &tokio::sync::mpsc::Sender<TalosResult<T>>,
) -> Option<String> {
    use futures_util::StreamExt;
    match tokio::select! { _ = tx.closed() => None, next = stream.next() => next }? {
        Ok(line) => Some(line),
        Err(error) => {
            let _ = tx.send(Err(error)).await;
            None
        }
    }
}

fn sse_data(line: &str) -> Option<&str> {
    line.strip_prefix("data:")
        .map(str::trim_start)
        .filter(|data| !data.is_empty())
}

#[cfg(test)]
mod test_fixtures;
