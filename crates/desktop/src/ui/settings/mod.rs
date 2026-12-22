//! Settings modal (`860 x 630`, `184px` left sidebar) with Appearance, Models,
//! Web Search, Instructions, Skills, and MCP tabs.
//!
//! Mirrors `Settings.tsx` and `settings.css`. Sub-pages, provider/model editors,
//! protocol picker, and reusable dialogs live in `settings_tabs.rs`.

mod mcp;
mod models;
mod sections;
mod skills_instructions;
#[cfg(test)]
mod tests;
mod widgets;

use std::collections::{BTreeMap, BTreeSet};

use protocol::{
    McpServerInput, McpTransportConfig, ModelConfigurationInput, ProviderApiProtocol, RedactedProvider,
    SkillMetadata,
};
use rune::{Color, Cursor, El, TextEdit, col, el};

use crate::state::copy::format_token_count;
use crate::state::models::{format_capacity_input, sort_reasoning_variants};
use crate::state::prefs::{AccentId, ModelPickerStyle, ThemeMode};
use crate::state::{AppStore, PendingAction};
use crate::theme::{RADIUS_MD, RADIUS_SM, ThemeTokens, apply_shadows, color_mix_srgb};

use super::motion::{
    DUR_FADE, DUR_SMOOTH, DUR_SPRING, EnterAnim, SlidingPill, TimedFlag, apply_modal_enter,
    apply_slide_y_enter, clamp_dt, fast_anim, next_expiry_delay,
};
use super::primitives::toggle_set;
pub(crate) use super::primitives::{hline, lbl};

pub use sections::settings_modal_view;
pub use widgets::{confirm_dialog_view, dialog_shell, protocol_picker_view};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsSection {
    #[default]
    Appearance,
    Models,
    WebSearch,
    Instructions,
    Skills,
    Mcp,
}

