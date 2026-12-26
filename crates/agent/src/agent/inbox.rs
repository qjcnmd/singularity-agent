use std::{
    borrow::Cow,
    collections::VecDeque,
    fmt::Write as _,
    sync::{Arc, Mutex},
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct LoadedSkill {
    name: String,
    path: String,
    content: String,
}

#[derive(Debug, Clone)]
pub struct UserInput {
    text: String,
    pub(super) images: Vec<crate::image::InputImage>,
    files: Vec<String>,
    annotations: Vec<protocol::MessageAnnotation>,
    skills: Vec<LoadedSkill>,
}

impl UserInput {
    pub fn from_uploads(
        text: String,
        images: Vec<protocol::ImageUpload>,
        files: Vec<String>,
        annotations: Vec<protocol::MessageAnnotation>,
        cwd: &std::path::Path,
        home: &std::path::Path,
    ) -> Result<Self, String> {
        Self::from_uploads_with_retained(text, Vec::new(), images, files, annotations, cwd, home)
    }

    pub fn from_uploads_with_retained(
        text: String,
        mut retained_images: Vec<crate::image::InputImage>,
        images: Vec<protocol::ImageUpload>,
        files: Vec<String>,
        annotations: Vec<protocol::MessageAnnotation>,
        cwd: &std::path::Path,
        home: &std::path::Path,
    ) -> Result<Self, String> {
        let mut clean_annotations = Vec::with_capacity(annotations.len());
        for annotation in annotations {
            let message_id = annotation.message_id.trim().to_owned();
            if message_id.is_empty() {
                return Err("批注缺少目标消息标识。".into());
            }
            let quote = annotation.quote.trim().to_owned();
            if quote.is_empty() {
                return Err("批注引用内容不能为空。".into());
            }
            clean_annotations.push(protocol::MessageAnnotation {
                message_id,
                quote,
                comment: annotation.comment.trim().to_owned(),
            });
        }
        if text.trim().is_empty()
            && retained_images.is_empty()
            && images.is_empty()
            && files.is_empty()
            && clean_annotations.is_empty()
        {
            return Err("输入不能为空。".into());
        }
        let mut seen_files = std::collections::HashSet::new();
        let mut unique_files = Vec::with_capacity(files.len());
        for path in files {
            let file = std::path::Path::new(&path);
            if !file.is_absolute() {
                return Err(format!("附件路径必须是绝对路径：{path}"));
            }
            if !file.is_file() {
                return Err(format!("找不到附件：{path}"));
            }
            if seen_files.insert(path.clone()) {
                unique_files.push(path);
            }
        }
        let skills = load_selected_skills(
            std::iter::once(text.as_str()).chain(clean_annotations.iter().map(|item| item.comment.as_str())),
            cwd,
            home,
        )?;
        for upload in images {
            retained_images.push(crate::image::InputImage::upload(upload)?);
        }
        Ok(Self {
            skills,
            text,
            images: retained_images,
            files: unique_files,
            annotations: clean_annotations,
        })
    }

    fn skill_references(&self) -> Vec<protocol::SkillReference> {
        self.skills
            .iter()
            .map(|skill| protocol::SkillReference {
                name: skill.name.clone(),
                path: skill.path.clone(),
            })
            .collect()
    }

    pub fn into_rewind_message(self) -> crate::session::RewindMessage {
        let (message, display) = self.message();
        crate::session::RewindMessage { message, display, images: self.images }
    }

    pub(crate) fn message(&self) -> (model::Message, Option<crate::session::MessageDisplay>) {
        let model_text = self.model_text();
        let display_text = (model_text != self.text).then(|| self.text.clone());
        let skills = self.skill_references();
        let display = (display_text.is_some()
            || !self.files.is_empty()
            || !self.annotations.is_empty()
            || !skills.is_empty())
        .then(|| crate::session::MessageDisplay::User {
            display_text,
            files: self.files.clone(),
            annotations: self.annotations.clone(),
            skills,
        });
        let mut content = vec![model::ContentBlock::text(model_text)];
        content.extend(self.skills.iter().map(|skill| {
            model::ContentBlock::injected_skill(
                skill.content.clone(),
                skill.name.clone(),
                Some(skill.path.clone()),
            )
        }));
        content.extend(self.images.iter().map(|image| model::ContentBlock::Image(image.attachment.clone())));
        (model::Message::User { content }, display)
    }

    fn model_text(&self) -> String {
        let mut text = String::new();
        if !self.annotations.is_empty() {
            text.push_str("<annotations>");
            for (index, annotation) in self.annotations.iter().enumerate() {
                let _ = write!(
                    text,
                    "\n<annotation index=\"{}\">\n<quote>\n{}\n</quote>",
                    index + 1,
                    escape_annotation_tags(&annotation.quote)
                );
                if !annotation.comment.is_empty() {
                    let _ = write!(
                        text,
                        "\n<comment>\n{}\n</comment>",
                        escape_annotation_tags(&annotation.comment)
                    );
                }
                text.push_str("\n</annotation>");
            }
            text.push_str("\n</annotations>");
        }
        if !self.text.trim().is_empty() {
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(&self.text);
        } else if text.is_empty() {
            text.push_str(&self.text);
        }
        if !self.files.is_empty() {
            if text.trim().is_empty() {
                text.clear();
            } else {
                text.push_str("\n\n");
            }
            text.push_str(
                "<attached-files>\nThe user attached these local file paths. Read them with read when their contents are needed; do not claim to have inspected them before reading.",
            );
            for path in &self.files {
                text.push_str("\n- ");
                text.push_str(&path.replace("</attached-files>", "<\\/attached-files>"));
            }
            text.push_str("\n</attached-files>");
        }
        text
    }
}

fn escape_annotation_tags(text: &str) -> Cow<'_, str> {
    if !text.contains("</") {
        return Cow::Borrowed(text);
    }
    Cow::Owned(
        text.replace("</quote>", "<\\/quote>")
            .replace("</comment>", "<\\/comment>")
            .replace("</annotation>", "<\\/annotation>")
            .replace("</annotations>", "<\\/annotations>"),
    )
}

