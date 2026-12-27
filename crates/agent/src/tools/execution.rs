use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::bash;

#[derive(Debug, Default)]
pub(crate) enum ToolOutcomeMeta {
    #[default]
    Plain,
    Read(protocol::ReadSource),
    Edited(protocol::DiffStats),
    Written {
        file_created: bool,
        diff_stats: protocol::DiffStats,
    },
    Background,
}

#[derive(Debug)]
enum ToolOutcome {
    Ok(ToolOutcomeMeta),
    Error,
}

#[derive(Debug, Default)]
struct ToolClearingMeta {
    spill_path: Option<String>,
    bash_status: Option<crate::session::BashStatus>,
    task_header: Option<String>,
}

#[derive(Debug)]
pub(crate) struct ToolExecution {
    content: String,
    injected: Option<Box<model::InjectedBlock>>,
    display: Option<Box<ToolDisplay>>,
    clearing: Option<Box<ToolClearingMeta>>,
    images: Vec<crate::image::InputImage>,
    outcome: ToolOutcome,
    duration_ms: Option<u64>,
    invalidate_prefix: bool,
    pub(crate) mcp_read_only: bool,
}

#[derive(Debug)]
pub(crate) struct ToolDisplay {
    pub output: String,
    pub background_task_id: Option<String>,
}

impl ToolExecution {
    pub(crate) fn text(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            injected: None,
            display: None,
            clearing: None,
            images: Vec::new(),
            outcome: ToolOutcome::Ok(ToolOutcomeMeta::Plain),
            duration_ms: None,
            invalidate_prefix: false,
            mcp_read_only: false,
        }
    }

    pub(crate) fn error(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            injected: None,
            display: None,
            clearing: None,
            images: Vec::new(),
            outcome: ToolOutcome::Error,
            duration_ms: None,
            invalidate_prefix: false,
            mcp_read_only: false,
        }
    }

    pub(crate) fn with_display(mut self, display: ToolDisplay) -> Self {
        self.display = Some(Box::new(display));
        self
    }

    pub(crate) fn with_spill_path(mut self, spill_path: Option<String>) -> Self {
        self.set_spill_path(spill_path);
        self
    }

    pub(crate) fn set_spill_path(&mut self, spill_path: Option<String>) {
        if let Some(path) = spill_path {
            self.clearing.get_or_insert_with(Default::default).spill_path = Some(path);
        }
    }

    pub(crate) fn with_bash_status(mut self, status: crate::session::BashStatus) -> Self {
        self.clearing.get_or_insert_with(Default::default).bash_status = Some(status);
        self
    }

    pub(crate) fn with_task_header(mut self, header: String) -> Self {
        self.clearing.get_or_insert_with(Default::default).task_header = Some(header);
        self
    }

    fn with_outcome_meta(mut self, meta: ToolOutcomeMeta) -> Self {
        if !self.is_error() {
            self.outcome = ToolOutcome::Ok(meta);
        }
        self
    }

    pub(crate) fn with_read_source(self, source: protocol::ReadSource) -> Self {
        self.with_outcome_meta(ToolOutcomeMeta::Read(source))
    }

    pub(crate) fn with_diff_stats(self, diff_stats: protocol::DiffStats) -> Self {
        self.with_outcome_meta(ToolOutcomeMeta::Edited(diff_stats))
    }

    pub(crate) fn with_write_outcome(self, file_created: bool, diff_stats: protocol::DiffStats) -> Self {
        self.with_outcome_meta(ToolOutcomeMeta::Written { file_created, diff_stats })
    }

    pub(crate) fn with_background_yield(self) -> Self {
        self.with_outcome_meta(ToolOutcomeMeta::Background)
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
        self.duration_ms = Some(duration_ms);
    }

    pub(crate) fn push_image(&mut self, image: crate::image::InputImage) {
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
    pub(crate) fn display(&self) -> Option<&ToolDisplay> {
        self.display.as_deref()
    }

    pub(crate) fn into_display_or_content(self) -> String {
        self.display.map_or(self.content, |display| display.output)
    }

    pub(crate) fn take_content(&mut self) -> String {
        std::mem::take(&mut self.content)
    }

    pub(crate) fn with_injected(mut self, injected: model::InjectedBlock) -> Self {
        self.injected = Some(Box::new(injected));
        self
    }

    pub(crate) fn take_injected(&mut self) -> Option<Box<model::InjectedBlock>> {
        self.injected.take()
    }

    pub(crate) fn take_display(&mut self) -> Option<ToolDisplay> {
        self.display.take().map(|display| *display)
    }

    pub(crate) fn take_images(&mut self) -> Vec<crate::image::InputImage> {
        std::mem::take(&mut self.images)
    }

    pub(crate) fn is_error(&self) -> bool {
        matches!(self.outcome, ToolOutcome::Error)
    }

    pub(crate) fn duration_ms(&self) -> Option<u64> {
        self.duration_ms
    }

    pub(crate) fn spill_path(&self) -> Option<&str> {
        self.clearing.as_deref().and_then(|meta| meta.spill_path.as_deref())
    }

    pub(crate) fn bash_status(&self) -> Option<crate::session::BashStatus> {
        self.clearing.as_deref().and_then(|meta| meta.bash_status)
    }

    pub(crate) fn task_header(&self) -> Option<&str> {
        self.clearing.as_deref().and_then(|meta| meta.task_header.as_deref())
    }

    pub(crate) fn read_source(&self) -> Option<protocol::ReadSource> {
        match self.outcome {
            ToolOutcome::Ok(ToolOutcomeMeta::Read(source)) => Some(source),
            _ => None,
        }
    }

    pub(crate) fn file_created(&self) -> Option<bool> {
        match self.outcome {
            ToolOutcome::Ok(ToolOutcomeMeta::Written { file_created, .. }) => Some(file_created),
            _ => None,
        }
    }

    pub(crate) fn diff_stats(&self) -> Option<protocol::DiffStats> {
        match self.outcome {
            ToolOutcome::Ok(
                ToolOutcomeMeta::Edited(diff_stats) | ToolOutcomeMeta::Written { diff_stats, .. },
            ) => Some(diff_stats),
            _ => None,
        }
    }

    pub(crate) fn yielded_to_background(&self) -> bool {
        matches!(self.outcome, ToolOutcome::Ok(ToolOutcomeMeta::Background))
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
