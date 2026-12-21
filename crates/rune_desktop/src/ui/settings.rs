//! Settings modal (`860 x 630`, `184px` left sidebar) with Appearance, Models,
//! Web Search, Instructions, Skills, and MCP tabs.
//!
//! Mirrors `Settings.tsx` and `settings.css`. Sub-pages, provider/model editors,
//! protocol picker, and reusable dialogs live in `settings_tabs.rs`.

use std::collections::{BTreeMap, BTreeSet};

use protocol::{
    McpServerInput, McpTransportConfig, ModelConfigurationInput, ProviderApiProtocol, RedactedProvider,
    SkillMetadata,
};
use rune::{Color, Cursor, El, ScrollSpec, Shadow, TextEdit, TextStyle, col, el, row, text};
use rune_kit::{Kit, TextInput};

use crate::icons::{CIRCLE_CHECK, MINUS, PLUS, X, lucide};
use crate::state::copy::format_token_count;
use crate::state::models::{format_capacity_input, sort_reasoning_variants};
use crate::state::prefs::{
    AccentId, MESSAGE_FONT_SIZE_MAX, MESSAGE_FONT_SIZE_MIN, ModelPickerStyle, ThemeMode,
};
use crate::state::{
    AppStore, ORIGIN_WEB_SEARCH, SettingsTab, origin_remove_provider, origin_save_provider, pending_key,
};
use crate::theme::{
    RADIUS_MD, RADIUS_MODAL, RADIUS_PILL, RADIUS_SM, SETTINGS_MODAL_HEIGHT, SETTINGS_MODAL_WIDTH,
    SETTINGS_SIDEBAR_WIDTH, ThemeTokens, apply_shadows, color_mix_srgb, hex,
};

