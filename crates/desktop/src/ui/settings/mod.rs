mod mcp;
mod models;
mod sections;
mod skills_instructions;
mod subagents;
#[cfg(test)]
mod tests;
mod widgets;

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use protocol::{
    McpServerInput, McpTransportConfig, ModelConfigurationInput, ProviderApiProtocol,
    ProviderConfigurationInput, RedactedProvider, SkillMetadata,
};
use rune::{Color, Cursor, El, TextEdit, col, el};

use crate::state::AppStore;
use crate::state::copy::format_token_count;
use crate::state::models::{
    capacity_configuration_error, format_capacity_input, parse_capacity, sort_reasoning_variants,
};
use crate::state::prefs::{AccentId, MESSAGE_FONT_SIZE_DEFAULT, ModelPickerStyle, ThemeMode};
use crate::state::workspace::workspace_key;
use crate::theme::{RADIUS_MD, RADIUS_SM, ThemeTokens, color_mix_srgb};

use super::motion::{DUR_FADE, DUR_SMOOTH, DUR_SPRING, EnterAnim, clamp_dt, fast_anim, next_expiry_delay};
use super::primitives::toggle_set;
pub(crate) use super::primitives::{hline, lbl};

pub use sections::settings_modal_view;
pub use widgets::{confirm_dialog_view, protocol_picker_view};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsSection {
    #[default]
    Appearance,
    Models,
    WebSearch,
    Instructions,
    Skills,
    Mcp,
    Subagents,
}