fn load_selected_skills<'a>(
    texts: impl IntoIterator<Item = &'a str>,
    cwd: &std::path::Path,
    home: &std::path::Path,
) -> Result<Vec<LoadedSkill>, String> {
    let references: Vec<&str> = texts.into_iter().flat_map(extract_skill_references).collect();
    if references.is_empty() {
        return Ok(Vec::new());
    }
    let catalog = app_core::skills::SkillCatalog::discover(cwd, home);
    for diagnostic in &catalog.diagnostics {
        tracing::warn!(%diagnostic, "skill discovery diagnostic");
    }
    let mut selected = std::collections::HashSet::new();
    let mut loaded = Vec::new();
    for name in references {
        let Some(skill) = catalog.skills.iter().find(|skill| skill.user_invocable && skill.name == name)
        else {
            continue;
        };
        if selected.insert(&skill.path) {
            let content = skill.load_instructions()?;
            loaded.push(LoadedSkill {
                name: skill.name.clone(),
                path: app_core::display_path(&skill.path),
                content,
            });
        }
    }
    Ok(loaded)
}

pub(crate) fn extract_skill_references(text: &str) -> Vec<&str> {
    let mut references = Vec::new();
    let mut fence: Option<(u8, usize)> = None;
    for line in text.lines() {
        if let Some((marker, count)) = fence {
            if is_closing_fence(line, marker, count) {
                fence = None;
            }
            continue;
        }
        if let Some(opening) = opening_fence(line) {
            fence = Some(opening);
            continue;
        }
        scan_line_outside_inline_code(line, &mut references);
    }
    references
}

fn opening_fence(line: &str) -> Option<(u8, usize)> {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = trimmed.bytes().take_while(|&b| b == first).count();
    if count < 3 {
        return None;
    }
    if first == b'`' && trimmed[count..].contains('`') {
        return None;
    }
    Some((first, count))
}

