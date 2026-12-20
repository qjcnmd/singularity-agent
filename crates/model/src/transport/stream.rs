use std::borrow::Cow;

use memchr::{memchr, memchr_iter, memchr2};
use reqwest::Response;
use serde::de;
use serde_json::Value;
use serde_json::value::RawValue;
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
    fn push_into(&mut self, mut rest: &[u8], complete: &mut Vec<u8>) -> Result<(), &'static str> {
        complete.clear();
        self.pending.reserve(rest.len());
        let mut last_newline = None;
        let mut line_len = self.pending.len();
        while !rest.is_empty() {
            if self.previous_cr {
                self.previous_cr = false;
                if rest[0] == b'\n' {
                    rest = &rest[1..];
                    continue;
                }
            }
            let Some(pos) = memchr2(b'\r', b'\n', rest) else {
                if line_len.saturating_add(rest.len()) > MAX_SSE_FRAME_BYTES {
                    return Err("event_frame_too_large");
                }
                self.pending.extend_from_slice(rest);
                break;
            };
            if line_len.saturating_add(pos) > MAX_SSE_FRAME_BYTES {
                return Err("event_frame_too_large");
            }
            self.pending.extend_from_slice(&rest[..pos]);
            self.pending.push(b'\n');
            last_newline = Some(self.pending.len());
            line_len = 0;
            self.previous_cr = rest[pos] == b'\r';
            rest = &rest[pos + 1..];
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
        let (field, value) = if let Some(separator) = memchr(b':', line) {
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

    fn feed_chunk<D: SseStreamDecoder>(
        &mut self,
        chunk: &[u8],
        complete: &mut Vec<u8>,
        decoder: &mut D,
    ) -> Result<bool, ProviderError> {
        if chunk.is_empty() {
            return Ok(false);
        }
        if memchr(b'\r', chunk).is_none() {
            let slice = if self.previous_cr && chunk[0] == b'\n' {
                &chunk[1..]
            } else {
                chunk
            };
            self.previous_cr = false;
            return self.feed_lf_chunk(slice, decoder);
        }
        self.push_into(chunk, complete).map_err(D::frame_malformed)?;
        let mut start = 0;
        for pos in memchr_iter(b'\n', complete) {
            if self.dispatch_line(&complete[start..pos], decoder)? {
                return Ok(true);
            }
            start = pos + 1;
        }
        Ok(false)
    }

    fn dispatch_line<D: SseStreamDecoder>(
        &mut self,
        line: &[u8],
        decoder: &mut D,
    ) -> Result<bool, ProviderError> {
        if self.process_line(line).map_err(D::frame_malformed)? {
            decoder.dispatch_event(&self.event_data)?;
            self.event_data.clear();
            return Ok(decoder.protocol_complete());
        }
        Ok(false)
    }

    fn feed_lf_chunk<D: SseStreamDecoder>(
        &mut self,
        chunk: &[u8],
        decoder: &mut D,
    ) -> Result<bool, ProviderError> {
        let mut start = 0;
        for pos in memchr_iter(b'\n', chunk) {
            let body = &chunk[start..pos];
            start = pos + 1;
            if self.pending.len().saturating_add(body.len()) > MAX_SSE_FRAME_BYTES {
                return Err(D::frame_malformed("event_frame_too_large"));
            }
            let done = if self.pending.is_empty() {
                self.dispatch_line(body, decoder)?
            } else {
                self.pending.extend_from_slice(body);
                let mut pending = std::mem::take(&mut self.pending);
                let res = self.dispatch_line(&pending, decoder);
                pending.clear();
                self.pending = pending;
                res?
            };
            if done {
                return Ok(true);
            }
        }
        let tail = &chunk[start..];
        if !tail.is_empty() {
            if self.pending.len().saturating_add(tail.len()) > MAX_SSE_FRAME_BYTES {
                return Err(D::frame_malformed("event_frame_too_large"));
            }
            self.pending.extend_from_slice(tail);
        }
        Ok(false)
    }

    fn finish<D: SseStreamDecoder>(&mut self, decoder: &mut D) -> Result<(), ProviderError> {
        if self.pending.is_empty() && !self.event_data.is_empty() {
            decoder.dispatch_event(&self.event_data)?;
            self.event_data.clear();
            return if decoder.protocol_complete() {
                Ok(())
            } else {
                Err(decoder.frame_unterminated())
            };
        }
        if !self.pending.is_empty() || !self.event_data.is_empty() {
            return Err(decoder.frame_unterminated());
        }
        Ok(())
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
            return frames.finish(decoder);
        };
        if frames.feed_chunk(&chunk, &mut complete, decoder)? {
            return Ok(());
        }
    }
}

pub(crate) fn json_parse_malformed_error(
    malformed_message: &'static str,
    error: &serde_json::Error,
) -> ProviderError {
    let detail = bounded_provider_error_diagnostic(&error.to_string());
    ProviderError::diagnostic(
        ModelErrorKind::Other,
        malformed_message,
        &["event_data_invalid_json", detail.as_str()],
    )
}

pub(crate) fn parse_sse_json_value(
    data: &[u8],
    malformed_message: &'static str,
) -> Result<Value, ProviderError> {
    serde_json::from_slice::<Value>(data)
        .map_err(|error| json_parse_malformed_error(malformed_message, &error))
}

pub(crate) fn raw_str(raw: Option<&RawValue>) -> Option<Cow<'_, str>> {
    let s = raw?.get();
    let bytes = s.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'"' {
        return None;
    }
    let inner = &s[1..s.len() - 1];
    if memchr(b'\\', inner.as_bytes()).is_none() {
        return Some(Cow::Borrowed(inner));
    }
    serde_json::from_str::<String>(s).ok().map(Cow::Owned)
}

pub(crate) fn raw_u64(raw: Option<&RawValue>) -> Option<u64> {
    raw?.get().parse().ok()
}

pub(crate) fn raw_obj<'a, T: de::Deserialize<'a>>(
    raw: Option<&'a RawValue>,
) -> Result<Option<T>, serde_json::Error> {
    match raw.filter(|r| r.get().starts_with('{')) {
        Some(raw) => serde_json::from_str(raw.get()).map(Some),
        None => Ok(None),
    }
}

pub(crate) fn is_json_object_bytes(data: &[u8]) -> bool {
    data.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{')
}

pub(crate) fn embedded_stream_error_raw(
    error_field: Option<&RawValue>,
    data: &[u8],
    malformed_message: &'static str,
    fallback_message: &str,
    api_key: &str,
) -> ProviderError {
    if let Some(raw) = error_field.filter(|r| r.get().starts_with('{')) {
        return match serde_json::from_str::<Value>(raw.get()) {
            Ok(error) => provider_embedded_error(&provider_error_fields(&error), fallback_message, api_key),
            Err(error) => json_parse_malformed_error(malformed_message, &error),
        };
    }
    let payload = match parse_sse_json_value(data, malformed_message) {
        Ok(payload) => payload,
        Err(error) => return error,
    };
    let fields =
        provider_error_fields(payload.get("error").filter(|error| error.is_object()).unwrap_or(&payload));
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
        if frames.feed_chunk(chunk, &mut complete, decoder)? {
            return Ok(());
        }
    }
    frames.finish(decoder)
}
