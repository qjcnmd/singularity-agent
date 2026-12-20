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
    /// The terminal parser leaves its ground state only on ESC, so this stays true until one reaches it.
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
        if self.ground {
            let mut previous = 0u8;
            let printable = text.bytes().all(|byte| {
                // C0 controls other than tab/newline/CR, DEL, or a C1 control encoded as 0xC2 0x80..=0x9F.
                let control = (byte < 0x20 && !matches!(byte, b'\t' | b'\n' | b'\r'))
                    || byte == 0x7F
                    || (previous == 0xC2 && byte <= 0x9F);
                previous = byte;
                !control
            });
            if printable {
                // In the ground state the parser prints every other character verbatim and drops carriage returns.
                let bytes = text.as_bytes();
                let Some(first_cr) = memchr::memchr(b'\r', bytes) else {
                    return text.to_owned();
                };
                let mut out = String::with_capacity(text.len());
                out.push_str(&text[..first_cr]);
                let base = first_cr + 1;
                let mut start = base;
                for pos in memchr::memchr_iter(b'\r', &bytes[base..]) {
                    let abs = base + pos;
                    out.push_str(&text[start..abs]);
                    start = abs + 1;
                }
                out.push_str(&text[start..]);
                return out;
            }
            self.ground = memchr::memchr(0x1B, text.as_bytes()).is_none();
        }
        let mut plain = PlainText::default();
        self.terminal.advance(&mut plain, text.as_bytes());
        plain.0
    }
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