fn is_closing_fence(line: &str, marker: u8, min_count: usize) -> bool {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let count = trimmed.bytes().take_while(|&b| b == marker).count();
    count >= min_count && trimmed[count..].trim().is_empty()
}

fn scan_line_outside_inline_code<'a>(line: &'a str, out: &mut Vec<&'a str>) {
    let bytes = line.as_bytes();
    let mut pos = 0usize;
    let mut seg_start = 0usize;
    while pos < bytes.len() {
        if bytes[pos] != b'`' {
            pos += 1;
            continue;
        }
        let ticks = bytes[pos..].iter().take_while(|&&b| b == b'`').count();
        let search_from = pos + ticks;
        if let Some(close_end) = find_closing_backticks(bytes, search_from, ticks) {
            collect_whitespace_skill_tokens(&line[seg_start..pos], seg_start > 0, true, out);
            pos = close_end;
            seg_start = pos;
        } else {
            pos = search_from;
        }
    }
    collect_whitespace_skill_tokens(&line[seg_start..], seg_start > 0, false, out);
}

fn find_closing_backticks(bytes: &[u8], start: usize, ticks: usize) -> Option<usize> {
    let mut pos = start;
    while pos < bytes.len() {
        if bytes[pos] != b'`' {
            pos += 1;
            continue;
        }
        let run = bytes[pos..].iter().take_while(|&&b| b == b'`').count();
        if run == ticks {
            return Some(pos + run);
        }
        pos += run;
    }
    None
}

fn collect_whitespace_skill_tokens<'a>(
    segment: &'a str,
    attached_left: bool,
    attached_right: bool,
    out: &mut Vec<&'a str>,
) {
    if segment.is_empty() {
        return;
    }
    let skip_first = attached_left && segment.chars().next().is_some_and(|ch| !ch.is_whitespace());
    let skip_last = attached_right && segment.chars().next_back().is_some_and(|ch| !ch.is_whitespace());
    let mut words = segment.split_whitespace().peekable();
    let mut is_first = true;
    while let Some(word) = words.next() {
        let is_last = words.peek().is_none();
        let skip = (skip_first && is_first) || (skip_last && is_last);
        is_first = false;
        if !skip
            && let Some(name) = word.strip_prefix('/')
            && !name.is_empty()
            && !name.contains(['/', '\\'])
        {
            out.push(name);
        }
    }
}

#[derive(Debug, Clone)]
pub struct QueuedInput {
    pub(super) input: QueuedInputKind,
    pub(super) message_id: String,
}

#[derive(Debug, Clone)]
pub(super) enum QueuedInputKind {
    Agent(String),
    User {
        input: UserInput,
        anchor: Option<String>,
    },
    Background {
        task_id: String,
    },
}

impl QueuedInput {
    pub fn new(input: UserInput) -> Self {
        Self {
            input: QueuedInputKind::User { input, anchor: None },
            message_id: crate::session::new_entry_id(),
        }
    }

    pub fn background(task_id: String) -> Self {
        Self {
            input: QueuedInputKind::Background { task_id },
            message_id: crate::session::new_entry_id(),
        }
    }

    fn user_input(&self) -> Option<&UserInput> {
        match &self.input {
            QueuedInputKind::User { input, .. } => Some(input),
            QueuedInputKind::Agent(_) | QueuedInputKind::Background { .. } => None,
        }
    }

    fn item_id(&self) -> String {
        crate::session::text_item_id(&self.message_id, 0)
    }
}

#[derive(Debug, Default)]
struct SteeringInbox {
    entries: VecDeque<QueuedInput>,
    deferred: VecDeque<QueuedInput>,
}

#[derive(Debug, Clone, Default)]
pub struct SteeringInboxHandle(Arc<Mutex<SteeringInbox>>, Arc<tokio::sync::Notify>);