impl SettingsSection {
    pub const ALL: [Self; 7] = [
        Self::Appearance,
        Self::Models,
        Self::WebSearch,
        Self::Instructions,
        Self::Skills,
        Self::Mcp,
        Self::Subagents,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Appearance => "外观",
            Self::Models => "模型",
            Self::WebSearch => "联网搜索",
            Self::Instructions => "自定义指令",
            Self::Skills => "Skills",
            Self::Mcp => "MCP",
            Self::Subagents => "子代理",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum McpTransportKind {
    #[default]
    Stdio,
    Http,
}

#[derive(Debug, Clone)]
pub(crate) struct DiscoveredModels {
    pub(crate) candidates: Vec<String>,
    pub(crate) picked: BTreeSet<String>,
}

#[derive(Debug, Clone)]
pub struct ProviderFormState {
    pub original_id: Option<String>,
    pub credential_configured: bool,
    pub provider_id: TextEdit,
    pub display_name: TextEdit,
    pub base_url: TextEdit,
    pub api_key: TextEdit,
    pub protocol: ProviderApiProtocol,
    pub models: Vec<ModelConfigurationInput>,
    pub failure: Option<String>,
}

impl ProviderFormState {
    pub fn new_blank() -> Self {
        Self {
            original_id: None,
            credential_configured: false,
            provider_id: TextEdit::new(""),
            display_name: TextEdit::new(""),
            base_url: TextEdit::new(""),
            api_key: TextEdit::new(""),
            protocol: ProviderApiProtocol::Messages,
            models: Vec::new(),
            failure: None,
        }
    }

    pub fn from_provider(p: &RedactedProvider) -> Self {
        Self {
            original_id: Some(p.provider_id.clone()),
            credential_configured: p.credential_configured,
            provider_id: TextEdit::new(&p.provider_id),
            display_name: TextEdit::new(p.display_name.as_deref().unwrap_or("")),
            base_url: TextEdit::new(&p.base_url),
            api_key: TextEdit::new(""),
            protocol: p.api_protocol,
            models: p
                .models
                .iter()
                .map(|m| ModelConfigurationInput {
                    model_id: m.model_id.clone(),
                    max_context_tokens: Some(m.max_context_tokens),
                    max_output_tokens: Some(m.max_output_tokens),
                    reasoning_variants: m.reasoning_variants.clone(),
                    icon: m.icon.clone(),
                })
                .collect(),
            failure: None,
        }
    }

    pub(crate) fn configuration(&self, store: &AppStore) -> Result<ProviderConfigurationInput, String> {
        let id = self.provider_id.text.trim();
        if id.is_empty() {
            return Err("请输入提供方 ID。".to_owned());
        }
        if self.original_id.is_none() && store.provider(id).is_some() {
            return Err(format!("提供方 ID “{id}” 已存在。"));
        }
        let base_url = self.base_url.text.trim();
        if base_url.is_empty() {
            return Err("请输入 API 地址。".to_owned());
        }
        Ok(ProviderConfigurationInput {
            provider_id: id.to_owned(),
            display_name: optional_text(&self.display_name),
            api_protocol: self.protocol,
            base_url: base_url.to_owned(),
            models: self.models.clone(),
        })
    }

    pub fn active_id(&self) -> &str {
        self.original_id.as_deref().unwrap_or_else(|| self.provider_id.text.trim())
    }
}

#[derive(Debug, Clone)]
pub struct ModelFormState {
    pub index: Option<usize>,
    pub model_id: TextEdit,
    pub context_text: TextEdit,
    pub output_text: TextEdit,
    pub reasoning_variants: Vec<String>,
    pub icon: Option<String>,
    pub error: Option<String>,
}

impl ModelFormState {
    pub fn new_blank() -> Self {
        Self {
            index: None,
            model_id: TextEdit::new(""),
            context_text: TextEdit::new(""),
            output_text: TextEdit::new(""),
            reasoning_variants: Vec::new(),
            icon: None,
            error: None,
        }
    }

    pub fn from_model(index: usize, m: &ModelConfigurationInput) -> Self {
        Self {
            index: Some(index),
            model_id: TextEdit::new(&m.model_id),
            context_text: TextEdit::new(format_capacity_input(m.max_context_tokens)),
            output_text: TextEdit::new(format_capacity_input(m.max_output_tokens)),
            reasoning_variants: m.reasoning_variants.clone().unwrap_or_default(),
            icon: m.icon.clone(),
            error: None,
        }
    }

    pub(crate) fn apply_to(&mut self, models: &mut Vec<ModelConfigurationInput>) -> Result<(), String> {
        let id = self.model_id.text.trim();
        if id.is_empty() {
            return Err("请输入模型 ID。".to_owned());
        }
        if models.iter().enumerate().any(|(i, m)| Some(i) != self.index && m.model_id == id) {
            return Err(format!("模型 ID “{id}” 已存在。"));
        }
        let max_context_tokens = parse_capacity(&self.context_text.text);
        let max_output_tokens = parse_capacity(&self.output_text.text);
        if let Some(error) = capacity_configuration_error(max_context_tokens, max_output_tokens) {
            return Err(error.to_owned());
        }
        let model = ModelConfigurationInput {
            model_id: id.to_owned(),
            max_context_tokens,
            max_output_tokens,
            reasoning_variants: (!self.reasoning_variants.is_empty())
                .then(|| std::mem::take(&mut self.reasoning_variants)),
            icon: self.icon.take(),
        };
        if let Some(slot) = self.index.and_then(|index| models.get_mut(index)) {
            *slot = model;
        } else {
            models.push(model);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum McpSave {
    Idle,
    Saving(u64),
    Error(String),
}

#[derive(Debug, Clone)]
pub struct McpFormState {
    pub(crate) save: McpSave,
    pub is_new: bool,
    pub server_id: TextEdit,
    pub transport_kind: McpTransportKind,
    pub command: TextEdit,
    pub args_json: TextEdit,
    pub cwd: TextEdit,
    pub env_json: TextEdit,
    pub url: TextEdit,
    pub headers_json: TextEdit,
    pub startup_timeout: TextEdit,
    pub tool_timeout: TextEdit,
}

impl McpFormState {
    pub fn new_blank() -> Self {
        Self {
            save: McpSave::Idle,
            is_new: true,
            server_id: TextEdit::new(""),
            transport_kind: McpTransportKind::Stdio,
            command: TextEdit::new(""),
            args_json: TextEdit::new("[]"),
            cwd: TextEdit::new(""),
            env_json: TextEdit::new("{}"),
            url: TextEdit::new(""),
            headers_json: TextEdit::new("{}"),
            startup_timeout: TextEdit::new("30"),
            tool_timeout: TextEdit::new("120"),
        }
    }

    pub fn from_server(server: &McpServerInput) -> Self {
        let mut f = Self {
            is_new: false,
            server_id: TextEdit::new(&server.server_id),
            startup_timeout: TextEdit::new(server.startup_timeout_sec.to_string()),
            tool_timeout: TextEdit::new(server.tool_timeout_sec.to_string()),
            ..Self::new_blank()
        };
        match &server.transport {
            McpTransportConfig::Stdio { command, args, cwd, env } => {
                f.transport_kind = McpTransportKind::Stdio;
                f.command = TextEdit::new(command);
                f.args_json = TextEdit::new(
                    serde_json::to_string_pretty(args).expect("string lists serialize to JSON"),
                );
                f.cwd = TextEdit::new(cwd.as_deref().unwrap_or(""));
                f.env_json =
                    TextEdit::new(serde_json::to_string_pretty(env).expect("string maps serialize to JSON"));
            }
            McpTransportConfig::Http { url, headers } => {
                f.transport_kind = McpTransportKind::Http;
                f.url = TextEdit::new(url);
                f.headers_json = TextEdit::new(
                    serde_json::to_string_pretty(headers).expect("string maps serialize to JSON"),
                );
            }
        }
        f
    }

    pub(crate) fn input_hash(&self) -> u64 {
        let mut hash = DefaultHasher::new();
        (
            self.transport_kind,
            &self.server_id.text,
            &self.command.text,
            &self.args_json.text,
            &self.cwd.text,
            &self.env_json.text,
            &self.url.text,
            &self.headers_json.text,
            &self.startup_timeout.text,
            &self.tool_timeout.text,
        )
            .hash(&mut hash);
        hash.finish()
    }

    pub(crate) fn take_submission(&mut self, server_id: &str) -> Option<u64> {
        let McpSave::Saving(hash) = self.save else {
            return None;
        };
        self.save = McpSave::Idle;
        (self.server_id.text.trim() == server_id).then_some(hash)
    }

    pub(crate) fn server(&self, store: &AppStore) -> Result<McpServerInput, String> {
        let id = self.server_id.text.trim();
        if id.is_empty() {
            return Err("请输入名称。".to_owned());
        }
        if self.is_new
            && let Some(servers) = store.backend.mcp_servers.get(&store.active_workspace().map(workspace_key))
            && servers.iter().any(|s| s.server.server_id == id)
        {
            return Err("名称已存在。".to_owned());
        }

        let timeout = |field: &TextEdit| field.text.trim().parse::<u64>().ok().filter(|&value| value > 0);
        let startup_timeout_sec = timeout(&self.startup_timeout).ok_or("连接超时须为正整数秒。")?;
        let tool_timeout_sec = timeout(&self.tool_timeout).ok_or("调用超时须为正整数秒。")?;
        let transport = match self.transport_kind {
            McpTransportKind::Stdio => McpTransportConfig::Stdio {
                command: self.command.text.trim().to_owned(),
                args: serde_json::from_str(&self.args_json.text)
                    .map_err(|e| mcp_json_error("参数", "字符串数组", &e))?,
                cwd: optional_text(&self.cwd),
                env: serde_json::from_str(&self.env_json.text)
                    .map_err(|e| mcp_json_error("环境变量", "值为字符串的对象", &e))?,
            },
            McpTransportKind::Http => McpTransportConfig::Http {
                url: self.url.text.trim().to_owned(),
                headers: serde_json::from_str(&self.headers_json.text)
                    .map_err(|e| mcp_json_error("请求头", "值为字符串的对象", &e))?,
            },
        };
        Ok(McpServerInput {
            server_id: id.to_owned(),
            transport,
            startup_timeout_sec,
            tool_timeout_sec,
        })
    }
}

fn mcp_json_error(field: &str, expected: &str, error: &serde_json::Error) -> String {
    if error.is_data() {
        format!("{field}须为{expected}。")
    } else {
        format!("{field} JSON 格式有误（第 {} 行，第 {} 列）。", error.line(), error.column())
    }
}

pub(crate) fn optional_text(field: &TextEdit) -> Option<String> {
    let value = field.text.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

#[derive(Debug, Clone)]
pub enum SettingsAction {
    HoverIcon(String, bool),
    Close,
    SelectSection(SettingsSection),
    SetTheme(ThemeMode),
    SetModelPickerStyle(ModelPickerStyle),
    SetAccent(AccentId),
    SetMessageFontSize(f32),
    CommitFontSize,
    SetStepsDefaultExpanded(bool),
    RefreshModels,
    OpenNewProvider,
    ToggleProvider(String),
    CloseProviderEditor,
    SetProviderProtocol(ProviderApiProtocol),
    ToggleProtocolPicker,
    ProtocolTriggerLayout([f32; 4]),
    DiscoverModels,
    ToggleDiscoveredModel(String),
    AdoptDiscoveredModels,
    CloseDiscoveredModels,
    OpenNewModel,
    EditModel(usize),
    ToggleModelReasoning(String),
    SetModelIcon(Option<String>),
    ConfirmModelEditor,
    CloseModelEditor,
    RemoveModel(usize),
    SaveProvider,
    RequestRemoveProvider(RedactedProvider),
    ConfirmRemoveProvider,
    CancelRemoveProvider,
    ToggleClearWebSearchKey,
    EditSubagents(Box<protocol::SubagentSettings>),
    SaveWebSearch,
    ToggleMcpServer(String),
    OpenNewMcp,
    EditMcp(McpServerInput),
    SetMcpTransportKind(McpTransportKind),
    SaveMcp,
    CloseMcpEditor,
    RequestRemoveMcp(McpServerInput),
    ConfirmRemoveMcp,
    CancelRemoveMcp,
    ReconnectMcp(String),
    RetryLoadMcp,
    RefreshSkills,
    SelectSkill(SkillMetadata),
    BackToSkills,
    ToggleSkillSource,
    RetrySkillDetail,
    SelectInstructionsTarget(Option<String>),
    SaveInstructions,
}

#[derive(Debug, Clone)]
pub struct InstructionDraft {
    pub editor: TextEdit,
    pub(crate) saved: String,
}

#[derive(Debug, Clone)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "flat independent UI/persisted flags; nesting adds indirection"
)]
pub struct SettingsUi {
    pub hovered_icon: Option<String>,
    pub icon_motion: EnterAnim,
    pub active_section: SettingsSection,
    pub font_size_edit: TextEdit,
    pub last_synced_font_size: f32,
    pub web_search_url: TextEdit,
    pub web_search_key: TextEdit,
    pub web_search_clear_key: bool,
    pub provider_editor: Option<ProviderFormState>,
    pub provider_confirm_remove: Option<RedactedProvider>,
    pub model_editor: Option<ModelFormState>,
    pub(crate) discovered_models: Option<DiscoveredModels>,
    pub protocol_picker_open: bool,
    pub protocol_trigger_rect: Option<[f32; 4]>,
    pub mcp_expanded_id: Option<String>,
    pub(crate) mcp_list_error: Option<String>,
    pub mcp_editor: Option<McpFormState>,
    pub mcp_confirm_remove: Option<McpServerInput>,
    pub mcp_poll_next_at: Option<f64>,
    pub skill_search: TextEdit,
    pub skill_show_source: bool,
    pub skill_loading: bool,
    pub skill_spin_sec: f32,
    pub skill_error: Option<String>,
    pub instructions_target: Option<String>,
    pub instructions_drafts: BTreeMap<Option<String>, InstructionDraft>,
    pub skill_detail_enter: EnterAnim,
    pub instructions_enter: EnterAnim,
    pub sub_dialog_enter: EnterAnim,
}

impl Default for SettingsUi {
    fn default() -> Self {
        Self {
            active_section: SettingsSection::Appearance,
            font_size_edit: TextEdit::new(format_font_size(MESSAGE_FONT_SIZE_DEFAULT)),
            last_synced_font_size: MESSAGE_FONT_SIZE_DEFAULT,
            web_search_url: TextEdit::new(""),
            web_search_key: TextEdit::new(""),
            web_search_clear_key: false,
            provider_editor: None,
            provider_confirm_remove: None,
            model_editor: None,
            discovered_models: None,
            protocol_picker_open: false,
            protocol_trigger_rect: None,
            mcp_expanded_id: None,
            mcp_list_error: None,
            mcp_editor: None,
            mcp_confirm_remove: None,
            mcp_poll_next_at: None,
            skill_search: TextEdit::new(""),
            skill_show_source: false,
            skill_loading: false,
            skill_spin_sec: 0.0,
            skill_error: None,
            instructions_target: None,
            instructions_drafts: BTreeMap::new(),
            skill_detail_enter: EnterAnim::settled(DUR_SMOOTH),
            instructions_enter: EnterAnim::settled(DUR_FADE),
            hovered_icon: None,
            icon_motion: EnterAnim::settled(f64::from(super::activity_icons::HOVER_SEC)),
            sub_dialog_enter: EnterAnim::settled(DUR_SPRING),
        }
    }
}

impl SettingsUi {
    fn icon_row<S: 'static>(
        &self,
        row: El,
        key: String,
        icon: super::activity_icons::ActivityIcon,
        tokens: &ThemeTokens,
        action: impl Fn(&mut S, SettingsAction) + 'static,
    ) -> El {
        let row = row.key(key.clone()).gap(9.0);
        let active = self.hovered_icon.as_ref() == Some(&key) && self.icon_motion.is_active();
        let progress = if active { self.icon_motion.progress() } else { 1.0 };
        let glyph = super::activity_icons::hover_icon(icon, 16.0, tokens.ink_soft, progress);
        row.on_hover_change(move |s: &mut S, over, _| action(s, SettingsAction::HoverIcon(key.clone(), over)))
            .child(glyph)
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
    )]
    pub fn tick(&mut self, dt: f64, open: bool, rm: bool) -> bool {
        if !open {
            return false;
        }
        let mut active = self.skill_detail_enter.tick_with_reduced(dt, rm);
        active |= self.instructions_enter.tick_with_reduced(dt, rm);
        active |= self.icon_motion.tick_with_reduced(dt, rm);
        active |= self.sub_dialog_enter.tick_with_reduced(dt, rm);
        if self.skill_loading && !rm {
            self.skill_spin_sec = (self.skill_spin_sec + clamp_dt(dt) as f32) % 0.8;
            active = true;
        } else {
            self.skill_spin_sec = 0.0;
        }
        active
    }

    pub fn next_timer_delay(&self, clock_sec: f64) -> Option<std::time::Duration> {
        next_expiry_delay(&[self.mcp_poll_next_at], clock_sec)
    }

    pub(crate) fn sync_font_size(&mut self, size: f32) {
        self.last_synced_font_size = size;
        self.font_size_edit = TextEdit::new(format_font_size(size));
    }

    pub fn sync_from_store(&mut self, store: &AppStore) {
        let cur_fs = store.backend.prefs.message_font_size;
        if (self.last_synced_font_size - cur_fs).abs() > 1e-3 {
            self.sync_font_size(cur_fs);
        }
        if let Some(catalog) = store.model_catalog()
            && self.web_search_url.text.is_empty()
            && !catalog.web_search.base_url.is_empty()
        {
            self.web_search_url = TextEdit::new(&catalog.web_search.base_url);
        }
    }

    pub(crate) fn instructions_key(&self) -> Option<String> {
        self.instructions_target.as_deref().map(workspace_key)
    }

    pub(crate) fn sync_instruction_draft(&mut self, store: &AppStore) {
        let key = self.instructions_key();
        if let Some(doc) = store.backend.instructions.get(&key) {
            self.ensure_instruction_draft(key, &doc.content);
        }
    }

    pub fn ensure_instruction_draft(&mut self, key: Option<String>, saved_content: &str) {
        let draft = self.instructions_drafts.entry(key).or_insert_with(|| InstructionDraft {
            editor: TextEdit::new(saved_content),
            saved: saved_content.to_owned(),
        });
        if draft.saved != saved_content {
            if draft.editor.text == draft.saved {
                draft.editor = TextEdit::new(saved_content);
            }
            saved_content.clone_into(&mut draft.saved);
        }
    }

    pub(crate) fn open_mcp_editor(&mut self, form: McpFormState) {
        self.mcp_list_error = None;
        self.sub_dialog_enter.restart();
        self.mcp_editor = Some(form);
    }

    pub fn toggle_mcp_expanded(&mut self, server_id: &str) {
        self.mcp_expanded_id = if self.mcp_expanded_id.as_deref() == Some(server_id) {
            None
        } else {
            Some(server_id.to_owned())
        };
    }

    pub(crate) fn invalidate_discovery_if_changed(&self, store: &mut AppStore) -> bool {
        store
            .pending
            .discovery
            .take_if(|req| {
                self.provider_editor.as_ref().is_none_or(|form| {
                    req.provider_id != form.provider_id.text.trim()
                        || req.protocol != form.protocol
                        || req.base_url != form.base_url.text.trim()
                        || req.api_key_hash != crate::state::content_hash(form.api_key.text.trim())
                })
            })
            .is_some()
    }

    pub fn toggle_discovered(&mut self, model_id: &str) {
        if let Some(models) = &mut self.discovered_models {
            toggle_set(&mut models.picked, model_id);
        }
    }

    pub fn adopt_discovered(&mut self) {
        let (Some(models), Some(form)) = (self.discovered_models.take(), self.provider_editor.as_mut())
        else {
            return;
        };
        for id in models.candidates {
            if models.picked.contains(&id) && !form.models.iter().any(|m| m.model_id.trim() == id) {
                form.models.push(ModelConfigurationInput {
                    model_id: id,
                    max_context_tokens: None,
                    max_output_tokens: None,
                    reasoning_variants: None,
                    icon: None,
                });
            }
        }
    }
}

pub fn format_font_size(size: f32) -> String {
    let s = format!("{size:.1}");
    s.strip_suffix(".0").unwrap_or(&s).to_owned()
}

pub(crate) fn format_model_summary(m: &ModelConfigurationInput) -> String {
    let mut parts = Vec::new();
    if let Some(ctx) = m.max_context_tokens {
        parts.push(format!("{} 上下文", format_token_count(u64::from(ctx))));
    }
    if let Some(v) = m.reasoning_variants.as_ref().filter(|v| !v.is_empty()) {
        parts.push(sort_reasoning_variants(v).join(" / "));
    }
    parts.join(" · ")
}

pub(crate) fn field_col(label: &'static str, control: El, tokens: &ThemeTokens) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(lbl(label, 12.5, 400.0, 16.0, tokens.ink_soft))
        .child(control)
}
pub(crate) fn text_btn<S: 'static>(
    label: &'static str,
    color: Color,
    hover: Color,
    disabled: bool,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let el_btn = el()
        .role("button")
        .label(label)
        .h(28.0)
        .px(8.0)
        .radius(RADIUS_SM)
        .center()
        .child(lbl(label, 12.5, 400.0, 14.0, color));
    if disabled {
        el_btn.opacity(0.45)
    } else {
        el_btn.cursor(Cursor::Pointer).hover_fill(hover).on_press(on_press)
    }
}
pub(crate) fn settings_error_retry<S: 'static>(
    error: &str,
    retry_label: &'static str,
    tokens: &ThemeTokens,
    on_retry: impl Fn(&mut S) + 'static,
) -> El {
    rune::row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(lbl(error, 12.5, 400.0, 17.0, tokens.danger_ink).grow(1.0).min_w(0.0).wrap_anywhere())
        .child(text_btn(retry_label, tokens.accent_ink, tokens.soft_fill, false, on_retry).shrink_by(0.0))
}
pub(crate) fn settings_card(rows: Vec<El>, tokens: &ThemeTokens) -> El {
    let mut card = col().w_full();
    for (idx, r) in rows.into_iter().enumerate() {
        if idx > 0 {
            card = card.child(hline(tokens.line));
        }
        card = card.child(r);
    }
    card
}
pub(crate) fn action_btn<S: 'static>(
    label: &'static str,
    bg: Color,
    fg: Color,
    border: Option<Color>,
    disabled: bool,
    hover: Option<Color>,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let mut btn = el()
        .role("button")
        .label(label)
        .h(32.0)
        .px(14.0)
        .radius(RADIUS_MD)
        .fill(bg)
        .center()
        .child(lbl(label, 13.0, if border.is_some() { 400.0 } else { 500.0 }, 14.0, fg));
    if let Some(bc) = border {
        btn = btn.border(1.0, bc);
    }
    if disabled {
        return btn.opacity(0.48);
    }
    btn = btn.cursor(Cursor::Pointer).press_scale(0.97).on_press(on_press);
    match hover {
        Some(h) => btn.hover_fill(h),
        None => btn,
    }
}
pub(crate) fn primary_button<S: 'static>(
    label: &'static str,
    disabled: bool,
    tokens: &ThemeTokens,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    action_btn(
        label,
        tokens.accent,
        tokens.ink_on_accent,
        None,
        disabled,
        Some(color_mix_srgb(tokens.accent, Color::BLACK, 0.9)),
        on_press,
    )
}
pub(crate) fn secondary_button<S: 'static>(
    label: &'static str,
    disabled: bool,
    tokens: &ThemeTokens,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    action_btn(
        label,
        tokens.card,
        tokens.ink,
        Some(tokens.line_strong),
        disabled,
        Some(tokens.soft_fill),
        on_press,
    )
}
pub(crate) fn danger_button<S: 'static>(
    label: &'static str,
    disabled: bool,
    tokens: &ThemeTokens,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    action_btn(
        label,
        tokens.danger,
        Color::WHITE,
        None,
        disabled,
        Some(color_mix_srgb(tokens.danger, Color::BLACK, 0.14)),
        on_press,
    )
}
