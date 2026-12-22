use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use protocol::ModelSelection;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

pub const MESSAGE_FONT_SIZE_MIN: f32 = 12.0;
pub const MESSAGE_FONT_SIZE_MAX: f32 = 24.0;
pub const MESSAGE_FONT_SIZE_DEFAULT: f32 = 14.5;

pub const SIDEBAR_WIDTH_MIN: f32 = 220.0;
pub const SIDEBAR_WIDTH_MAX: f32 = 420.0;
pub const SIDEBAR_WIDTH_DEFAULT: f32 = 268.0;

pub const FILE_PANEL_WIDTH_MIN: f32 = 320.0;
pub const FILE_PANEL_WIDTH_DEFAULT: f32 = 480.0;
pub const DEFAULT_VIEWPORT_WIDTH: f32 = 1280.0;

pub const PREFS_DEBOUNCE: Duration = Duration::from_millis(100);

pub use crate::theme::AccentId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    Light,
    Dark,
    #[default]
    System,
}

impl ThemeMode {
    pub fn is_dark(self, system_dark: bool) -> bool {
        match self {
            Self::Light => false,
            Self::Dark => true,
            Self::System => system_dark,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ModelPickerStyle {
    #[default]
    Auto,
    Day,
    Night,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelPickerSky {
    Day,
    Night,
}

impl ModelPickerStyle {
    pub fn resolve_sky(self, theme_is_dark: bool) -> ModelPickerSky {
        match self {
            Self::Auto => {
                if theme_is_dark {
                    ModelPickerSky::Night
                } else {
                    ModelPickerSky::Day
                }
            }
            Self::Day => ModelPickerSky::Day,
            Self::Night => ModelPickerSky::Night,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RightRailTab {
    #[default]
    Status,
    Files,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct SidebarView {
    pub collapsed: Vec<String>,
}

pub const SCROLL_ANCHOR_ID: &str = "__scroll__";

#[derive(Debug, Clone, PartialEq, Serialize, Default)]
#[serde(tag = "mode", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum ViewportAnchor {
    #[default]
    Following,
    Anchored {
        anchor_item_id: String,
        offset: f64,
    },
}

impl<'de> Deserialize<'de> for ViewportAnchor {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Ok(parse_viewport_anchor(&value).unwrap_or_default())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "flat independent UI/persisted flags; nesting adds indirection"
)]
pub struct PersistedView {
    pub theme: ThemeMode,
    pub model_picker_style: ModelPickerStyle,
    pub message_font_size: f32,
    pub accent_color: AccentId,
    pub selected_workspace_root: Option<String>,
    pub selected_session_id: Option<String>,
    pub last_model_selection: Option<ModelSelection>,
    pub disabled_modules: Vec<String>,
    pub sidebar_width: f32,
    pub file_panel_width: f32,
    pub sidebar_collapsed: bool,
    pub sidebar_view: SidebarView,
    pub right_rail_open: bool,
    pub right_rail_tab: RightRailTab,
    pub background_open: bool,
    pub steps_default_expanded: bool,
    pub viewport_anchors: BTreeMap<String, ViewportAnchor>,
}

impl Default for PersistedView {
    fn default() -> Self {
        Self {
            theme: ThemeMode::System,
            model_picker_style: ModelPickerStyle::Auto,
            message_font_size: MESSAGE_FONT_SIZE_DEFAULT,
            accent_color: AccentId::default(),
            selected_workspace_root: None,
            selected_session_id: None,
            last_model_selection: None,
            disabled_modules: Vec::new(),
            sidebar_width: SIDEBAR_WIDTH_DEFAULT,
            file_panel_width: FILE_PANEL_WIDTH_DEFAULT,
            sidebar_collapsed: false,
            sidebar_view: SidebarView::default(),
            right_rail_open: false,
            right_rail_tab: RightRailTab::Status,
            background_open: false,
            steps_default_expanded: false,
            viewport_anchors: BTreeMap::new(),
        }
    }
}

impl PersistedView {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
    )]
    pub fn load(raw: Option<&Value>, system_dark: bool, viewport_width: f32) -> Self {
        let fallback = Self {
            theme: if system_dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            },
            ..Self::default()
        };
        let Some(obj) = raw.and_then(Value::as_object) else {
            return fallback;
        };

        let message_font_size = obj
            .get("messageFontSize")
            .and_then(Value::as_f64)
            .map_or(fallback.message_font_size, |v| normalize_message_font_size(v as f32));
        let disabled_modules = obj
            .get("disabledModules")
            .and_then(Value::as_array)
            .map(|items| {
                let mut seen = Vec::new();
                for s in items.iter().filter_map(Value::as_str) {
                    if !seen.iter().any(|existing: &String| existing == s) {
                        seen.push(s.to_owned());
                    }
                }
                seen
            })
            .unwrap_or(fallback.disabled_modules);
        let sidebar_width = obj
            .get("sidebarWidth")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .map_or(fallback.sidebar_width, |v| clamp_sidebar_width(v as f32));
        let file_panel_width = obj
            .get("filePanelWidth")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .map_or(fallback.file_panel_width, |v| clamp_file_panel_width(v as f32, viewport_width));
        let sidebar_view = obj
            .get("sidebarView")
            .and_then(Value::as_object)
            .and_then(|v| v.get("collapsed"))
            .and_then(Value::as_array)
            .map(|items| SidebarView {
                collapsed: items.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
            })
            .unwrap_or(fallback.sidebar_view);
        let viewport_anchors = obj
            .get("viewportAnchors")
            .and_then(Value::as_object)
            .map(|map| {
                map.iter()
                    .filter_map(|(sid, entry)| parse_viewport_anchor(entry).map(|a| (sid.clone(), a)))
                    .collect()
            })
            .unwrap_or(fallback.viewport_anchors);

        Self {
            theme: field_or(obj, "theme", fallback.theme),
            model_picker_style: field_or(obj, "modelPickerStyle", fallback.model_picker_style),
            message_font_size,
            accent_color: field_or(obj, "accentColor", fallback.accent_color),
            selected_workspace_root: field_or(obj, "selectedWorkspaceRoot", fallback.selected_workspace_root),
            selected_session_id: field_or(obj, "selectedSessionId", fallback.selected_session_id),
            last_model_selection: field_or(obj, "lastModelSelection", fallback.last_model_selection),
            disabled_modules,
            sidebar_width,
            file_panel_width,
            sidebar_collapsed: field_or(obj, "sidebarCollapsed", fallback.sidebar_collapsed),
            sidebar_view,
            right_rail_open: field_or(obj, "rightRailOpen", fallback.right_rail_open),
            right_rail_tab: field_or(obj, "rightRailTab", fallback.right_rail_tab),
            background_open: field_or(obj, "backgroundOpen", fallback.background_open),
            steps_default_expanded: field_or(obj, "stepsDefaultExpanded", fallback.steps_default_expanded),
            viewport_anchors,
        }
    }

    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Object(serde_json::Map::new()))
    }
}

pub fn normalize_message_font_size(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MESSAGE_FONT_SIZE_MIN, MESSAGE_FONT_SIZE_MAX)
    } else {
        MESSAGE_FONT_SIZE_DEFAULT
    }
}

