use reqwest::Response;
use serde::de::{self, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use std::borrow::Cow;
use std::fmt;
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

    fn feed_chunk<D: SseStreamDecoder>(
        &mut self,
        chunk: &[u8],
        complete: &mut Vec<u8>,
        decoder: &mut D,
    ) -> Result<bool, ProviderError> {
        if chunk.is_empty() {
            return Ok(false);
        }
        if !chunk.contains(&b'\r') {
            let slice = if self.previous_cr && chunk.first() == Some(&b'\n') {
                &chunk[1..]
            } else {
                chunk
            };
            self.previous_cr = false;
            return self.feed_lf_chunk(slice, decoder);
        }
        self.push_into(chunk, complete).map_err(D::frame_malformed)?;
        for line in complete.split_inclusive(|byte| *byte == b'\n') {
            if self.process_line(line).map_err(D::frame_malformed)? {
                decoder.dispatch_event(self.event_data())?;
                self.clear_event();
                if decoder.protocol_complete() {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn feed_lf_chunk<D: SseStreamDecoder>(
        &mut self,
        chunk: &[u8],
        decoder: &mut D,
    ) -> Result<bool, ProviderError> {
        for segment in chunk.split_inclusive(|byte| *byte == b'\n') {
            let Some(body) = segment.strip_suffix(b"\n") else {
                if self.pending.len().saturating_add(segment.len()) > MAX_SSE_FRAME_BYTES {
                    return Err(D::frame_malformed("event_frame_too_large"));
                }
                self.pending.extend_from_slice(segment);
                continue;
            };
            let ready = if !self.pending.is_empty() {
                if self.pending.len().saturating_add(body.len()) > MAX_SSE_FRAME_BYTES {
                    return Err(D::frame_malformed("event_frame_too_large"));
                }
                self.pending.extend_from_slice(segment);
                let mut pending = std::mem::take(&mut self.pending);
                let res = self.process_line(&pending);
                pending.clear();
                self.pending = pending;
                res.map_err(D::frame_malformed)?
            } else {
                if body.len() > MAX_SSE_FRAME_BYTES {
                    return Err(D::frame_malformed("event_frame_too_large"));
                }
                self.process_line(segment).map_err(D::frame_malformed)?
            };
            if ready {
                decoder.dispatch_event(self.event_data())?;
                self.clear_event();
                if decoder.protocol_complete() {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn finish<D: SseStreamDecoder>(&mut self, decoder: &mut D) -> Result<(), ProviderError> {
        if self.has_trailing_event() {
            decoder.dispatch_event(self.event_data())?;
            self.clear_event();
            if decoder.protocol_complete() {
                return Ok(());
            }
            return Err(decoder.frame_unterminated());
        }
        if self.has_unterminated() {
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

macro_rules! skip_json_scalars_and_seq {
    ($other:expr) => {
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("any JSON value")
        }
        fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
            Ok($other)
        }
        fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
            Ok($other)
        }
        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok($other)
        }
        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok($other)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok($other)
        }
    };
}

macro_rules! skip_json_map {
    ($other:expr) => {
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok($other)
        }
    };
}

#[derive(Default)]
pub(crate) enum OptStr<'a> {
    #[default]
    Other,
    Str(Cow<'a, str>),
}

impl OptStr<'_> {
    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_ref()),
            Self::Other => None,
        }
    }
}

impl<'de: 'a, 'a> de::Deserialize<'de> for OptStr<'a> {
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct OptStrVisitor<'a>(std::marker::PhantomData<&'a ()>);
        impl<'de: 'a, 'a> Visitor<'de> for OptStrVisitor<'a> {
            type Value = OptStr<'a>;
            skip_json_scalars_and_seq!(OptStr::Other);
            skip_json_map!(OptStr::Other);
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(OptStr::Other)
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(OptStr::Other)
            }
            fn visit_borrowed_str<E: de::Error>(self, v: &'de str) -> Result<Self::Value, E> {
                Ok(OptStr::Str(Cow::Borrowed(v)))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(OptStr::Str(Cow::Owned(v.to_owned())))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(OptStr::Str(Cow::Owned(v)))
            }
        }
        deserializer.deserialize_any(OptStrVisitor(std::marker::PhantomData))
    }
}

#[derive(Default)]
pub(crate) enum OptU64 {
    #[default]
    Other,
    Num(u64),
}

impl OptU64 {
    pub(crate) fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Num(n) => Some(*n),
            Self::Other => None,
        }
    }
}

impl<'de> de::Deserialize<'de> for OptU64 {
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct OptU64Visitor;
        impl<'de> Visitor<'de> for OptU64Visitor {
            type Value = OptU64;
            skip_json_scalars_and_seq!(OptU64::Other);
            skip_json_map!(OptU64::Other);
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(OptU64::Num(v))
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(u64::try_from(v).map_or(OptU64::Other, OptU64::Num))
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(OptU64::Other)
            }
        }
        deserializer.deserialize_any(OptU64Visitor)
    }
}

#[derive(Default)]
pub(crate) enum OptObj<T> {
    #[default]
    Other,
    Obj(T),
}

impl<T> OptObj<T> {
    pub(crate) fn as_ref(&self) -> Option<&T> {
        match self {
            Self::Obj(value) => Some(value),
            Self::Other => None,
        }
    }
}

impl<'de, T: de::Deserialize<'de>> de::Deserialize<'de> for OptObj<T> {
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct OptObjVisitor<T>(std::marker::PhantomData<T>);
        impl<'de, T: de::Deserialize<'de>> Visitor<'de> for OptObjVisitor<T> {
            type Value = OptObj<T>;
            skip_json_scalars_and_seq!(OptObj::Other);
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(OptObj::Other)
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(OptObj::Other)
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(OptObj::Other)
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(de::value::MapAccessDeserializer::new(map)).map(OptObj::Obj)
            }
        }
        deserializer.deserialize_any(OptObjVisitor(std::marker::PhantomData))
    }
}

pub(crate) fn is_json_object_bytes(data: &[u8]) -> bool {
    data.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{')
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
        if frames.feed_chunk(chunk, &mut complete, decoder)? {
            return Ok(());
        }
    }
    frames.finish(decoder)
}