impl SettingsSection {
    pub const ALL: [Self; 6] = [
        Self::Appearance,
        Self::Models,
        Self::WebSearch,
        Self::Instructions,
        Self::Skills,
        Self::Mcp,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Appearance => "外观",
            Self::Models => "模型",
            Self::WebSearch => "联网搜索",
            Self::Instructions => "自定义指令",
            Self::Skills => "Skills",
            Self::Mcp => "MCP",
        }
    }

    pub const fn index(self) -> usize {
        match self {
            Self::Appearance => 0,
            Self::Models => 1,
            Self::WebSearch => 2,
            Self::Instructions => 3,
            Self::Skills => 4,
            Self::Mcp => 5,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum McpTransportKind {
    #[default]
    Stdio,
    Http,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoverFingerprint {
    provider_id: String,
    protocol: ProviderApiProtocol,
    base_url: String,
    api_key_hash: u64,
}

#[derive(Debug, Clone)]
pub struct ProviderFormState {
    pub is_new: bool,
    pub original_id: Option<String>,
    pub credential_configured: bool,
    pub provider_id: TextEdit,
    pub display_name: TextEdit,
    pub base_url: TextEdit,
    pub api_key: TextEdit,
    pub protocol: ProviderApiProtocol,
    pub models: Vec<ModelConfigurationInput>,
    pub fetching: bool,
    pub discover_seq: Option<u64>,
    pub discover_fingerprint: Option<DiscoverFingerprint>,
    pub failure: Option<String>,
}

impl ProviderFormState {
    pub fn new_blank() -> Self {
        Self {
            is_new: true,
            original_id: None,
            credential_configured: false,
            provider_id: TextEdit::new(""),
            display_name: TextEdit::new(""),
            base_url: TextEdit::new(""),
            api_key: TextEdit::new(""),
            protocol: ProviderApiProtocol::Messages,
            models: Vec::new(),
            fetching: false,
            discover_seq: None,
            discover_fingerprint: None,
            failure: None,
        }
    }

    pub fn from_provider(p: &RedactedProvider) -> Self {
        Self {
            is_new: false,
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
                })
                .collect(),
            fetching: false,
            discover_seq: None,
            discover_fingerprint: None,
            failure: None,
        }
    }

    pub fn active_id(&self) -> &str {
        self.original_id.as_deref().unwrap_or_else(|| self.provider_id.text.trim())
    }

    /// Computes a non-reversible fingerprint of discovery inputs without copying plaintext secrets.
    pub fn current_discover_fingerprint(&self) -> DiscoverFingerprint {
        DiscoverFingerprint {
            provider_id: self.provider_id.text.trim().to_owned(),
            protocol: self.protocol,
            base_url: self.base_url.text.trim().to_owned(),
            api_key_hash: super::image_content_hash(self.api_key.text.trim()),
        }
    }

    pub fn begin_discovery(&mut self, seq: u64) {
        self.fetching = true;
        self.failure = None;
        self.discover_seq = Some(seq);
        self.discover_fingerprint = Some(self.current_discover_fingerprint());
    }

    pub fn clear_discovery(&mut self) {
        self.fetching = false;
        self.discover_seq = None;
        self.discover_fingerprint = None;
    }

    pub fn invalidate_discovery_if_changed(&mut self, store: &mut AppStore) -> bool {
        if !self.fetching {
            return false;
        }
        let current = self.current_discover_fingerprint();
        if self.discover_fingerprint.as_ref() != Some(&current) {
            self.clear_discovery();
            store.cancel_discover_models();
            return true;
        }
        false
    }
}

#[derive(Debug, Clone)]
pub struct ModelFormState {
    pub index: Option<usize>,
    pub model_id: TextEdit,
    pub context_text: TextEdit,
    pub output_text: TextEdit,
    pub reasoning_variants: Vec<String>,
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
            error: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct McpFormState {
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
    pub error: Option<String>,
}

impl McpFormState {
    pub fn new_blank() -> Self {
        Self {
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
            error: None,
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
                f.args_json =
                    TextEdit::new(serde_json::to_string_pretty(args).unwrap_or_else(|_| "[]".into()));
                f.cwd = TextEdit::new(cwd.as_deref().unwrap_or(""));
                f.env_json = TextEdit::new(serde_json::to_string_pretty(env).unwrap_or_else(|_| "{}".into()));
            }
            McpTransportConfig::Http { url, headers } => {
                f.transport_kind = McpTransportKind::Http;
                f.url = TextEdit::new(url);
                f.headers_json =
                    TextEdit::new(serde_json::to_string_pretty(headers).unwrap_or_else(|_| "{}".into()));
            }
        }
        f
    }
}

#[derive(Debug, Clone)]
pub enum SettingsAction {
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
    ConfirmModelEditor,
    CloseModelEditor,
    RemoveModel(usize),
    SaveProvider,
    RequestRemoveProvider(RedactedProvider),
    ConfirmRemoveProvider,
    CancelRemoveProvider,
    ToggleClearWebSearchKey,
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

/// Ephemeral UI state owned by the host for the Settings modal and nested editors/dialogs.
#[derive(Debug, Clone)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "flat independent UI/persisted flags; nesting adds indirection"
)]
pub struct SettingsUi {
    pub active_section: SettingsSection,
    pub font_size_edit: TextEdit,
    pub last_synced_font_size: f32,
    pub web_search_url: TextEdit,
    pub web_search_key: TextEdit,
    pub web_search_clear_key: bool,
    pub web_search_saved: TimedFlag<()>,
    pub provider_editor: Option<ProviderFormState>,
    pub provider_confirm_remove: Option<RedactedProvider>,
    pub model_editor: Option<ModelFormState>,
    pub discovered_models: Option<Vec<String>>,
    pub discovered_picked: BTreeSet<String>,
    pub protocol_picker_open: bool,
    pub protocol_trigger_rect: Option<[f32; 4]>,
    pub mcp_expanded_id: Option<String>,
    pub mcp_editor: Option<McpFormState>,
    pub mcp_confirm_remove: Option<McpServerInput>,
    pub mcp_busy: bool,
    pub mcp_error: Option<String>,
    pub mcp_poll_next_at: Option<f64>,
    pub web_search_save_seq: Option<u64>,
    pub web_search_key_hash_on_save: Option<u64>,
    pub last_web_search_saved_seq: u64,
    pub skill_search: TextEdit,
    pub selected_skill: Option<SkillMetadata>,
    pub skill_show_source: bool,
    pub skill_loading: bool,
    pub skill_spin_sec: f32,
    pub skill_error: Option<String>,
    pub instructions_target: Option<String>,
    pub instructions_drafts: BTreeMap<String, TextEdit>,
    pub instructions_loading: bool,
    pub instructions_saving: bool,
    pub instructions_save_seq: Option<u64>,
    pub instructions_saved: bool,
    pub instructions_saved_timer: f64,
    pub instructions_error: Option<String>,
    pub nav_slider: SlidingPill,
    pub modal_enter: EnterAnim,
    pub pane_enter: EnterAnim,
    pub skill_detail_enter: EnterAnim,
    pub instructions_enter: EnterAnim,
    pub sub_dialog_enter: EnterAnim,
}

impl Default for SettingsUi {
    fn default() -> Self {
        Self {
            active_section: SettingsSection::Appearance,
            font_size_edit: TextEdit::new("14.5"),
            last_synced_font_size: 14.5,
            web_search_url: TextEdit::new(""),
            web_search_key: TextEdit::new(""),
            web_search_clear_key: false,
            web_search_saved: TimedFlag::default(),
            provider_editor: None,
            provider_confirm_remove: None,
            model_editor: None,
            discovered_models: None,
            discovered_picked: BTreeSet::new(),
            protocol_picker_open: false,
            protocol_trigger_rect: None,
            mcp_expanded_id: None,
            mcp_editor: None,
            mcp_confirm_remove: None,
            mcp_busy: false,
            mcp_error: None,
            mcp_poll_next_at: None,
            web_search_save_seq: None,
            web_search_key_hash_on_save: None,
            last_web_search_saved_seq: 0,
            skill_search: TextEdit::new(""),
            selected_skill: None,
            skill_show_source: false,
            skill_loading: false,
            skill_spin_sec: 0.0,
            skill_error: None,
            instructions_target: None,
            instructions_drafts: BTreeMap::new(),
            instructions_loading: false,
            instructions_saving: false,
            instructions_save_seq: None,
            instructions_saved: false,
            instructions_saved_timer: 0.0,
            instructions_error: None,
            nav_slider: SlidingPill::new(DUR_SMOOTH),
            modal_enter: EnterAnim::settled(DUR_SPRING),
            pane_enter: EnterAnim::settled(DUR_SMOOTH),
            skill_detail_enter: EnterAnim::settled(DUR_SMOOTH),
            instructions_enter: EnterAnim::settled(DUR_FADE),
            sub_dialog_enter: EnterAnim::settled(DUR_SPRING),
        }
    }
}

