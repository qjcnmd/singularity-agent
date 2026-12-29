use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::bash;
use crate::image::InputImage;
use crate::session::ToolDisplayRecord;
use model::ContentBlock;

#[derive(Debug, Default)]
enum ToolOutcome {
    #[default]
    Plain,
    Error,
    Read(protocol::ReadSource),
    FileChange {
        file_created: Option<bool>,
        diff_stats: protocol::DiffStats,
    },
    Background,
}

#[derive(Debug, Default)]
pub(crate) struct ToolExecution {
    content: String,
    injected: Option<Box<model::InjectedBlock>>,
    display: Option<Box<ToolDisplayRecord>>,
    images: Vec<InputImage>,
    outcome: ToolOutcome,
    invalidate_prefix: bool,
}

impl ToolExecution {
    pub(crate) fn text(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            ..Self::default()
        }
    }

    pub(crate) fn error(content: impl Into<String>) -> Self {
        Self {
            outcome: ToolOutcome::Error,
            ..Self::text(content)
        }
    }

    pub(super) fn read(content: String, source: protocol::ReadSource) -> Self {
        Self {
            content,
            outcome: ToolOutcome::Read(source),
            ..Self::default()
        }
    }

    pub(super) fn file_change(
        content: String,
        output: String,
        file_created: Option<bool>,
        diff_stats: protocol::DiffStats,
    ) -> Self {
        Self {
            content,
            outcome: ToolOutcome::FileChange { file_created, diff_stats },
            ..Self::default()
        }
        .with_display(output, None)
    }

    fn display_mut(&mut self) -> &mut ToolDisplayRecord {
        self.display.get_or_insert_default()
    }

    pub(super) fn with_display(mut self, output: String, background_task_id: Option<String>) -> Self {
        let record = self.display_mut();
        record.output = Some(output);
        record.background_task_id = background_task_id;
        self
    }

    pub(super) fn with_spill_path(mut self, spill_path: Option<String>) -> Self {
        self.set_spill_path(spill_path);
        self
    }

    pub(super) fn set_spill_path(&mut self, spill_path: Option<String>) {
        if let Some(path) = spill_path {
            self.display_mut().spill_path = Some(path);
        }
    }

    pub(super) fn with_bash_status(mut self, status: crate::session::BashStatus) -> Self {
        self.display_mut().bash_status = Some(status);
        self
    }

    pub(super) fn with_task_header(mut self, header: String) -> Self {
        self.display_mut().task_header = Some(header);
        self
    }

    pub(super) fn with_background_yield(mut self) -> Self {
        if !self.is_error() {
            self.outcome = ToolOutcome::Background;
        }
        self
    }

    pub(crate) fn mark_error(&mut self) {
        self.outcome = ToolOutcome::Error;
    }

    pub(crate) fn mark_invalidate_prefix(&mut self) {
        self.invalidate_prefix = true;
    }

    pub(crate) fn should_invalidate_prefix(&self) -> bool {
        self.invalidate_prefix
    }

    pub(crate) fn set_duration_ms(&mut self, duration_ms: u64) {
        self.display_mut().duration_ms = Some(duration_ms);
    }

    pub(crate) fn push_image(&mut self, image: InputImage) {
        self.images.push(image);
    }

    pub(crate) fn append_content(&mut self, suffix: &str) {
        self.content.push_str(suffix);
    }

    pub(crate) fn replace_content(&mut self, content: String) {
        self.content = content;
    }

    pub(crate) fn content(&self) -> &str {
        &self.content
    }

    #[cfg(test)]
    pub(super) fn display(&self) -> Option<&ToolDisplayRecord> {
        self.display.as_deref()
    }

    pub(super) fn into_display_or_content(self) -> String {
        self.display.and_then(|record| record.output).unwrap_or(self.content)
    }

    pub(crate) fn with_injected(mut self, injected: model::InjectedBlock) -> Self {
        self.injected = Some(Box::new(injected));
        self
    }

    pub(super) fn take_images(&mut self) -> Vec<InputImage> {
        std::mem::take(&mut self.images)
    }

    pub(crate) fn is_error(&self) -> bool {
        matches!(self.outcome, ToolOutcome::Error)
    }

    pub(super) fn duration_ms(&self) -> Option<u64> {
        self.display.as_ref().and_then(|record| record.duration_ms)
    }

    #[cfg(test)]
    pub(super) fn spill_path(&self) -> Option<&str> {
        self.display()?.spill_path.as_deref()
    }

    pub(crate) fn yielded_to_background(&self) -> bool {
        matches!(self.outcome, ToolOutcome::Background)
    }

    pub(crate) fn into_message_parts(self) -> (ContentBlock, Option<ToolDisplayRecord>, Vec<InputImage>) {
        let mut display = self.display.map(|record| *record);
        if let Some(record) = &mut display
            && record.output.as_ref() == Some(&self.content)
        {
            record.output = None;
        }
        let mut block = ContentBlock::text(self.content);
        if let Some(injected) = self.injected {
            block = block.with_injection(*injected);
        }
        match self.outcome {
            ToolOutcome::Read(source) => display.get_or_insert_default().read_source = Some(source),
            ToolOutcome::FileChange { file_created, diff_stats } => {
                let record = display.get_or_insert_default();
                record.file_created = file_created;
                record.diff_stats = Some(diff_stats);
            }
            ToolOutcome::Plain | ToolOutcome::Error | ToolOutcome::Background => {}
        }
        (block, display, self.images)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutputBudget {
    Model,
    Sandbox { max_bytes: usize },
}

#[derive(Clone)]
pub(crate) struct ToolContext {
    pub cwd: std::path::PathBuf,
    pub output_directory: std::path::PathBuf,
    pub output_budget: OutputBudget,
    pub signal: CancellationToken,
    pub bash_tasks: Arc<bash::BashTasks>,
    pub file_reads: Arc<super::FileReadTracker>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ToolConcurrency {
    Parallel,
    PathRead(String),
    WorkspaceRead,
    PathWrite(String),
    Serial,
    GlobalBarrier,
}

impl ToolConcurrency {
    pub(crate) const fn is_read_only(&self) -> bool {
        matches!(self, Self::Parallel | Self::PathRead(_) | Self::WorkspaceRead)
    }

    pub(crate) fn is_compatible_with(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::GlobalBarrier, _) | (_, Self::GlobalBarrier) => false,
            (Self::Parallel, _) | (_, Self::Parallel) => true,
            (Self::Serial, Self::Serial) => false,
            (Self::Serial, _) | (_, Self::Serial) => true,
            (Self::PathWrite(pa), Self::PathWrite(pb)) => pa != pb,
            (Self::PathWrite(pw), Self::PathRead(pr)) | (Self::PathRead(pr), Self::PathWrite(pw)) => pw != pr,
            (Self::PathWrite(_), Self::WorkspaceRead) | (Self::WorkspaceRead, Self::PathWrite(_)) => false,
            (Self::PathRead(_) | Self::WorkspaceRead, Self::PathRead(_) | Self::WorkspaceRead) => true,
        }
    }
}