pub fn clamp_sidebar_width(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(SIDEBAR_WIDTH_MIN, SIDEBAR_WIDTH_MAX)
    } else {
        SIDEBAR_WIDTH_DEFAULT
    }
}

pub fn clamp_file_panel_width(value: f32, viewport_width: f32) -> f32 {
    let vw = if viewport_width.is_finite() && viewport_width > 0.0 {
        viewport_width
    } else {
        DEFAULT_VIEWPORT_WIDTH
    };
    let max_width = FILE_PANEL_WIDTH_MIN.max(vw - 640.0);
    if value.is_finite() {
        value.clamp(FILE_PANEL_WIDTH_MIN, max_width)
    } else {
        FILE_PANEL_WIDTH_DEFAULT.min(max_width)
    }
}

fn field_or<T: serde::de::DeserializeOwned>(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    default: T,
) -> T {
    obj.get(key)
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or(default)
}

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", rename_all_fields = "camelCase")]
enum RawViewportAnchor {
    Following,
    Anchored { anchor_item_id: String, offset: f64 },
}

fn parse_viewport_anchor(value: &Value) -> Option<ViewportAnchor> {
    match serde_json::from_value::<RawViewportAnchor>(value.clone()).ok()? {
        RawViewportAnchor::Following => Some(ViewportAnchor::Following),
        RawViewportAnchor::Anchored { anchor_item_id, offset }
            if !anchor_item_id.is_empty() && offset.is_finite() =>
        {
            Some(ViewportAnchor::Anchored { anchor_item_id, offset })
        }
        RawViewportAnchor::Anchored { .. } => None,
    }
}

/// Deterministic `Instant`-driven debounce state machine for `app.savePrefs`.
#[derive(Debug, Default)]
pub struct PrefsDebouncer {
    due_at: Option<Instant>,
}

impl PrefsDebouncer {
    pub fn schedule(&mut self, now: Instant) {
        self.due_at.get_or_insert(now + PREFS_DEBOUNCE);
    }

    pub fn cancel(&mut self) -> bool {
        self.due_at.take().is_some()
    }

    pub fn is_pending(&self) -> bool {
        self.due_at.is_some()
    }

    pub fn poll_due(&mut self, now: Instant) -> bool {
        if let Some(due) = self.due_at
            && now >= due
        {
            self.due_at = None;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests;