impl SteeringInboxHandle {
    pub(super) fn delegate(&self, text: String, anchor: Option<String>) {
        let input = UserInput {
            text,
            images: Vec::new(),
            files: Vec::new(),
            annotations: Vec::new(),
            skills: Vec::new(),
        };
        self.enqueue(QueuedInput {
            input: QueuedInputKind::User { input, anchor },
            message_id: crate::session::new_entry_id(),
        });
    }

    pub fn enqueue(&self, request: QueuedInput) {
        self.lock().entries.push_back(request);
        self.1.notify_one();
    }

    pub(super) fn pending_replies(&self) -> usize {
        self.lock().entries.iter().filter(|entry| entry.user_input().is_some()).count()
    }

    pub(super) async fn wait(&self, previous_replies: Option<usize>) {
        // The current tool owns the only consumer until it returns.
        while previous_replies.map_or_else(|| self.is_empty(), |count| self.pending_replies() <= count) {
            self.1.notified().await;
        }
    }

    pub(super) fn agent_message(&self, id: String, text: String) {
        self.enqueue(QueuedInput {
            input: QueuedInputKind::Agent(text),
            message_id: id,
        });
    }

    pub(super) fn defer_agent_message(&self, id: String, text: String) {
        self.lock().deferred.push_back(QueuedInput {
            input: QueuedInputKind::Agent(text),
            message_id: id,
        });
    }

    pub(super) fn has_message(&self, id: &str) -> bool {
        let inbox = self.lock();
        inbox.entries.iter().chain(&inbox.deferred).any(|entry| entry.message_id == id)
    }

    // Opening history must never start a provider request.
    pub(super) fn restore_deferred(&self) {
        let mut inbox = self.lock();
        let SteeringInbox { entries, deferred } = &mut *inbox;
        deferred.append(entries);
        std::mem::swap(entries, deferred);
    }

    pub fn clear_agent_messages(&self) {
        self.lock().entries.retain(|e| !matches!(e.input, QueuedInputKind::Agent(_)));
    }

    pub fn cancel(&self) {
        self.lock().entries.retain(|entry| entry.user_input().is_none());
    }

    pub(crate) fn clear(&self) {
        *self.lock() = SteeringInbox::default();
    }

    pub fn is_empty(&self) -> bool {
        self.lock().entries.is_empty()
    }

    pub(super) fn first_user(&self) -> Option<(String, Option<String>)> {
        self.lock().entries.iter().find_map(|entry| match &entry.input {
            QueuedInputKind::User { anchor, .. } => Some((entry.message_id.clone(), anchor.clone())),
            _ => None,
        })
    }

    pub fn has_user_input(&self) -> bool {
        self.lock().entries.iter().any(|entry| entry.user_input().is_some())
    }

    pub fn pending_messages(&self) -> Vec<protocol::PendingUserMessage> {
        self.lock()
            .entries
            .iter()
            .filter_map(|request| {
                request.user_input().map(|input| protocol::PendingUserMessage {
                    item_id: request.item_id(),
                    text: input.text.clone(),
                    images: input.images.iter().map(|image| image.attachment.clone()).collect(),
                    files: input.files.clone(),
                    annotations: input.annotations.clone(),
                    skills: input.skill_references(),
                })
            })
            .collect()
    }

    pub fn pending_image(&self, image_id: &str) -> Option<crate::image::InputImage> {
        self.lock()
            .entries
            .iter()
            .filter_map(QueuedInput::user_input)
            .flat_map(|input| &input.images)
            .find(|image| image.attachment.id == image_id)
            .cloned()
    }

    pub(super) fn next(&self) -> Option<QueuedInput> {
        self.lock().entries.front().cloned()
    }

    pub(super) fn confirm_saved(&self, message_id: &str) {
        let mut inbox = self.lock();
        if inbox.entries.front().is_some_and(|entry| entry.message_id == message_id) {
            inbox.entries.pop_front();
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SteeringInbox> {
        self.0.lock().expect("turn inbox lock poisoned")
    }
}
