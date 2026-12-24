use serde::Deserialize;
use serde_json::Value;
use serde_json::value::RawValue;
use tokio_util::sync::CancellationToken;

use super::{parse_openai_responses_response, summary_part_separator};
use crate::config::selection::{ProviderConfig, SelectedModel};
use crate::error::{ProviderError, provider_embedded_error, provider_error_fields};
use crate::provider::ProviderStreamEvent;
use crate::transport::stream::{
    SseStreamDecoder, embedded_stream_error_raw, is_json_object_bytes, json_parse_malformed_error,
    parse_sse_json_value, provider_stream_malformed_error, provider_stream_unterminated_error, raw_obj,
    raw_str, raw_u64, read_sse_stream, stream_premature_eof_error,
};
use crate::types::{Message, ModelTurnOutcome};

const MALFORMED_STREAM_MESSAGE: &str = "provider Responses stream was malformed";

pub(crate) async fn read_responses_sse_stream(
    cancellation: &CancellationToken,
    response: reqwest::Response,
    on_event: &mut (dyn FnMut(ProviderStreamEvent) + Send),
    config: &ProviderConfig,
    selection: &SelectedModel,
    endpoint: &str,
) -> ModelTurnOutcome {
    let mut decoder = ResponsesSseDecoder::new(on_event, &config.api_key);
    let result = read_sse_stream(cancellation, response, &mut decoder).await;
    decoder.finish(result, config, selection, endpoint)
}

struct ResponsesSseDecoder<'a> {
    terminal_response: Option<Value>,
    text: String,
    thinking: String,
    last_summary_index: Option<u64>,
    pending_reasoning_separator: bool,
    received_event: bool,
    tools: crate::provider::ToolProgress,
    api_key: &'a str,
    on_event: &'a mut (dyn FnMut(ProviderStreamEvent) + Send),
}

#[derive(Deserialize)]
struct ResponsesSseEvent<'a> {
    #[serde(default, borrow, rename = "type")]
    event_type: Option<&'a RawValue>,
    #[serde(default, borrow)]
    delta: Option<&'a RawValue>,
    #[serde(default, borrow)]
    summary_index: Option<&'a RawValue>,
    #[serde(default, borrow)]
    output_index: Option<&'a RawValue>,
    #[serde(default, borrow)]
    item: Option<&'a RawValue>,
    #[serde(default, borrow)]
    response: Option<&'a RawValue>,
    #[serde(default, borrow)]
    error: Option<&'a RawValue>,
}

