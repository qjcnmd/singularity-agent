//! Singularity design tokens, sRGB color mixing, kit/markdown styling, and frosted glass shells.
//!
//! Mirrors `apps/desktop/src/styles/*.css`, `bubbleColors.ts`, and `motion.ts` so every native
//! Rune view reads from one source of truth.

mod palettes;

pub use palettes::{build_kit, build_markdown_style, build_syntax_theme};

use rune::color::{extended_srgb_decode, extended_srgb_encode};
use rune::{BackdropBlur, Color, Easing, El, Shadow, Spring, col};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Motion, radius, layout, and typography constants (motion.ts + tokens.css)
// ---------------------------------------------------------------------------

/// `popPreset = { damping: 1, response: 0.38 }` from `motion.ts`.
pub const SPRING_POP: Spring = Spring::new(0.38, 0.0);
/// `smoothPreset = { damping: 1, response: 0.32 }` from `motion.ts`.
pub const SPRING_SMOOTH: Spring = Spring::new(0.32, 0.0);
/// `--disclosure-duration` = 60% of smooth response from `motion.ts`.
pub const SPRING_DISCLOSURE: Spring = Spring::new(0.192, 0.0);

pub const DUR_FAST: f32 = 0.14;
pub const DUR_SMOOTH: f32 = 0.22;
pub const DUR_SPRING: f32 = 0.24;
pub const DUR_TOOLTIP: f32 = 0.12;

/// `--ease-out: cubic-bezier(0.23, 1, 0.32, 1)`.
pub const EASE_OUT: Easing = Easing::cubic(0.23, 1.0, 0.32, 1.0);
/// `--panel-ease: cubic-bezier(0.22, 1, 0.36, 1)`.
pub const EASE_PANEL: Easing = Easing::cubic(0.22, 1.0, 0.36, 1.0);

pub const RADIUS_SM: f32 = 6.0;
pub const RADIUS_MD: f32 = 8.0;
pub const RADIUS_LG: f32 = 10.0;
pub const RADIUS_XL: f32 = 12.0;
pub const RADIUS_PANEL: f32 = 14.0;
pub const RADIUS_MODAL: f32 = 16.0;
pub const RADIUS_PORCELAIN: f32 = 18.0;
pub const RADIUS_COMPOSER: f32 = 20.0;
pub const RADIUS_PILL: f32 = 999.0;

pub const HEADER_HEIGHT: f32 = 48.0;
pub const SIDEBAR_DEFAULT_WIDTH: f32 = 268.0;
pub const SIDEBAR_MIN_WIDTH: f32 = 220.0;
pub const CONVERSATION_MAX_WIDTH: f32 = 820.0;
pub const INSPECTOR_WIDTH: f32 = 276.0;
pub const MODEL_PICKER_WIDTH: f32 = 244.0;
pub const SETTINGS_MODAL_WIDTH: f32 = 860.0;
pub const SETTINGS_MODAL_HEIGHT: f32 = 630.0;
pub const SETTINGS_SIDEBAR_WIDTH: f32 = 184.0;

pub const FONT_SIZE_MESSAGE: f32 = 14.0;
pub const FONT_SIZE_BLOCK: f32 = 13.0;
pub const FONT_SIZE_META: f32 = 12.0;

pub const FONT_SANS_FAMILIES: [&str; 5] = [
    "Segoe UI Variable",
    "Segoe UI",
    "Noto Sans SC",
    "Microsoft YaHei UI",
    "sans-serif",
];
pub const FONT_MONO_FAMILIES: [&str; 5] =
    ["Cascadia Mono", "Cascadia Code", "Consolas", "Menlo", "monospace"];

// ---------------------------------------------------------------------------
// Accent palette (apps/desktop/src/bubbleColors.ts)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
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

struct AccentSpec {
    id: &'static str,
    label: &'static str,
    solid_hex: &'static str,
    ink_hex: &'static str,
}

