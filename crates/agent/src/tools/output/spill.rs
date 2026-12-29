use std::io::{self, Write};
use std::path::{Path, PathBuf};

use uuid::Uuid;

use crate::shared::FULL_OUTPUT_PREFIX;

const FULL_OUTPUT_ERROR_PREFIX: &str = "Full output could not be saved: ";
const MAX_SPILL_BYTES: usize = 50 * 1024 * 1024;
const SPILL_TRUNCATED_MARKER: &str = "\n[Full output truncated at 50 MiB disk limit]\n";

pub(in crate::tools) fn format_spill_note(path: Option<&str>, error: Option<&str>) -> Option<String> {
    if let Some(error) = error {
        Some(format!("{FULL_OUTPUT_ERROR_PREFIX}{error}"))
    } else {
        path.map(|path| format!("{FULL_OUTPUT_PREFIX}{path}"))
    }
}

pub(in crate::tools) struct SpillOutcome {
    pub(in crate::tools) note: String,
    pub(in crate::tools) path: Option<String>,
}

pub(super) fn spill_note_from_result(result: Result<&SpillWriter, &io::Error>) -> String {
    match result {
        Ok(spill) if spill.truncated => format!(
            "[Full output truncated at 50 MiB disk limit]\n{FULL_OUTPUT_PREFIX}{}",
            spill.path.display()
        ),
        Ok(spill) => format!("{FULL_OUTPUT_PREFIX}{}", spill.path.display()),
        Err(error) => format!("{FULL_OUTPUT_ERROR_PREFIX}{error}"),
    }
}

pub(super) struct SpillWriter {
    pub(super) path: PathBuf,
    file: io::BufWriter<std::fs::File>,
    written: usize,
    truncated: bool,
}

impl SpillWriter {
    pub(super) fn create(root: &Path, initial: &str) -> io::Result<Self> {
        std::fs::create_dir_all(root)?;
        let path = root.join(format!("{}.log", Uuid::new_v4()));
        let file = io::BufWriter::with_capacity(256 * 1024, std::fs::File::create_new(&path)?);
        let mut writer = Self { path, file, written: 0, truncated: false };
        writer.write_bounded(initial)?;
        writer.flush()?;
        Ok(writer)
    }

    pub(super) fn will_write(&self, incoming: usize) -> bool {
        !self.truncated
            && (self.file.buffer().len() + incoming >= self.file.capacity()
                || self.written.saturating_add(incoming) > MAX_SPILL_BYTES)
    }

    pub(super) fn has_buffered_data(&self) -> bool {
        !self.file.buffer().is_empty()
    }

    pub(super) fn write_bounded(&mut self, text: &str) -> io::Result<()> {
        if self.truncated || text.is_empty() {
            return Ok(());
        }
        let remaining = MAX_SPILL_BYTES.saturating_sub(self.written);
        if text.len() <= remaining {
            self.file.write_all(text.as_bytes())?;
            self.written += text.len();
            return Ok(());
        }
        let end = text.floor_char_boundary(remaining);
        if end > 0 {
            self.file.write_all(&text.as_bytes()[..end])?;
            self.written += end;
        }
        self.file.write_all(SPILL_TRUNCATED_MARKER.as_bytes())?;
        self.file.flush()?;
        self.truncated = true;
        Ok(())
    }

    pub(super) fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

pub(in crate::tools) fn spill_to_disk(content: &str, output_directory: &Path) -> SpillOutcome {
    let result = SpillWriter::create(output_directory, content);
    SpillOutcome {
        note: spill_note_from_result(result.as_ref()),
        path: result.ok().map(|spill| spill.path.to_string_lossy().into_owned()),
    }
}