use super::motion::{
    DUR_FADE, DUR_SMOOTH, DUR_SPRING, EnterAnim, SlidingPill, apply_modal_enter, apply_slide_y_enter,
    backdrop_alpha, fast_anim,
};
use super::settings_tabs::{
    confirm_dialog_view, discovered_models_dialog, instructions_section_view, mcp_editor_dialog,
    mcp_section_view, model_config_error_alert, model_editor_dialog, models_section_view, page_frame,
    skills_section_view,
};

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

    pub const fn from_store_tab(tab: SettingsTab) -> Self {
        match tab {
            SettingsTab::General => Self::Appearance,
            SettingsTab::Providers => Self::Models,
            SettingsTab::Mcp => Self::Mcp,
            SettingsTab::Skills => Self::Skills,
            SettingsTab::Instructions => Self::Instructions,
        }
    }

    pub const fn to_store_tab(self) -> SettingsTab {
        match self {
            Self::Appearance | Self::WebSearch => SettingsTab::General,
            Self::Models => SettingsTab::Providers,
            Self::Mcp => SettingsTab::Mcp,
            Self::Skills => SettingsTab::Skills,
            Self::Instructions => SettingsTab::Instructions,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum McpTransportKind {
    #[default]
    Stdio,
    Http,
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
            failure: None,
        }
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
    RetryInstructions,
}

/// Ephemeral UI state owned by the host for the Settings modal and nested editors/dialogs.
#[derive(Debug, Clone)]
pub struct SettingsUi {
    pub active_section: SettingsSection,
    pub font_size_edit: TextEdit,
    pub last_synced_font_size: f32,
    pub web_search_url: TextEdit,
    pub web_search_key: TextEdit,
    pub web_search_clear_key: bool,
    pub web_search_saved: bool,
    pub web_search_saved_expires_at: Option<f64>,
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
    pub mcp_loading: bool,
    pub mcp_busy: bool,
    pub mcp_error: Option<String>,
    pub mcp_poll_next_at: Option<f64>,
    pub last_provider_saved_seq: u64,
    pub last_provider_removed_seq: u64,
    pub last_web_search_saved_seq: u64,
    pub last_mcp_saved_seq: u64,
    pub reduced_motion: bool,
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
    pub instructions_saved: bool,
    pub instructions_saved_timer: f64,
    pub last_instructions_saved_seq: u64,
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
            web_search_saved: false,
            web_search_saved_expires_at: None,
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
            mcp_loading: false,
            mcp_busy: false,
            mcp_error: None,
            mcp_poll_next_at: None,
            last_provider_saved_seq: 0,
            last_provider_removed_seq: 0,
            last_web_search_saved_seq: 0,
            last_mcp_saved_seq: 0,
            reduced_motion: false,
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
            instructions_saved: false,
            instructions_saved_timer: 0.0,
            last_instructions_saved_seq: 0,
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
    pub fn tick(&mut self, dt: f64, open: bool) -> bool {
        if !open {
            return false;
        }
        let rm = self.reduced_motion;
        let mut active = self.nav_slider.tick_with_reduced(dt, rm);
        active |= self.modal_enter.tick_with_reduced(dt, rm);
        active |= self.pane_enter.tick_with_reduced(dt, rm);
        active |= self.skill_detail_enter.tick_with_reduced(dt, rm);
        active |= self.instructions_enter.tick_with_reduced(dt, rm);
        active |= self.sub_dialog_enter.tick_with_reduced(dt, rm);
        if self.instructions_saved_timer > 0.0 {
            let step = if dt.is_finite() && dt > 0.0 {
                dt.min(0.25)
            } else {
                0.0
            };
            self.instructions_saved_timer = (self.instructions_saved_timer - step).max(0.0);
            if self.instructions_saved_timer == 0.0 {
                self.instructions_saved = false;
            }
            active = true;
        }
        if self.skill_loading && !rm {
            let step = if dt.is_finite() && dt > 0.0 {
                (dt as f32).min(0.25)
            } else {
                0.0
            };
            self.skill_spin_sec = (self.skill_spin_sec + step) % 0.8;
            active = true;
        } else {
            self.skill_spin_sec = 0.0;
        }
        active
    }

    pub fn clear_expired(&mut self, clock_sec: f64) -> bool {
        if let Some(due) = self.web_search_saved_expires_at
            && clock_sec >= due
        {
            self.web_search_saved = false;
            self.web_search_saved_expires_at = None;
            return true;
        }
        false
    }

    pub fn next_timer_delay(&self, clock_sec: f64) -> Option<std::time::Duration> {
        [self.web_search_saved_expires_at, self.mcp_poll_next_at]
            .into_iter()
            .flatten()
            .map(|due| (due - clock_sec).max(0.0))
            .reduce(f64::min)
            .map(std::time::Duration::from_secs_f64)
    }

    pub fn sync_from_store(&mut self, store: &AppStore) {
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
        if !self.discovered_picked.remove(model_id) {
            self.discovered_picked.insert(model_id.to_owned());
        }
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
pub(crate) fn lbl(s: impl Into<String>, size: f32, weight: f32, lh: f32, color: Color) -> El {
    text(s.into()).font(TextStyle::new(size, weight).lh(lh)).color(color)
}
pub(crate) fn hline(color: Color) -> El {
    el().w_full().h(1.0).fill(color)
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
    store
        .pending_actions
        .contains(&pending_key("model.saveProvider", &origin_save_provider(provider_id.trim())))
}
fn has_pending_model_mutation(store: &AppStore) -> bool {
    store.pending_actions.iter().any(|k| {
        k.starts_with("model.saveProvider:")
            || k.starts_with("model.removeProvider:")
            || k.starts_with("model.saveWebSearch:")
    })
}

/// Renders the centered Settings modal over a dimmed scrim, including nested confirmation/editor dialogs.
pub fn settings_modal_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    kit: &Kit,
    ui: &SettingsUi,
    viewport_size: (f32, f32),
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
    on_ui: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsUi + Clone + 'static,
) -> El {
    let modal_w = SETTINGS_MODAL_WIDTH.min((viewport_size.0 - 48.0).max(360.0));
    let modal_h = SETTINGS_MODAL_HEIGHT.min((viewport_size.1 - 48.0).max(320.0));
    let busy = has_pending_model_mutation(store);
    let slider_y = if ui.nav_slider.is_initialized() {
        ui.nav_slider.current_y()
    } else {
        ui.active_section.index() as f32 * 34.0
    };
    let slider_pill = apply_shadows(
        el().key("settings-nav-slider")
            .absolute(0.0, slider_y)
            .w_full()
            .h(32.0)
            .radius(RADIUS_MD)
            .fill(tokens.selected),
        &tokens.shadows.selected,
    );
    let mut nav = col().w_full().gap(2.0);
    for section in SettingsSection::ALL {
        let selected = ui.active_section == section;
        let act = on_action.clone();
        let item_el = row()
            .key(format!("settings-nav-{}", section.label()))
            .role("button")
            .w_full()
            .h(32.0)
            .px(11.0)
            .radius(RADIUS_MD)
            .center_y()
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut S| act(s, SettingsAction::SelectSection(section)))
            .child(lbl(
                section.label(),
                13.0,
                if selected { 500.0 } else { 400.0 },
                16.0,
                if selected { tokens.ink } else { tokens.ink_soft },
            ));
        nav = nav.child(if selected {
            item_el
        } else {
            item_el.hover_fill(tokens.soft_fill)
        });
    }
    let nav_stack = el()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(el().w_full().child(slider_pill).child(nav));
    let sidebar = col()
        .w(SETTINGS_SIDEBAR_WIDTH)
        .h_full()
        .fill(tokens.sidebar)
        .px(10.0)
        .pt(16.0)
        .pb(14.0)
        .gap(12.0)
        .child(el().pl(10.0).child(lbl("设置", 15.0, 600.0, 20.0, tokens.ink)))
        .child(nav_stack);

    let pane_body = apply_slide_y_enter(
        el().key(format!("settings-pane-{}", ui.active_section.label())).w_full().child(
            match ui.active_section {
                SettingsSection::Appearance => {
                    appearance_section_view(store, tokens, kit, ui, on_action.clone(), on_ui.clone())
                }
                SettingsSection::Models => {
                    models_section_view(store, tokens, kit, ui, on_action.clone(), on_ui.clone())
                }
                SettingsSection::WebSearch => {
                    web_search_section_view(store, tokens, kit, ui, on_action.clone(), on_ui.clone())
                }
                SettingsSection::Instructions => {
                    instructions_section_view(store, tokens, kit, ui, on_action.clone(), on_ui.clone())
                }
                SettingsSection::Skills => {
                    skills_section_view(store, tokens, kit, ui, on_action.clone(), on_ui.clone())
                }
                SettingsSection::Mcp => mcp_section_view(store, tokens, ui, on_action.clone()),
            },
        ),
        ui.pane_enter.progress(),
        6.0,
    );
    let close_act = on_action.clone();
    let close_btn = el()
        .key("settings-close-btn")
        .role("button")
        .label("关闭设置")
        .pin(None, Some(14.0), Some(16.0), None)
        .size(30.0, 30.0)
        .radius(RADIUS_SM)
        .center()
        .cursor(if busy { Cursor::Default } else { Cursor::Pointer })
        .hover_fill(tokens.soft_fill)
        .opacity(if busy { 0.45 } else { 1.0 })
        .on_press(move |s: &mut S| {
            if !busy {
                close_act(s, SettingsAction::Close);
            }
        })
        .child(lucide(&X, 18.0, tokens.ink_soft));

    let main = el()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(tokens.canvas)
        .child(
            el().w_full()
                .h_full()
                .scroll(ScrollSpec { stick_bottom: false })
                .child(el().w_full().pt(22.0).px(28.0).pb(28.0).child(pane_body)),
        )
        .child(close_btn);
    let card = apply_shadows(
        row()
            .key("settings-modal")
            .w(modal_w)
            .h(modal_h)
            .radius(RADIUS_MODAL)
            .continuous_corners()
            .clip_rounded(RADIUS_MODAL)
            .fill(tokens.canvas)
            .child(sidebar)
            .child(el().w(1.0).h_full().fill(tokens.line))
            .child(main),
        &tokens.shadows.floating,
    );

    let modal_p = ui.modal_enter.progress();
    let card = apply_modal_enter(card, modal_p);
    let scrim_alpha = (71.0 * backdrop_alpha(modal_p)).round() as u8;
    let scrim_act = on_action.clone();
    let mut overlay = el()
        .key("settings-overlay")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::srgba_u8(20, 20, 30, scrim_alpha))
        .backdrop_blur(rune::BackdropBlur::new(3.0))
        .center()
        .modal(true, move |s: &mut S| {
            if !busy {
                scrim_act(s, SettingsAction::Close);
            }
        })
        .child(card);

    let sub_p = ui.sub_dialog_enter.progress();
    if let Some(ref mf) = ui.model_editor {
        let proto = ui.provider_editor.as_ref().map_or(ProviderApiProtocol::Messages, |p| p.protocol);
        overlay = overlay.child(model_editor_dialog(
            mf,
            proto,
            sub_p,
            viewport_size,
            tokens,
            kit,
            on_action.clone(),
            on_ui.clone(),
        ));
    }
    if let Some(ref candidates) = ui.discovered_models {
        let existing = ui.provider_editor.as_ref().map_or(&[][..], |p| p.models.as_slice());
        overlay = overlay.child(discovered_models_dialog(
            candidates,
            &ui.discovered_picked,
            existing,
            sub_p,
            viewport_size,
            tokens,
            kit,
            on_action.clone(),
        ));
    }
    if let Some(ref mcp_form) = ui.mcp_editor {
        overlay = overlay.child(mcp_editor_dialog(
            mcp_form,
            ui.mcp_busy,
            ui.mcp_error.as_deref(),
            sub_p,
            viewport_size,
            tokens,
            kit,
            on_action.clone(),
            on_ui,
        ));
    }
    if let Some(ref rm) = ui.provider_confirm_remove {
        let name = rm.display_name.as_deref().unwrap_or(&rm.provider_id);
        let err = store.action_errors.get(&origin_remove_provider(&rm.provider_id)).map(String::as_str);
        let (c_act, ok_act) = (on_action.clone(), on_action.clone());
        overlay = overlay.child(confirm_dialog_view(
            "删除提供方",
            &format!("删除“{name}”及其模型和 API 密钥？"),
            "删除",
            true,
            busy,
            err,
            sub_p,
            viewport_size,
            tokens,
            move |s: &mut S| c_act(s, SettingsAction::CancelRemoveProvider),
            move |s: &mut S| ok_act(s, SettingsAction::ConfirmRemoveProvider),
        ));
    }
    if let Some(ref rm) = ui.mcp_confirm_remove {
        let (c_act, ok_act) = (on_action.clone(), on_action.clone());
        overlay = overlay.child(confirm_dialog_view(
            "删除 MCP",
            &format!("删除“{}”的配置？", rm.server_id),
            "删除",
            true,
            ui.mcp_busy,
            ui.mcp_error.as_deref(),
            sub_p,
            viewport_size,
            tokens,
            move |s: &mut S| c_act(s, SettingsAction::CancelRemoveMcp),
            move |s: &mut S| ok_act(s, SettingsAction::ConfirmRemoveMcp),
        ));
    }
    if ui.protocol_picker_open
        && let Some(ref form) = ui.provider_editor
    {
        let (bd_act, pick_act) = (on_action.clone(), on_action);
        let menu = super::settings_tabs::protocol_picker_floating_menu(
            form.protocol,
            ui.protocol_trigger_rect,
            viewport_size,
            tokens,
            move |s, proto| pick_act(s, SettingsAction::SetProviderProtocol(proto)),
        );
        overlay = overlay.child(
            el().key("protocol-picker-backdrop")
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .transition(rune::Transition::none())
                .on_press(move |s: &mut S| bd_act(s, SettingsAction::ToggleProtocolPicker))
                .child(menu),
        );
    }
    overlay
}

