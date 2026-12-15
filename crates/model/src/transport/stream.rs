use reqwest::Response;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::error::{
    ModelErrorKind, ProviderError, bounded_provider_error_diagnostic, provider_embedded_error,
    provider_error_fields,
};
use crate::transport::http::{provider_cancelled_error, provider_future};

const MAX_SSE_FRAME_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
struct SseFrameDecoder {
    pending: Vec<u8>,
    event_data: Vec<u8>,
    previous_cr: bool,
    first_line_processed: bool,
}

impl SseFrameDecoder {
    fn push_into(&mut self, chunk: &[u8], complete: &mut Vec<u8>) -> Result<(), &'static str> {
        complete.clear();
        self.pending.reserve(chunk.len());
        let mut last_newline = None;
        let mut line_len = self.pending.len();
        for &byte in chunk {
            let follows_cr = self.previous_cr;
            self.previous_cr = byte == b'\r';
            if follows_cr && byte == b'\n' {
                continue;
            }
            let byte = if byte == b'\r' { b'\n' } else { byte };
            self.pending.push(byte);
            if byte == b'\n' {
                last_newline = Some(self.pending.len());
                line_len = 0;
            } else {
                line_len += 1;
                if line_len > MAX_SSE_FRAME_BYTES {
                    return Err("event_frame_too_large");
                }
            }
        }
        if let Some(end) = last_newline {
            complete.extend_from_slice(&self.pending[..end]);
            self.pending.drain(..end);
        }
        Ok(())
    }

    fn process_line(&mut self, line: &[u8]) -> Result<bool, &'static str> {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let line = if self.first_line_processed {
            line
        } else {
            self.first_line_processed = true;
            app_core::strip_utf8_bom_bytes(line)
        };
        if line.is_empty() {
            return Ok(!self.event_data.is_empty());
        }
        if line.first() == Some(&b':') {
            return Ok(false);
        }
        let (field, value) = if let Some(separator) = line.iter().position(|byte| *byte == b':') {
            // 值前按 SSE 约定只去掉一个空格。
            let value = &line[separator + 1..];
            (&line[..separator], value.strip_prefix(b" ").unwrap_or(value))
        } else {
            (line, &[] as &[u8])
        };
        if field == b"data" {
            let extra = usize::from(!self.event_data.is_empty()) + value.len();
            if self.event_data.len().saturating_add(extra) > MAX_SSE_FRAME_BYTES {
                return Err("event_frame_too_large");
            }
            if !self.event_data.is_empty() {
                self.event_data.push(b'\n');
            }
            self.event_data.extend_from_slice(value);
        }
        Ok(false)
    }

    fn event_data(&self) -> &[u8] {
        &self.event_data
    }

    fn clear_event(&mut self) {
        self.event_data.clear();
    }

    fn has_trailing_event(&self) -> bool {
        self.pending.is_empty() && !self.event_data.is_empty()
    }

    fn has_unterminated(&self) -> bool {
        !self.pending.is_empty() || !self.event_data.is_empty()
    }
}