impl SettingsUi {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
    )]
    pub fn tick(&mut self, dt: f64, open: bool, rm: bool) -> bool {
        if !open {
            return false;
        }
        let mut active = self.nav_slider.tick_with_reduced(dt, rm);
        active |= self.modal_enter.tick_with_reduced(dt, rm);
        active |= self.pane_enter.tick_with_reduced(dt, rm);
        active |= self.skill_detail_enter.tick_with_reduced(dt, rm);
        active |= self.instructions_enter.tick_with_reduced(dt, rm);
        active |= self.sub_dialog_enter.tick_with_reduced(dt, rm);
        if self.instructions_saved_timer > 0.0 {
            self.instructions_saved_timer = (self.instructions_saved_timer - clamp_dt(dt)).max(0.0);
            if self.instructions_saved_timer == 0.0 {
                self.instructions_saved = false;
            }
            active = true;
        }
        if self.skill_loading && !rm {
            self.skill_spin_sec = (self.skill_spin_sec + clamp_dt(dt) as f32) % 0.8;
            active = true;
        } else {
            self.skill_spin_sec = 0.0;
        }
        active
    }

    pub fn clear_expired(&mut self, clock_sec: f64) -> bool {
        self.web_search_saved.clear_expired(clock_sec)
    }

    pub fn next_timer_delay(&self, clock_sec: f64) -> Option<std::time::Duration> {
        [
            self.web_search_saved.remaining(clock_sec),
            next_expiry_delay(&[self.mcp_poll_next_at], clock_sec),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    pub fn sync_from_store(&mut self, store: &AppStore) {
        self.mcp_busy =
            store.pending_actions.iter().any(|action| matches!(action, PendingAction::SaveMcp(_)));
        let cur_fs = store.prefs.message_font_size;
        if (self.last_synced_font_size - cur_fs).abs() > 1e-3 {
            self.last_synced_font_size = cur_fs;
            self.font_size_edit = TextEdit::new(format_font_size(cur_fs));
        }
        if let Some(catalog) = store.sync.bootstrap.as_ref().map(|b| &b.model_catalog)
            && self.web_search_url.text.is_empty()
            && !catalog.web_search.base_url.is_empty()
        {
            self.web_search_url = TextEdit::new(&catalog.web_search.base_url);
        }
    }

    pub fn ensure_instruction_draft(&mut self, key: &str, saved_content: &str) {
        self.instructions_drafts
            .entry(key.to_owned())
            .or_insert_with(|| TextEdit::new(saved_content));
    }

    pub fn toggle_mcp_expanded(&mut self, server_id: &str) {
        self.mcp_expanded_id = if self.mcp_expanded_id.as_deref() == Some(server_id) {
            None
        } else {
            Some(server_id.to_owned())
        };
    }

    pub fn toggle_discovered(&mut self, model_id: &str) {
        toggle_set(&mut self.discovered_picked, model_id);
    }

    pub fn adopt_discovered(&mut self) {
        let Some(ref candidates) = self.discovered_models else {
            return;
        };
        if let Some(form) = self.provider_editor.as_mut() {
            for id in candidates {
                if self.discovered_picked.contains(id) && !form.models.iter().any(|m| m.model_id.trim() == id)
                {
                    form.models.push(ModelConfigurationInput {
                        model_id: id.clone(),
                        max_context_tokens: None,
                        max_output_tokens: None,
                        reasoning_variants: None,
                    });
                }
            }
        }
        self.discovered_models = None;
        self.discovered_picked.clear();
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
        parts.push(sort_reasoning_variants(Some(v)).join(" / "));
    }
    parts.join(" · ")
}

// Shared compact primitives reused by `settings_tabs.rs`.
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
    apply_shadows(
        card.radius(16.0).continuous_corners().clip_rounded(16.0).fill(tokens.card),
        &tokens.shadows.card,
    )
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
pub(crate) fn provider_is_busy(store: &AppStore, provider_id: &str) -> bool {
    store.is_pending(&PendingAction::SaveProvider(provider_id.trim().to_owned()))
}
pub(super) fn has_pending_model_mutation(store: &AppStore) -> bool {
    store.pending_actions.iter().any(|action| {
        matches!(
            action,
            PendingAction::SaveProvider(_) | PendingAction::RemoveProvider(_) | PendingAction::SaveWebSearch
        )
    })
}
