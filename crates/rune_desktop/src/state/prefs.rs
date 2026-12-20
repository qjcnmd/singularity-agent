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

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AccentId {
    #[default]
    Blue,
    Purple,
    Pink,
    Red,
    Orange,
    Yellow,
    Green,
    Teal,
    Slate,
}

impl AccentId {
    pub const ALL: [Self; 9] = [
        Self::Blue,
        Self::Purple,
        Self::Pink,
        Self::Red,
        Self::Orange,
        Self::Yellow,
        Self::Green,
        Self::Teal,
        Self::Slate,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Blue => "blue",
            Self::Purple => "purple",
            Self::Pink => "pink",
            Self::Red => "red",
            Self::Orange => "orange",
            Self::Yellow => "yellow",
            Self::Green => "green",
            Self::Teal => "teal",
            Self::Slate => "slate",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Blue => "海蓝",
            Self::Purple => "靛紫",
            Self::Pink => "樱粉",
            Self::Red => "绯红",
            Self::Orange => "暖橙",
            Self::Yellow => "琥珀黄",
            Self::Green => "翠绿",
            Self::Teal => "青碧",
            Self::Slate => "石墨灰",
        }
    }

    pub fn from_id(value: &str) -> Option<Self> {
        match value {
            "blue" => Some(Self::Blue),
            "purple" => Some(Self::Purple),
            "pink" => Some(Self::Pink),
            "red" => Some(Self::Red),
            "orange" => Some(Self::Orange),
            "yellow" => Some(Self::Yellow),
            "green" => Some(Self::Green),
            "teal" => Some(Self::Teal),
            "slate" => Some(Self::Slate),
            _ => None,
        }
    }

    pub fn resolve(value: Option<&str>) -> Self {
        value.and_then(Self::from_id).unwrap_or_default()
    }
}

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

        let theme = match obj.get("theme").and_then(Value::as_str) {
            Some("light") => ThemeMode::Light,
            Some("dark") => ThemeMode::Dark,
            Some("system") => ThemeMode::System,
            _ => fallback.theme,
        };
        let model_picker_style = match obj.get("modelPickerStyle").and_then(Value::as_str) {
            Some("auto") => ModelPickerStyle::Auto,
            Some("day") => ModelPickerStyle::Day,
            Some("night") => ModelPickerStyle::Night,
            _ => fallback.model_picker_style,
        };
        let message_font_size = obj
            .get("messageFontSize")
            .and_then(Value::as_f64)
            .map_or(fallback.message_font_size, |v| normalize_message_font_size(v as f32));
        let accent_color = AccentId::resolve(obj.get("accentColor").and_then(Value::as_str));
        let selected_workspace_root = match obj.get("selectedWorkspaceRoot") {
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Null) => None,
            _ => fallback.selected_workspace_root,
        };
        let selected_session_id = match obj.get("selectedSessionId") {
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Null) => None,
            _ => fallback.selected_session_id,
        };
        let last_model_selection = obj.get("lastModelSelection").and_then(parse_model_selection);
        let disabled_modules = obj
            .get("disabledModules")
            .and_then(Value::as_array)
            .map(|items| {
                let mut seen = Vec::new();
                for item in items {
                    if let Some(s) = item.as_str()
                        && !seen.iter().any(|existing: &String| existing == s)
                    {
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
        let sidebar_collapsed =
            obj.get("sidebarCollapsed").and_then(Value::as_bool).unwrap_or(fallback.sidebar_collapsed);
        let sidebar_view = obj
            .get("sidebarView")
            .and_then(Value::as_object)
            .and_then(|v| v.get("collapsed"))
            .and_then(Value::as_array)
            .map(|items| SidebarView {
                collapsed: items.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
            })
            .unwrap_or(fallback.sidebar_view);
        let right_rail_open =
            obj.get("rightRailOpen").and_then(Value::as_bool).unwrap_or(fallback.right_rail_open);
        let right_rail_tab = match obj.get("rightRailTab").and_then(Value::as_str) {
            Some("files") => RightRailTab::Files,
            Some("status") => RightRailTab::Status,
            _ => fallback.right_rail_tab,
        };
        let background_open =
            obj.get("backgroundOpen").and_then(Value::as_bool).unwrap_or(fallback.background_open);
        let steps_default_expanded = obj
            .get("stepsDefaultExpanded")
            .and_then(Value::as_bool)
            .unwrap_or(fallback.steps_default_expanded);
        let viewport_anchors = obj
            .get("viewportAnchors")
            .map(parse_viewport_anchors)
            .unwrap_or(fallback.viewport_anchors);

        Self {
            theme,
            model_picker_style,
            message_font_size,
            accent_color,
            selected_workspace_root,
            selected_session_id,
            last_model_selection,
            disabled_modules,
            sidebar_width,
            file_panel_width,
            sidebar_collapsed,
            sidebar_view,
            right_rail_open,
            right_rail_tab,
            background_open,
            steps_default_expanded,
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

fn parse_model_selection(value: &Value) -> Option<ModelSelection> {
    let obj = value.as_object()?;
    let provider = obj.get("provider")?.as_str()?.to_owned();
    let model = obj.get("model")?.as_str()?.to_owned();
    let reasoning = obj.get("reasoning").and_then(Value::as_str).map(str::to_owned);
    Some(ModelSelection { provider, model, reasoning })
}

fn parse_viewport_anchor(value: &Value) -> Option<ViewportAnchor> {
    let obj = value.as_object()?;
    match obj.get("mode")?.as_str()? {
        "following" => Some(ViewportAnchor::Following),
        "anchored" => {
            let anchor_item_id = obj.get("anchorItemId")?.as_str()?;
            if anchor_item_id.is_empty() {
                return None;
            }
            let offset = obj.get("offset")?.as_f64()?;
            if !offset.is_finite() {
                return None;
            }
            Some(ViewportAnchor::Anchored {
                anchor_item_id: anchor_item_id.to_owned(),
                offset,
            })
        }
        _ => None,
    }
}

fn parse_viewport_anchors(value: &Value) -> BTreeMap<String, ViewportAnchor> {
    let Some(obj) = value.as_object() else {
        return BTreeMap::new();
    };
    let mut result = BTreeMap::new();
    for (session_id, entry) in obj {
        if let Some(anchor) = parse_viewport_anchor(entry) {
            result.insert(session_id.clone(), anchor);
        }
    }
    result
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

    pub fn next_due(&self) -> Option<Instant> {
        self.due_at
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
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accent_ids_match_all_nine_palette_entries_and_round_trip() {
        assert_eq!(AccentId::ALL.len(), 9);
        for accent in AccentId::ALL {
            let encoded = serde_json::to_string(&accent).expect("serialize accent");
            let decoded: AccentId = serde_json::from_str(&encoded).expect("deserialize accent");
            assert_eq!(decoded, accent);
            assert_eq!(AccentId::resolve(Some(accent.as_str())), accent);
        }
        assert_eq!(AccentId::resolve(Some("unknown")), AccentId::Blue);
        assert_eq!(AccentId::resolve(None), AccentId::Blue);
    }

    #[test]
    fn persisted_view_round_trips_and_clamps_invalid_values() {
        let raw = json!({
            "theme": "dark",
            "modelPickerStyle": "night",
            "messageFontSize": 99.0,
            "accentColor": "teal",
            "selectedWorkspaceRoot": "C:/repo",
            "selectedSessionId": "s1",
            "lastModelSelection": { "provider": "p", "model": "m", "reasoning": "high" },
            "disabledModules": ["a", "b", "a", 42],
            "sidebarWidth": 100.0,
            "filePanelWidth": 900.0,
            "sidebarCollapsed": true,
            "sidebarView": { "collapsed": ["ws1", 123] },
            "rightRailOpen": true,
            "rightRailTab": "files",
            "backgroundOpen": true,
            "stepsDefaultExpanded": true,
            "viewportAnchors": {
                "s1": { "mode": "anchored", "anchorItemId": "m1", "offset": 24.5 },
                "bad": { "mode": "anchored", "anchorItemId": "", "offset": 1.0 }
            }
        });
        let loaded = PersistedView::load(Some(&raw), false, 1280.0);
        assert_eq!(loaded.theme, ThemeMode::Dark);
        assert_eq!(loaded.model_picker_style, ModelPickerStyle::Night);
        assert_eq!(loaded.message_font_size, MESSAGE_FONT_SIZE_MAX);
        assert_eq!(loaded.accent_color, AccentId::Teal);
        assert_eq!(loaded.disabled_modules, vec!["a", "b"]);
        assert_eq!(loaded.sidebar_width, SIDEBAR_WIDTH_MIN);
        assert_eq!(loaded.file_panel_width, 640.0);
        assert!(loaded.right_rail_open);
        assert_eq!(loaded.right_rail_tab, RightRailTab::Files);
        assert_eq!(loaded.sidebar_view.collapsed, vec!["ws1"]);
        assert_eq!(loaded.viewport_anchors.len(), 1);
        let serialized = loaded.to_json();
        let reloaded = PersistedView::load(Some(&serialized), false, 1280.0);
        assert_eq!(reloaded, loaded);
    }

    #[test]
    fn prefs_debouncer_transitions_at_100ms() {
        let start = Instant::now();
        let mut debouncer = PrefsDebouncer::default();
        assert!(!debouncer.is_pending());
        debouncer.schedule(start);
        assert!(debouncer.is_pending());
        assert!(!debouncer.poll_due(start + Duration::from_millis(99)));
        assert!(debouncer.poll_due(start + Duration::from_millis(100)));
        assert!(!debouncer.is_pending());
        debouncer.schedule(start);
        assert!(debouncer.cancel());
        assert!(!debouncer.is_pending());
    }
}
