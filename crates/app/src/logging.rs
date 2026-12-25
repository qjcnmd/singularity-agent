use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use app_core::identity::{APP_SLUG, LOG_ENV_VAR, LOG_FILE_NAME};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;

const LOG_DIR_NAME: &str = "logs";
const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;
const ROTATE_RETRY_BACKOFF_BYTES: u64 = 256 * 1024;
const MAX_ARCHIVES: usize = 3;

const DEFAULT_FILTER: &str = "info,hyper=warn,reqwest=warn,rustls=warn,rmcp=warn";

pub(crate) fn init(home: &Path) {
    let dir = home.join(LOG_DIR_NAME);
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let writer = RollingLogWriter::new(dir.join(LOG_FILE_NAME));
    let filter = EnvFilter::try_from_env(LOG_ENV_VAR)
        .or_else(|_| EnvFilter::try_from_default_env())
        .unwrap_or_else(|_| EnvFilter::new(DEFAULT_FILTER));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_target(true)
        .with_writer(writer)
        .try_init();
}

struct RollingLogWriter(Mutex<RollingState>);

struct RollingState {
    path: PathBuf,
    file: Option<File>,
    size: u64,
    next_rotate_at: u64,
}

impl RollingLogWriter {
    fn new(path: PathBuf) -> Self {
        let mut state = RollingState {
            path,
            file: None,
            size: 0,
            next_rotate_at: MAX_LOG_BYTES,
        };
        state.reopen_append();
        Self(Mutex::new(state))
    }
}

impl RollingState {
    fn reopen_append(&mut self) {
        self.file = OpenOptions::new().create(true).append(true).open(&self.path).ok();
        self.size = fs::metadata(&self.path).map_or(0, |meta| meta.len());
    }

    fn rotate_if_needed(&mut self, incoming: usize) {
        if self.size.saturating_add(incoming as u64) <= self.next_rotate_at {
            return;
        }
        self.file.take();
        let staging = self.path.with_extension("log.rotating");
        let _ = fs::remove_file(&staging);
        if fs::rename(&self.path, &staging).is_ok() {
            for index in (1..=MAX_ARCHIVES).rev() {
                let target = archive_path(&self.path, index);
                if index == MAX_ARCHIVES {
                    let _ = fs::remove_file(&target);
                } else {
                    let next = archive_path(&self.path, index + 1);
                    let _ = fs::rename(&target, &next);
                }
            }
            if fs::rename(&staging, archive_path(&self.path, 1)).is_ok() {
                self.file = OpenOptions::new().create(true).truncate(true).write(true).open(&self.path).ok();
                self.size = 0;
                self.next_rotate_at = MAX_LOG_BYTES;
                return;
            }
            let _ = fs::rename(&staging, &self.path);
        }
        self.reopen_append();
        self.next_rotate_at = self.size.saturating_add(ROTATE_RETRY_BACKOFF_BYTES);
    }

    fn write_bytes(&mut self, buf: &[u8]) {
        if self.file.is_none() {
            self.reopen_append();
            if self.size < MAX_LOG_BYTES {
                self.next_rotate_at = MAX_LOG_BYTES;
            }
        }
        self.rotate_if_needed(buf.len());
        if let Some(file) = &mut self.file {
            if file.write_all(buf).is_ok() {
                self.size = self.size.saturating_add(buf.len() as u64);
            } else {
                self.file = None;
            }
        }
    }
}

fn archive_path(base: &Path, index: usize) -> PathBuf {
    let stem = base.file_stem().and_then(|s| s.to_str()).unwrap_or(APP_SLUG);
    let ext = base.extension().and_then(|s| s.to_str()).unwrap_or("log");
    base.with_file_name(format!("{stem}.{index}.{ext}"))
}

struct LineLogWriter<'a> {
    target: &'a RollingLogWriter,
    buf: Vec<u8>,
}

impl Write for LineLogWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.buf.is_empty() {
            if let Ok(mut state) = self.target.0.lock() {
                state.write_bytes(&self.buf);
            }
            self.buf.clear();
        }
        Ok(())
    }
}

impl Drop for LineLogWriter<'_> {
    fn drop(&mut self) {
        if !self.buf.is_empty()
            && let Ok(mut state) = self.target.0.lock()
        {
            state.write_bytes(&self.buf);
        }
    }
}

impl<'a> MakeWriter<'a> for RollingLogWriter {
    type Writer = LineLogWriter<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        LineLogWriter {
            target: self,
            buf: Vec::with_capacity(256),
        }
    }
}
