use std::io;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{ChildStderr, ChildStdout};

const PIPE_BUFFER_BYTES: usize = 64 * 1024;

#[derive(Default)]
struct PlainText(String);

impl vte::Perform for PlainText {
    fn print(&mut self, character: char) {
        self.0.push(character);
    }

    fn execute(&mut self, byte: u8) {
        if matches!(byte, b'\t' | b'\n') {
            self.0.push(char::from(byte));
        }
    }
}

pub(super) struct OutputStreams {
    stdout: OutputReader<ChildStdout>,
    stderr: OutputReader<ChildStderr>,
}

impl OutputStreams {
    pub(super) fn new(stdout: ChildStdout, stderr: ChildStderr) -> Self {
        Self {
            stdout: OutputReader::new(stdout, "stdout"),
            stderr: OutputReader::new(stderr, "stderr"),
        }
    }

    pub(super) fn is_open(&self) -> bool {
        !self.stdout.closed || !self.stderr.closed
    }

    pub(super) async fn next(&mut self) -> Option<io::Result<String>> {
        loop {
            let chunk = tokio::select! {
                chunk = self.stdout.next(), if !self.stdout.closed => chunk,
                chunk = self.stderr.next(), if !self.stderr.closed => chunk,
                else => return None,
            };
            if chunk.is_some() {
                return chunk;
            }
        }
    }
}

struct TerminalStripper {
    decoder: Utf8Decoder,
    terminal: vte::Parser,
    ground: bool,
}

impl Default for TerminalStripper {
    fn default() -> Self {
        Self {
            decoder: Utf8Decoder::default(),
            terminal: vte::Parser::new(),
            ground: true,
        }
    }
}

impl TerminalStripper {
    fn push_bytes(&mut self, bytes: &[u8], eof: bool) -> String {
        if self.decoder.pending.is_empty()
            && let Ok(text) = std::str::from_utf8(bytes)
        {
            return self.strip_terminal_str(text);
        }
        let text = self.decoder.decode(bytes, eof);
        self.strip_terminal_str(&text)
    }

    fn strip_terminal_str(&mut self, text: &str) -> String {
        if text.is_empty() {
            return String::new();
        }
        let printable = is_plain_printable(text);
        if !self.ground && printable {
            // In VT500/vte, feeding a printable ASCII byte (0x20..=0x7E) calls `Perform::print`
            // if and only if the parser is currently in Ground state; any active escape/CSI/OSC/DCS
            // state consumes it without calling `print`.
            let first = text.as_bytes()[0];
            if (0x20..=0x7E).contains(&first) {
                let mut probe = GroundProbe { printed: false };
                self.terminal.advance(&mut probe, &[first]);
                if probe.printed {
                    self.ground = true;
                    return strip_cr_with_prefix(first as char, &text[1..]);
                }
                let mut plain = PlainText(String::with_capacity(text.len()));
                self.terminal.advance(&mut plain, &text.as_bytes()[1..]);
                return plain.0;
            }
        }
        if self.ground {
            if printable {
                return strip_cr(text);
            }
            self.ground = memchr::memchr(0x1B, text.as_bytes()).is_none();
        }
        let mut plain = PlainText(String::with_capacity(text.len()));
        self.terminal.advance(&mut plain, text.as_bytes());
        plain.0
    }
}

struct GroundProbe {
    printed: bool,
}

impl vte::Perform for GroundProbe {
    fn print(&mut self, _character: char) {
        self.printed = true;
    }
}

fn is_plain_printable(text: &str) -> bool {
    let mut previous = 0u8;
    text.bytes().all(|byte| {
        let control = (byte < 0x20 && !matches!(byte, b'\t' | b'\n' | b'\r'))
            || byte == 0x7F
            || (previous == 0xC2 && byte <= 0x9F);
        previous = byte;
        !control
    })
}

fn strip_cr(text: &str) -> String {
    let bytes = text.as_bytes();
    let Some(first_cr) = memchr::memchr(b'\r', bytes) else {
        return text.to_owned();
    };
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..first_cr]);
    append_without_cr(&mut out, &text[first_cr + 1..]);
    out
}

fn strip_cr_with_prefix(first: char, rest: &str) -> String {
    let mut out = String::with_capacity(1 + rest.len());
    out.push(first);
    append_without_cr(&mut out, rest);
    out
}

fn append_without_cr(out: &mut String, text: &str) {
    let bytes = text.as_bytes();
    let mut start = 0usize;
    for pos in memchr::memchr_iter(b'\r', bytes) {
        out.push_str(&text[start..pos]);
        start = pos + 1;
    }
    out.push_str(&text[start..]);
}

struct OutputReader<R> {
    reader: R,
    stream: &'static str,
    stripper: TerminalStripper,
    buffer: Vec<u8>,
    closed: bool,
}

impl<R: AsyncRead + Unpin> OutputReader<R> {
    fn new(reader: R, stream: &'static str) -> Self {
        Self {
            reader,
            stream,
            stripper: TerminalStripper::default(),
            buffer: vec![0; PIPE_BUFFER_BYTES],
            closed: false,
        }
    }

    async fn next(&mut self) -> Option<io::Result<String>> {
        while !self.closed {
            match self.reader.read(&mut self.buffer).await {
                Ok(read) => {
                    self.closed = read == 0;
                    let plain = self.stripper.push_bytes(&self.buffer[..read], self.closed);
                    if !plain.is_empty() {
                        return Some(Ok(plain));
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => {
                    self.closed = true;
                    return Some(Err(io::Error::new(
                        error.kind(),
                        format!("failed to read {}: {error}", self.stream),
                    )));
                }
            }
        }
        None
    }
}

#[cfg(test)]
pub(in crate::tools) fn strip_stream_bytes(chunks: &[&[u8]]) -> String {
    let mut stripper = TerminalStripper::default();
    let mut out = String::new();
    for chunk in chunks {
        out.push_str(&stripper.push_bytes(chunk, false));
    }
    out.push_str(&stripper.push_bytes(&[], true));
    out
}

#[derive(Default)]
pub(super) struct Utf8Decoder {
    pending: Vec<u8>,
}

impl Utf8Decoder {
    pub(super) fn decode(&mut self, bytes: &[u8], eof: bool) -> String {
        if self.pending.is_empty()
            && let Ok(text) = std::str::from_utf8(bytes)
        {
            return text.to_owned();
        }
        self.pending.extend_from_slice(bytes);
        let mut output = String::new();
        let mut consumed = 0usize;
        loop {
            match std::str::from_utf8(&self.pending[consumed..]) {
                Ok(text) => {
                    output.push_str(text);
                    consumed = self.pending.len();
                    break;
                }
                Err(error) => {
                    let valid = error.valid_up_to();
                    if valid > 0 {
                        let text = std::str::from_utf8(&self.pending[consumed..consumed + valid])
                            .expect("valid_up_to must describe valid UTF-8");
                        output.push_str(text);
                        consumed += valid;
                    }
                    if let Some(error_len) = error.error_len() {
                        output.push('\u{FFFD}');
                        consumed += error_len;
                    } else {
                        if eof {
                            output.push('\u{FFFD}');
                            consumed = self.pending.len();
                        }
                        break;
                    }
                }
            }
        }
        self.pending.drain(..consumed);
        output
    }
}