const ACCENT_SPECS: [AccentSpec; 9] = [
    AccentSpec {
        id: "blue",
        label: "海蓝",
        solid_hex: "#1783ff",
        ink_hex: "#ffffff",
    },
    AccentSpec {
        id: "purple",
        label: "靛紫",
        solid_hex: "#8b5cf6",
        ink_hex: "#ffffff",
    },
    AccentSpec {
        id: "pink",
        label: "樱粉",
        solid_hex: "#ec72ad",
        ink_hex: "#ffffff",
    },
    AccentSpec {
        id: "red",
        label: "绯红",
        solid_hex: "#ef4444",
        ink_hex: "#ffffff",
    },
    AccentSpec {
        id: "orange",
        label: "暖橙",
        solid_hex: "#f97316",
        ink_hex: "#ffffff",
    },
    AccentSpec {
        id: "yellow",
        label: "琥珀黄",
        solid_hex: "#eab308",
        ink_hex: "#3d2c00",
    },
    AccentSpec {
        id: "green",
        label: "翠绿",
        solid_hex: "#22a447",
        ink_hex: "#ffffff",
    },
    AccentSpec {
        id: "teal",
        label: "青碧",
        solid_hex: "#14b8a6",
        ink_hex: "#ffffff",
    },
    AccentSpec {
        id: "slate",
        label: "石墨灰",
        solid_hex: "#52525b",
        ink_hex: "#ffffff",
    },
];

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

    const fn spec(self) -> &'static AccentSpec {
        &ACCENT_SPECS[self as usize]
    }

    pub fn from_id(id: &str) -> Self {
        Self::ALL.into_iter().find(|a| a.id() == id).unwrap_or(Self::Blue)
    }

    pub fn resolve(value: Option<&str>) -> Self {
        value.map(Self::from_id).unwrap_or_default()
    }

    pub const fn id(self) -> &'static str {
        self.spec().id
    }

    pub const fn label(self) -> &'static str {
        self.spec().label
    }

    pub const fn solid_hex(self) -> &'static str {
        self.spec().solid_hex
    }

    pub const fn ink_hex(self) -> &'static str {
        self.spec().ink_hex
    }

    pub fn solid(self) -> Color {
        hex(self.solid_hex())
    }

    pub fn ink(self) -> Color {
        hex(self.ink_hex())
    }
}

// ---------------------------------------------------------------------------
// Color & shadow helpers
// ---------------------------------------------------------------------------

pub fn hex(s: &str) -> Color {
    rune::color::hex(s).unwrap_or(Color::BLACK)
}