fn appearance_section_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    kit: &Kit,
    ui: &SettingsUi,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
    on_ui: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsUi + Clone + 'static,
) -> El {
    let (a_th, a_sky, a_st) = (on_action.clone(), on_action.clone(), on_action.clone());
    let theme_row = segmented_row(
        "主题",
        &[(ThemeMode::Light, "浅色"), (ThemeMode::Dark, "深色")],
        store.prefs.theme,
        tokens,
        move |s: &mut S, mode| a_th(s, SettingsAction::SetTheme(mode)),
    );
    let sky_row = segmented_row(
        "模型选择器",
        &[
            (ModelPickerStyle::Auto, "自动"),
            (ModelPickerStyle::Day, "白天"),
            (ModelPickerStyle::Night, "星空"),
        ],
        store.prefs.model_picker_style,
        tokens,
        move |s: &mut S, style| a_sky(s, SettingsAction::SetModelPickerStyle(style)),
    );
    let mut swatches = row().gap(6.0).center_y().flex_wrap();
    for accent in AccentId::ALL {
        let selected = store.prefs.accent_color == accent;
        let act = on_action.clone();
        let dot = el()
            .size(22.0, 22.0)
            .radius(RADIUS_PILL)
            .fill(accent.solid())
            .border(1.0, Color::BLACK.alpha(0.14));
        let slot = el().size(28.0, 28.0).radius(RADIUS_PILL).center();
        let wrapped = if selected {
            slot.fill(tokens.card).border(2.0, accent.solid()).child(dot)
        } else {
            slot.child(dot)
        };
        swatches = swatches.child(
            wrapped
                .key(format!("accent-swatch-{}", accent.id()))
                .role("radio")
                .checked(selected)
                .label(accent.label())
                .help(accent.label())
                .hover_scale(1.1)
                .hover_motion(fast_anim(), fast_anim())
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut S| act(s, SettingsAction::SetAccent(accent))),
        );
    }
    let fs = store.prefs.message_font_size;
    let (dec_act, inc_act, commit_act) = (on_action.clone(), on_action.clone(), on_action.clone());
    let font_input = TextInput::new(&ui.font_size_edit)
        .label("消息字号")
        .on_edit_opt(move |s: &mut S| Some(&mut on_ui(s).font_size_edit))
        .on_submit(move |s: &mut S, _tx| commit_act(s, SettingsAction::CommitFontSize))
        .build(kit)
        .w(64.0);
    let stepper = row()
        .gap(6.0)
        .center_y()
        .child(stepper_btn(
            "减小字号",
            &MINUS,
            fs <= MESSAGE_FONT_SIZE_MIN,
            tokens,
            move |s: &mut S| dec_act(s, SettingsAction::SetMessageFontSize(fs - 0.5)),
        ))
        .child(font_input)
        .child(lbl("px", 13.0, 400.0, 16.0, tokens.ink_faint))
        .child(stepper_btn(
            "增大字号",
            &PLUS,
            fs >= MESSAGE_FONT_SIZE_MAX,
            tokens,
            move |s: &mut S| inc_act(s, SettingsAction::SetMessageFontSize(fs + 0.5)),
        ));
    let steps_row = segmented_row(
        "默认执行步骤",
        &[(true, "展开"), (false, "收起")],
        store.prefs.steps_default_expanded,
        tokens,
        move |s: &mut S, exp| a_st(s, SettingsAction::SetStepsDefaultExpanded(exp)),
    );
    page_frame(
        "外观",
        None,
        settings_card(
            vec![
                theme_row,
                sky_row,
                settings_row("强调色", swatches, tokens),
                settings_row("消息字号", stepper, tokens),
                steps_row,
            ],
            tokens,
        ),
        tokens,
    )
}