pub(crate) trait SseStreamDecoder: Sized {
    fn frame_malformed(reason: &'static str) -> ProviderError;

    fn frame_unterminated(&self) -> ProviderError;

    fn dispatch_event(&mut self, data: &[u8]) -> Result<(), ProviderError>;

    fn protocol_complete(&self) -> bool;
}

pub(crate) async fn read_sse_stream<D: SseStreamDecoder>(
    cancellation: &CancellationToken,
    mut response: Response,
    decoder: &mut D,
) -> Result<(), ProviderError> {
    let mut frames = SseFrameDecoder::default();
    let mut complete = Vec::new();

    loop {
        let chunk = provider_future(cancellation, response.chunk()).await?;
        if cancellation.is_cancelled() {
            return Err(provider_cancelled_error());
        }
        let Some(chunk) = chunk else {
            if frames.has_trailing_event() {
                decoder.dispatch_event(frames.event_data())?;
                frames.clear_event();
                if decoder.protocol_complete() {
                    return Ok(());
                }
                return Err(decoder.frame_unterminated());
            }
            if frames.has_unterminated() {
                return Err(decoder.frame_unterminated());
            }
            return Ok(());
        };
        frames.push_into(&chunk, &mut complete).map_err(D::frame_malformed)?;
        for line in complete.split_inclusive(|byte| *byte == b'\n') {
            if frames.process_line(line).map_err(D::frame_malformed)? {
                decoder.dispatch_event(frames.event_data())?;
                frames.clear_event();
                if decoder.protocol_complete() {
                    return Ok(());
                }
            }
        }
    }
}

pub(crate) fn parse_sse_json_event(
    data: &[u8],
    malformed_message: &'static str,
) -> Result<(String, Value), ProviderError> {
    let payload = serde_json::from_slice::<Value>(data).map_err(|error| {
        let detail = bounded_provider_error_diagnostic(&error.to_string());
        ProviderError::diagnostic(
            ModelErrorKind::Other,
            malformed_message,
            &["event_data_invalid_json", detail.as_str()],
        )
    })?;
    let event_type = payload
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| provider_stream_malformed_error(malformed_message, "event_type_missing"))?
        .to_owned();
    Ok((event_type, payload))
}

pub(crate) fn embedded_stream_error(payload: &Value, fallback_message: &str, api_key: &str) -> ProviderError {
    let fields =
        provider_error_fields(payload.get("error").filter(|error| error.is_object()).unwrap_or(payload));
    provider_embedded_error(&fields, fallback_message, api_key)
}

fn premature_eof_kind(received_event: bool) -> ModelErrorKind {
    if received_event {
        ModelErrorKind::Temporary
    } else {
        ModelErrorKind::Other
    }
}

pub(crate) fn stream_premature_eof_error(message: &'static str, received_event: bool) -> ProviderError {
    ProviderError::new(premature_eof_kind(received_event), message)
}

pub(crate) fn provider_stream_malformed_error(message: &'static str, reason: &'static str) -> ProviderError {
    ProviderError::diagnostic(ModelErrorKind::Other, message, &[reason])
}

pub(crate) fn provider_stream_unterminated_error(
    message: &'static str,
    received_event: bool,
) -> ProviderError {
    ProviderError::diagnostic(premature_eof_kind(received_event), message, &["event_frame_unterminated"])
}

#[cfg(test)]
pub(crate) fn drive_sse_decoder_chunks<D: SseStreamDecoder>(
    chunks: &[&[u8]],
    decoder: &mut D,
) -> Result<(), ProviderError> {
    let mut frames = SseFrameDecoder::default();
    let mut complete = Vec::new();
    for chunk in chunks {
        frames.push_into(chunk, &mut complete).map_err(D::frame_malformed)?;
        for line in complete.split_inclusive(|byte| *byte == b'\n') {
            if frames.process_line(line).map_err(D::frame_malformed)? {
                decoder.dispatch_event(frames.event_data())?;
                frames.clear_event();
                if decoder.protocol_complete() {
                    return Ok(());
                }
            }
        }
    }
    if frames.has_trailing_event() {
        decoder.dispatch_event(frames.event_data())?;
        frames.clear_event();
        if decoder.protocol_complete() {
            return Ok(());
        }
        return Err(decoder.frame_unterminated());
    }
    if frames.has_unterminated() {
        return Err(decoder.frame_unterminated());
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn decode_sse_chunks(chunks: &[&[u8]]) -> (Vec<Vec<u8>>, bool) {
    let mut frames = SseFrameDecoder::default();
    let mut complete = Vec::new();
    let mut events = Vec::new();
    for chunk in chunks {
        if frames.push_into(chunk, &mut complete).is_err() {
            return (events, true);
        }
        for line in complete.split_inclusive(|byte| *byte == b'\n') {
            match frames.process_line(line) {
                Ok(true) => {
                    events.push(frames.event_data().to_vec());
                    frames.clear_event();
                }
                Ok(false) => {}
                Err(_) => return (events, true),
            }
        }
    }
    if frames.has_trailing_event() {
        events.push(frames.event_data().to_vec());
        frames.clear_event();
    }
    (events, frames.has_unterminated())
}