/// Premultiplied sRGB interpolation matching CSS Color 4 `color-mix(in srgb, a <weight_a*100>%, b)`.
///
/// `rune::Color` stores linear sRGB with straight alpha, so mixing directly via `Color::mix`
/// would interpolate in linear light instead of CSS's sRGB space.
pub fn color_mix_srgb(a: Color, b: Color, weight_a: f32) -> Color {
    let w = if weight_a.is_finite() {
        weight_a.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let wb = 1.0 - w;
    let out_a = (a.a * w + b.a * wb).clamp(0.0, 1.0);
    if out_a <= 1e-6 {
        return Color::TRANSPARENT;
    }
    let mix_ch = |la: f32, lb: f32| {
        let sa = extended_srgb_encode(la) * a.a;
        let sb = extended_srgb_encode(lb) * b.a;
        extended_srgb_decode((sa * w + sb * wb) / out_a).clamp(0.0, 1.0)
    };
    Color {
        r: mix_ch(a.r, b.r),
        g: mix_ch(a.g, b.g),
        b: mix_ch(a.b, b.b),
        a: out_a,
    }
}

const fn sh(y: f32, blur: f32, spread: f32, color: Color) -> Shadow {
    Shadow {
        x: 0.0,
        y,
        blur,
        spread,
        color,
        inset: false,
    }
}

const fn inset_sh(y: f32, spread: f32, color: Color) -> Shadow {
    Shadow {
        x: 0.0,
        y,
        blur: 0.0,
        spread,
        color,
        inset: true,
    }
}

/// Applies CSS-ordered box-shadow layers (first layer paints on top, reversing for Rune's
/// back-to-front draw order).
pub fn apply_shadows(mut el: El, shadows: &[Shadow]) -> El {
    for &shadow in shadows.iter().rev() {
        el = el.box_shadow(shadow);
    }
    el
}

// ---------------------------------------------------------------------------
// Complete theme token bundle
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct ThemeShadows {
    pub card: Vec<Shadow>,
    pub soft: Vec<Shadow>,
    pub floating: Vec<Shadow>,
    pub selected: Vec<Shadow>,
    pub glass_drop: Vec<Shadow>,
    pub glass_card_outer: Vec<Shadow>,
    pub glass_card_inset: Vec<Shadow>,
    pub porcelain_outer: Vec<Shadow>,
    pub porcelain_inset: Vec<Shadow>,
}

impl ThemeShadows {
    fn light() -> Self {
        let blk = |a: f32| Color::BLACK.alpha(a);
        let slate = |a: u8| Color::srgba_u8(15, 23, 42, a);
        let obsidian = |a: u8| Color::srgba_u8(15, 16, 18, a);
        Self {
            card: vec![sh(1.0, 2.0, 0.0, blk(0.03)), sh(0.0, 0.0, 1.0, blk(0.065))],
            soft: vec![sh(2.0, 10.0, -3.0, blk(0.08)), sh(0.0, 0.0, 1.0, blk(0.07))],
            floating: vec![
                sh(12.0, 32.0, -8.0, blk(0.13)),
                sh(2.0, 6.0, -1.0, blk(0.05)),
                sh(0.0, 0.0, 1.0, blk(0.075)),
            ],
            selected: vec![sh(1.0, 2.0, 0.0, blk(0.055)), sh(0.0, 0.0, 1.0, blk(0.055))],
            glass_drop: vec![
                sh(3.0, 12.0, -4.0, blk(0.07)),
                sh(1.0, 2.0, 0.0, blk(0.03)),
                sh(0.0, 0.0, 1.0, blk(0.085)),
            ],
            glass_card_outer: vec![
                sh(14.0, 36.0, -8.0, slate(41)),
                sh(2.0, 8.0, 0.0, slate(15)),
                sh(0.0, 0.0, 0.5, slate(23)),
            ],
            glass_card_inset: vec![
                inset_sh(1.0, 0.0, Color::WHITE.alpha(0.90)),
                inset_sh(0.0, 1.0, Color::WHITE.alpha(0.48)),
            ],
            porcelain_outer: vec![
                sh(18.0, 42.0, -14.0, obsidian(36)),
                sh(3.0, 10.0, -2.0, obsidian(13)),
                sh(0.0, 0.0, 0.5, obsidian(22)),
            ],
            porcelain_inset: vec![inset_sh(1.0, 0.0, Color::WHITE.alpha(0.92))],
        }
    }

    fn dark() -> Self {
        let blk = |a: f32| Color::BLACK.alpha(a);
        let wht = |a: f32| Color::WHITE.alpha(a);
        Self {
            card: vec![inset_sh(1.0, 0.0, wht(0.035)), sh(0.0, 0.0, 1.0, wht(0.075))],
            soft: vec![sh(4.0, 14.0, -4.0, blk(0.44)), sh(0.0, 0.0, 1.0, wht(0.08))],
            floating: vec![
                sh(16.0, 40.0, -10.0, blk(0.60)),
                inset_sh(1.0, 0.0, wht(0.05)),
                sh(0.0, 0.0, 1.0, wht(0.09)),
            ],
            selected: vec![
                inset_sh(1.0, 0.0, wht(0.05)),
                sh(0.0, 0.0, 1.0, wht(0.08)),
                sh(1.0, 3.0, 0.0, blk(0.28)),
            ],
            glass_drop: vec![
                sh(6.0, 18.0, -6.0, blk(0.42)),
                inset_sh(1.0, 0.0, wht(0.05)),
                sh(0.0, 0.0, 1.0, wht(0.09)),
            ],
            glass_card_outer: vec![sh(16.0, 40.0, -8.0, blk(0.55)), sh(0.0, 0.0, 0.5, blk(0.40))],
            glass_card_inset: vec![inset_sh(1.0, 0.0, wht(0.16)), inset_sh(0.0, 1.0, wht(0.07))],
            porcelain_outer: vec![sh(22.0, 50.0, -12.0, blk(0.64)), sh(0.0, 0.0, 0.5, wht(0.09))],
            porcelain_inset: vec![inset_sh(1.0, 0.0, wht(0.10))],
        }
    }
}

#[derive(Clone, Debug)]
pub struct ThemeTokens {
    pub dark: bool,
    pub accent_id: AccentId,

    // Surfaces
    pub canvas: Color,
    pub sidebar: Color,
    pub surface_muted: Color,
    pub card: Color,
    pub raised: Color,
    pub fill_subtle: Color,
    pub fill: Color,
    pub fill_hover: Color,
    pub button_hover: Color,
    pub surface_hover: Color,
    pub selected: Color,
    /// G5 porcelain (light) / neutral obsidian (dark) status panel surface.
    pub porcelain_bg: Color,

    // Ink hierarchy
    pub ink: Color,
    pub message_ink: Color,
    pub ink_soft: Color,
    pub ink_faint: Color,
    pub step_done: Color,
    pub step_faint: Color,
    pub step_gleam: Color,
    pub ink_on_accent: Color,

    // Lines & translucent fills
    pub line: Color,
    pub line_strong: Color,
    pub card_border: Color,
    pub soft_fill: Color,
    pub soft_fill_hover: Color,
    pub inset: Color,
    pub scrollbar_thumb: Color,
    pub scrollbar_thumb_hover: Color,

    // Accent & derived tints
    pub accent: Color,
    pub accent_ink: Color,
    pub accent_soft: Color,
    pub accent_selection: Color,
    pub accent_focus_ring: Color,
    pub user_bubble_bg: Color,
    pub user_bubble_ink: Color,

    // Semantic status colors
    pub warning: Color,
    pub danger: Color,
    pub danger_ink: Color,
    pub danger_soft: Color,
    pub positive: Color,
    pub panel_sage: Color,
    pub panel_warn: Color,

    // Diff colors
    pub diff_added_ink: Color,
    pub diff_deleted_ink: Color,
    pub diff_added_bg: Color,
    pub diff_deleted_bg: Color,
    pub diff_added_bar: Color,
    pub diff_deleted_bar: Color,

    // Annotation highlight tints
    pub annotation_bg: Color,
    pub annotation_active_bg: Color,
    pub annotation_flash_bg: Color,

    // Glass & overlay chrome
    pub glass_bg: Color,
    pub glass_border: Color,
    pub glass_highlight: Color,
    pub glass_inner_ring: Color,
    pub glass_hover: Color,
    pub mermaid_line: Color,
    pub backdrop_scrim: Color,
    pub sidebar_scrim: Color,

    pub shadows: ThemeShadows,

    // Dynamic typography derived from user preference (tokens.css:17-19)
    pub message_font_size: f32,
    pub block_font_size: f32,
    pub meta_font_size: f32,
}

impl ThemeTokens {
    pub fn new(dark: bool, accent: AccentId) -> Self {
        Self::with_font_size(dark, accent, FONT_SIZE_MESSAGE)
    }

    pub fn with_font_size(dark: bool, accent: AccentId, message_font_size: f32) -> Self {
        let pick = |l: &str, d: &str| hex(if dark { d } else { l });
        let pick_a = |l: Color, d: Color| if dark { d } else { l };
        let msg = if message_font_size.is_finite() {
            message_font_size
        } else {
            FONT_SIZE_MESSAGE
        };
        let canvas = pick("#ffffff", "#18181b");
        let message_ink = pick("#0d0d0d", "#e9e9ed");
        let base = Self {
            dark,
            accent_id: accent,
            canvas,
            sidebar: pick("#f9f9f9", "#111113"),
            surface_muted: pick("#f1f1f3", "#25252b"),
            card: pick("#ffffff", "#202024"),
            raised: pick("#ffffff", "#242429"),
            fill_subtle: pick("#f7f7f8", "#1f1f23"),
            fill: pick("#ededf0", "#27272d"),
            fill_hover: pick("#e4e4e8", "#303038"),
            button_hover: pick("#dfdfe4", "#35353e"),
            surface_hover: pick_a(Color::BLACK.alpha(0.04), Color::WHITE.alpha(0.048)),
            selected: pick("#ffffff", "#232328"),
            porcelain_bg: pick_a(Color::srgba_u8(252, 252, 253, 230), Color::srgba_u8(26, 27, 30, 224)),
            ink: pick("#0d0d0d", "#f1f1f4"),
            message_ink,
            ink_soft: pick("#4c4e56", "#a1a1aa"),
            ink_faint: pick("#6e7078", "#7c7c87"),
            step_done: pick("#5c5e66", "#a4a7b2"),
            step_faint: pick("#686b74", "#848894"),
            step_gleam: pick("#babec8", "#d2d5de"),
            ink_on_accent: accent.ink(),
            line: pick_a(Color::BLACK.alpha(0.065), Color::WHITE.alpha(0.075)),
            line_strong: pick_a(Color::BLACK.alpha(0.115), Color::WHITE.alpha(0.13)),
            card_border: pick_a(Color::BLACK.alpha(0.07), Color::WHITE.alpha(0.08)),
            soft_fill: pick_a(Color::BLACK.alpha(0.04), Color::WHITE.alpha(0.048)),
            soft_fill_hover: pick_a(Color::BLACK.alpha(0.07), Color::WHITE.alpha(0.08)),
            inset: pick_a(Color::BLACK.alpha(0.026), Color::WHITE.alpha(0.03)),
            scrollbar_thumb: pick_a(Color::BLACK.alpha(0.14), Color::WHITE.alpha(0.14)),
            scrollbar_thumb_hover: pick_a(Color::BLACK.alpha(0.26), Color::WHITE.alpha(0.24)),
            accent: accent.solid(),
            accent_ink: Color::TRANSPARENT,
            accent_soft: Color::TRANSPARENT,
            accent_selection: Color::TRANSPARENT,
            accent_focus_ring: Color::TRANSPARENT,
            user_bubble_bg: Color::TRANSPARENT,
            user_bubble_ink: message_ink,
            warning: hex("#d97706"),
            danger: pick("#e5484d", "#ff5a5f"),
            danger_ink: pick("#b91c1c", "#ff8a80"),
            danger_soft: pick("#fff1f1", "#3a1d1f"),
            positive: pick("#16a34a", "#34d399"),
            panel_sage: pick("#369368", "#58be89"),
            panel_warn: pick("#b6680e", "#f5b45e"),
            diff_added_ink: pick("#15803d", "#5ed990"),
            diff_deleted_ink: pick("#dc2626", "#ff938a"),
            diff_added_bg: pick("#ecfdf3", "#163526"),
            diff_deleted_bg: pick("#fef2f2", "#462524"),
            diff_added_bar: hex("#22c55e"),
            diff_deleted_bar: hex("#ef4444"),
            annotation_bg: Color::TRANSPARENT,
            annotation_active_bg: Color::TRANSPARENT,
            annotation_flash_bg: Color::TRANSPARENT,
            glass_bg: pick_a(Color::WHITE.alpha(0.73), Color::srgba_u8(28, 30, 40, 184)),
            glass_border: pick_a(Color::srgba_u8(15, 23, 42, 23), Color::BLACK.alpha(0.40)),
            glass_highlight: pick_a(Color::WHITE.alpha(0.90), Color::WHITE.alpha(0.16)),
            glass_inner_ring: pick_a(Color::WHITE.alpha(0.48), Color::WHITE.alpha(0.07)),
            glass_hover: pick_a(Color::srgba_u8(15, 23, 42, 11), Color::WHITE.alpha(0.065)),
            mermaid_line: pick("#8e8e93", "#98989d"),
            backdrop_scrim: Color::srgba_u8(20, 20, 30, 71),
            sidebar_scrim: pick_a(Color::BLACK.alpha(0.16), Color::BLACK.alpha(0.48)),
            shadows: if dark {
                ThemeShadows::dark()
            } else {
                ThemeShadows::light()
            },
            message_font_size: msg,
            block_font_size: (msg - 1.0).max(12.0),
            meta_font_size: (msg - 2.0).max(11.0),
        };
        base.with_accent(accent)
    }

    pub fn light(accent: AccentId) -> Self {
        Self::new(false, accent)
    }

    pub fn dark(accent: AccentId) -> Self {
        Self::new(true, accent)
    }

    #[must_use]
    pub fn with_accent(&self, accent_id: AccentId) -> Self {
        let mut t = self.clone();
        let accent = accent_id.solid();
        t.accent_id = accent_id;
        t.accent = accent;
        t.ink_on_accent = accent_id.ink();
        if t.dark {
            t.accent_ink = color_mix_srgb(accent, Color::WHITE, 0.88);
            t.accent_soft = color_mix_srgb(accent, t.canvas, 0.14);
            t.user_bubble_bg = color_mix_srgb(accent, t.canvas, 0.20);
            t.annotation_bg = color_mix_srgb(accent, Color::TRANSPARENT, 0.28);
            t.annotation_active_bg = color_mix_srgb(accent, Color::TRANSPARENT, 0.44);
            t.annotation_flash_bg = color_mix_srgb(accent, Color::TRANSPARENT, 0.50);
            t.accent_selection = color_mix_srgb(accent, Color::TRANSPARENT, 0.36);
        } else {
            t.accent_ink = color_mix_srgb(accent, Color::BLACK, 0.82);
            t.accent_soft = color_mix_srgb(accent, t.canvas, 0.10);
            t.user_bubble_bg = color_mix_srgb(accent, t.canvas, 0.10);
            t.annotation_bg = color_mix_srgb(accent, Color::TRANSPARENT, 0.18);
            t.annotation_active_bg = color_mix_srgb(accent, Color::TRANSPARENT, 0.28);
            t.annotation_flash_bg = color_mix_srgb(accent, Color::TRANSPARENT, 0.34);
            t.accent_selection = color_mix_srgb(accent, Color::TRANSPARENT, 0.22);
        }
        t.accent_focus_ring = color_mix_srgb(accent, Color::TRANSPARENT, 0.70);
        t
    }
}

// ---------------------------------------------------------------------------
// Frosted glass & porcelain card shells
// ---------------------------------------------------------------------------

/// Separates outer `box_shadow` + `backdrop_blur` from inner `clip_rounded` + `fill` + inset
/// highlights + `border`, matching Rune's `glass-panel` layering so shadows and clips never
/// interfere with backdrop sampling or child rendering.
fn frosted_shell(
    radius: f32,
    blur: BackdropBlur,
    bg: Color,
    border: Color,
    outer_shadows: &[Shadow],
    inset_shadows: &[Shadow],
    content: El,
) -> El {
    let inner = apply_shadows(
        col()
            .w_full()
            .radius(radius)
            .continuous_corners()
            .clip_rounded(radius)
            .fill(bg)
            .border(0.75, border),
        inset_shadows,
    )
    .child(content);

    apply_shadows(col().radius(radius).continuous_corners().backdrop_blur(blur), outer_shadows).child(inner)
}

/// iOS-style frosted glass shell matching `.sg-card` in `model-picker.css`
/// (`backdrop-filter: blur(24px) saturate(185%)`).
pub fn glass_card(radius: f32, _dark: bool, tokens: &ThemeTokens, content: El) -> El {
    frosted_shell(
        radius,
        BackdropBlur::new(24.0).saturate(1.85),
        tokens.glass_bg,
        tokens.glass_border,
        &tokens.shadows.glass_card_outer,
        &tokens.shadows.glass_card_inset,
        content,
    )
}

/// G5 frosted porcelain (light) / neutral obsidian (dark) status panel matching `.inspector-panel`
/// in `background-tasks.css` (`backdrop-filter: blur(22px) saturate(135%)`).
pub fn porcelain_card(radius: f32, _dark: bool, tokens: &ThemeTokens, content: El) -> El {
    frosted_shell(
        radius,
        BackdropBlur::new(22.0).saturate(1.35),
        tokens.porcelain_bg,
        tokens.line,
        &tokens.shadows.porcelain_outer,
        &tokens.shadows.porcelain_inset,
        content,
    )
}

// ---------------------------------------------------------------------------
// rune-kit & Markdown style builders
// ---------------------------------------------------------------------------