fn web_search_section_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    kit: &Kit,
    ui: &SettingsUi,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
    on_ui: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsUi + Clone + 'static,
) -> El {
    let catalog = store.sync.bootstrap.as_ref().map(|b| &b.model_catalog);
    let saved = catalog.map(|c| &c.web_search);
    let cred_ok = saved.is_some_and(|w| w.credential_configured);
    let unreadable = catalog.is_some_and(|c| c.error.is_some() && c.providers.is_empty());
    let busy = store.pending_actions.contains(&pending_key("model.saveWebSearch", ORIGIN_WEB_SEARCH));
    let mut status_line = row()
        .w_full()
        .center_y()
        .child(lbl("DeepSeek Search & Fetch API", 13.0, 500.0, 18.0, tokens.ink))
        .child(el().grow(1.0));
    if ui.web_search_clear_key {
        status_line = status_line.child(lbl("保存后清除密钥", 12.0, 400.0, 16.0, tokens.ink_faint));
    } else if !cred_ok {
        status_line = status_line.child(lbl("未设密钥", 12.0, 400.0, 16.0, tokens.ink_faint));
    }
    let (l_url, l_key) = (on_ui.clone(), on_ui);
    let url_in = TextInput::new(&ui.web_search_url)
        .label("API 地址")
        .placeholder(saved.map_or("https://api.deepseek.com", |w| w.base_url.as_str()))
        .on_edit_opt(move |s: &mut S| Some(&mut l_url(s).web_search_url))
        .build(kit)
        .w_full();
    let mut key_row = row().w_full().gap(8.0).center_y().child(
        TextInput::new(&ui.web_search_key)
            .label("API 密钥")
            .secure()
            .placeholder(if cred_ok && !ui.web_search_clear_key {
                "已配置，留空保持不变"
            } else {
                "输入 DeepSeek API Key"
            })
            .on_edit_opt(move |s: &mut S| Some(&mut l_key(s).web_search_key))
            .build(kit)
            .grow(1.0)
            .min_w(0.0),
    );
    if cred_ok {
        let tc = on_action.clone();
        let (lbl_t, fg) = if ui.web_search_clear_key {
            ("撤销清除", tokens.ink_soft)
        } else {
            ("清除密钥", tokens.danger_ink)
        };
        key_row = key_row.child(text_btn(lbl_t, fg, tokens.soft_fill, false, move |s: &mut S| {
            tc(s, SettingsAction::ToggleClearWebSearchKey)
        }));
    }
    let mut form = col()
        .w_full()
        .px(16.0)
        .pt(14.0)
        .pb(16.0)
        .gap(12.0)
        .child(status_line)
        .child(field_col("API 地址", url_in, tokens))
        .child(field_col("API 密钥", key_row, tokens));
    if let Some(err) = store.action_errors.get(ORIGIN_WEB_SEARCH) {
        form = form.child(lbl(err, 12.5, 400.0, 17.0, tokens.danger_ink).wrap_anywhere());
    }
    let mut saved_el = row().gap(6.0).center_y();
    if ui.web_search_saved {
        saved_el = saved_el.child(lucide(&CIRCLE_CHECK, 14.0, tokens.positive)).child(lbl(
            "已保存",
            12.5,
            400.0,
            16.0,
            tokens.positive,
        ));
    }
    let save_act = on_action.clone();
    form = form.child(row().w_full().center_y().child(saved_el).child(el().grow(1.0)).child(primary_button(
        if busy { "保存中…" } else { "保存配置" },
        busy || unreadable,
        tokens,
        move |s: &mut S| save_act(s, SettingsAction::SaveWebSearch),
    )));
    let mut content = col().w_full().gap(16.0);
    if unreadable && let Some(err) = catalog.and_then(|c| c.error.as_deref()) {
        content = content.child(model_config_error_alert("无法读取模型配置", err, tokens, on_action));
    }
    page_frame("联网搜索", None, content.child(settings_card(vec![form], tokens)), tokens)
}