impl SseStreamDecoder for ResponsesSseDecoder<'_> {
    fn frame_malformed(reason: &'static str) -> ProviderError {
        provider_responses_stream_malformed_error(reason)
    }

    fn frame_unterminated(&self) -> ProviderError {
        provider_stream_unterminated_error(MALFORMED_STREAM_MESSAGE, self.received_event)
    }

    fn dispatch_event(&mut self, data: &[u8]) -> Result<(), ProviderError> {
        if !is_json_object_bytes(data) {
            let _ = parse_sse_json_value(data, MALFORMED_STREAM_MESSAGE)?;
            return Err(provider_responses_stream_malformed_error("event_type_missing"));
        }
        let event: ResponsesSseEvent<'_> = serde_json::from_slice(data)
            .map_err(|error| json_parse_malformed_error(MALFORMED_STREAM_MESSAGE, &error))?;
        let payload_type = raw_str(event.event_type)
            .ok_or_else(|| provider_responses_stream_malformed_error("event_type_missing"))?;
        let completed = payload_type == "response.completed";
        match payload_type.as_ref() {
            "response.output_item.added" => {
                #[derive(Deserialize)]
                struct AddedItem {
                    r#type: String,
                    name: String,
                }
                if let Some(index) = raw_u64(event.output_index)
                    && let Ok(Some(item)) = raw_obj::<AddedItem>(event.item)
                    && item.r#type == "function_call"
                {
                    self.tools.start(index, item.name);
                }
            }
            "response.function_call_arguments.delta" => {
                if let Some(chunk) = raw_str(event.delta).filter(|s| !s.is_empty()) {
                    let signal = match raw_u64(event.output_index) {
                        Some(index) => self.tools.delta(index, &chunk),
                        None => ProviderStreamEvent::ToolCallDelta(None),
                    };
                    (self.on_event)(signal);
                }
            }
            "response.reasoning_summary_part.added" | "response.reasoning_summary_part.done" => {
                if !self.thinking.is_empty() {
                    self.pending_reasoning_separator = true;
                }
                if let Some(index) = raw_u64(event.summary_index) {
                    self.last_summary_index = Some(index);
                }
            }
            "response.output_text.delta"
            | "response.refusal.delta"
            | "response.reasoning_summary_text.delta" => {
                let reasoning = payload_type == "response.reasoning_summary_text.delta";
                let delta = raw_str(event.delta).ok_or_else(|| {
                    provider_responses_stream_malformed_error(if reasoning {
                        "reasoning_summary_delta_missing"
                    } else {
                        "output_text_delta_missing"
                    })
                })?;
                if reasoning && let Some(index) = raw_u64(event.summary_index) {
                    if self.last_summary_index.is_some_and(|prev| prev != index) && !self.thinking.is_empty()
                    {
                        self.pending_reasoning_separator = true;
                    }
                    self.last_summary_index = Some(index);
                }
                if !delta.is_empty() {
                    let emitted = if reasoning {
                        let sep = if std::mem::take(&mut self.pending_reasoning_separator) {
                            summary_part_separator(&self.thinking, &delta)
                        } else {
                            ""
                        };
                        self.thinking.push_str(sep);
                        self.thinking.push_str(&delta);
                        if sep.is_empty() {
                            ProviderStreamEvent::ReasoningTextDelta { delta: delta.into_owned() }
                        } else {
                            ProviderStreamEvent::ReasoningTextDelta { delta: format!("{sep}{delta}") }
                        }
                    } else {
                        self.text.push_str(&delta);
                        ProviderStreamEvent::OutputTextDelta { delta: delta.into_owned() }
                    };
                    (self.on_event)(emitted);
                }
            }
            "response.completed" | "response.incomplete" => {
                let response = raw_obj::<Value>(event.response)
                    .map_err(|error| json_parse_malformed_error(MALFORMED_STREAM_MESSAGE, &error))?
                    .ok_or_else(|| {
                        provider_responses_stream_malformed_error(if completed {
                            "completed_response_missing"
                        } else {
                            "incomplete_response_missing"
                        })
                    })?;
                self.terminal_response = Some(response);
            }
            "error" => {
                return Err(embedded_stream_error_raw(
                    event.error,
                    data,
                    MALFORMED_STREAM_MESSAGE,
                    "provider Responses stream returned an error",
                    self.api_key,
                ));
            }
            "response.failed" => {
                #[derive(Deserialize)]
                struct FailedResponse {
                    #[serde(default)]
                    error: Option<Value>,
                }
                let fields = raw_obj::<FailedResponse>(event.response)
                    .map_err(|error| json_parse_malformed_error(MALFORMED_STREAM_MESSAGE, &error))?
                    .and_then(|resp| resp.error)
                    .map(|error| provider_error_fields(&error))
                    .unwrap_or_default();
                return Err(provider_embedded_error(
                    &fields,
                    "provider Responses stream failed",
                    self.api_key,
                ));
            }
            _ => {}
        }
        self.received_event = true;
        Ok(())
    }

    fn protocol_complete(&self) -> bool {
        self.terminal_response.is_some()
    }
}

impl<'a> ResponsesSseDecoder<'a> {
    fn new(on_event: &'a mut (dyn FnMut(ProviderStreamEvent) + Send), api_key: &'a str) -> Self {
        Self {
            terminal_response: None,
            text: String::new(),
            thinking: String::new(),
            last_summary_index: None,
            pending_reasoning_separator: false,
            received_event: false,
            tools: crate::provider::ToolProgress::default(),
            api_key,
            on_event,
        }
    }

    fn finish(
        mut self,
        result: Result<(), ProviderError>,
        config: &ProviderConfig,
        selection: &SelectedModel,
        endpoint: &str,
    ) -> ModelTurnOutcome {
        let result = result.and_then(|()| {
            let payload = self.terminal_response.take().ok_or_else(|| {
                stream_premature_eof_error(
                    "provider Responses stream did not contain a completed terminal",
                    self.received_event,
                )
            })?;
            parse_openai_responses_response(config, payload, &selection.model_name, endpoint)
        });
        match result {
            Ok(outcome) => outcome,
            Err(error) => ModelTurnOutcome::failed(
                error,
                Message::assistant(self.text, self.thinking, Vec::new(), None),
            ),
        }
    }
}

fn provider_responses_stream_malformed_error(reason: &'static str) -> ProviderError {
    provider_stream_malformed_error(MALFORMED_STREAM_MESSAGE, reason)
}

#[cfg(test)]
pub(crate) fn decode_responses_stream_chunks(
    chunks: &[&[u8]],
    config: &ProviderConfig,
    selection: &SelectedModel,
    endpoint: &str,
) -> ModelTurnOutcome {
    let mut noop = |_| {};
    let mut decoder = ResponsesSseDecoder::new(&mut noop, &config.api_key);
    let result = crate::transport::stream::drive_sse_decoder_chunks(chunks, &mut decoder);
    decoder.finish(result, config, selection, endpoint)
}