fn settings_row(label: &'static str, control: El, tokens: &ThemeTokens) -> El {
    row()
        .w_full()
        .min_h(48.0)
        .px(14.0)
        .py(8.0)
        .gap(16.0)
        .center_y()
        .child(lbl(label, 13.5, 400.0, 18.0, tokens.ink))
        .child(el().grow(1.0))
        .child(control)
}

fn segmented_row<S: 'static, T: Copy + PartialEq + 'static>(
    label: &'static str,
    options: &[(T, &'static str)],
    current: T,
    tokens: &ThemeTokens,
    on_pick: impl Fn(&mut S, T) + Clone + 'static,
) -> El {
    let mut group = row().px(2.0).py(2.0).radius(9.0).fill(tokens.surface_muted).gap(2.0);
    for &(val, t) in options {
        let active = val == current;
        let cb = on_pick.clone();
        let pill = el()
            .role("radio")
            .checked(active)
            .h(26.0)
            .px(12.0)
            .radius(7.0)
            .center()
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut S| cb(s, val))
            .child(lbl(
                t,
                12.5,
                if active { 500.0 } else { 400.0 },
                14.0,
                if active { tokens.ink } else { tokens.ink_soft },
            ));
        group = group.child(if active {
            pill.fill(if tokens.dark {
                hex("#32323a")
            } else {
                tokens.canvas
            })
            .border(
                0.5,
                if tokens.dark {
                    Color::WHITE.alpha(0.08)
                } else {
                    Color::BLACK.alpha(0.06)
                },
            )
            .box_shadow(Shadow {
                x: 0.0,
                y: 1.0,
                blur: 2.0,
                spread: 0.0,
                color: Color::BLACK.alpha(if tokens.dark { 0.26 } else { 0.10 }),
                inset: false,
            })
        } else {
            pill
        });
    }
    settings_row(label, group, tokens)
}

fn stepper_btn<S: 'static>(
    label: &'static str,
    ic: &'static rune::Icon,
    disabled: bool,
    tokens: &ThemeTokens,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let b = el().role("button").label(label).size(26.0, 26.0).radius(RADIUS_SM).center().child(lucide(
        ic,
        13.0,
        tokens.ink_soft,
    ));
    if disabled {
        b.opacity(0.4)
    } else {
        b.cursor(Cursor::Pointer).hover_fill(tokens.soft_fill).on_press(on_press)
    }
}

#[cfg(test)]
mod tests {
    use super::SettingsUi;

    #[test]
    fn instruction_draft_waits_for_load_and_preserves_edits() {
        let mut ui = SettingsUi::default();
        assert!(ui.instructions_drafts.get_mut("global").is_none());

        ui.ensure_instruction_draft("global", "# Global Instructions\n");
        let draft = ui.instructions_drafts.get_mut("global").expect("draft populated after load");
        assert_eq!(draft.text, "# Global Instructions\n");

        draft.text.push_str("- User edit\n");
        ui.ensure_instruction_draft("global", "# Global Instructions\n");
        assert_eq!(ui.instructions_drafts["global"].text, "# Global Instructions\n- User edit\n");
    }
}
