//! Exact Lucide v1.42 SVG icons and file-type badges ported from `apps/desktop/src/`.
//!
//! All Lucide paths match `node_modules/lucide-react/dist/esm/icons/*.mjs` so native Rune views
//! keep pixel-faithful iconography across Sidebar, Header, Composer, Conversation, ToolCard,
//! Annotations, RightRail, FilePanel, Settings, ManagePages, and Dialogs.

use rune::{Color, El, Icon, TextStyle, el, icon, text};

macro_rules! lucide_icon {
    ($const_name:ident, $fn_name:ident, $svg_name:expr, $body:expr) => {
        pub const $const_name: Icon = Icon::svg(
            $svg_name,
            concat!(
                r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" "#,
                r#"stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"#,
                $body,
                r#"</svg>"#,
            ),
        );

        #[inline]
        pub fn $fn_name(size: f32, color: Color, stroke_width: f32) -> El {
            render_lucide(&$const_name, size, color, stroke_width)
        }
    };
}

/// Renders a static Lucide `Icon` at `size` points tinted with `color` and scaled stroke width.
#[inline]
pub fn render_lucide(ic: &'static Icon, size: f32, color: Color, stroke_width: f32) -> El {
    let scale = if stroke_width.is_finite() && stroke_width > 0.0 {
        stroke_width / 2.0
    } else {
        1.0
    };
    icon(ic, size).color(color).icon_stroke_scale(scale)
}

/// Convenience helper using Lucide's standard `1.75` optical stroke weight for compact UI icons.
#[inline]
pub fn lucide(ic: &'static Icon, size: f32, color: Color) -> El {
    render_lucide(ic, size, color, 1.75)
}

// ---------------------------------------------------------------------------
// Complete Lucide icon catalog (all 45 icons used in apps/desktop/src/)
// ---------------------------------------------------------------------------

lucide_icon!(ARROW_DOWN, arrow_down, "arrow-down", r#"<path d="M12 5v14"/><path d="m19 12-7 7-7-7"/>"#);
lucide_icon!(ARROW_LEFT, arrow_left, "arrow-left", r#"<path d="m12 19-7-7 7-7"/><path d="M19 12H5"/>"#);
lucide_icon!(ARROW_UP, arrow_up, "arrow-up", r#"<path d="m5 12 7-7 7 7"/><path d="M12 19V5"/>"#);
lucide_icon!(
    BRAIN,
    brain,
    "brain",
    r#"<path d="M12 18V5"/><path d="M15 13a4.17 4.17 0 0 1-3-4 4.17 4.17 0 0 1-3 4"/><path d="M17.598 6.5A3 3 0 1 0 12 5a3 3 0 1 0-5.598 1.5"/><path d="M17.997 5.125a4 4 0 0 1 2.526 5.77"/><path d="M18 18a4 4 0 0 0 2-7.464"/><path d="M19.967 17.483A4 4 0 1 1 12 18a4 4 0 1 1-7.967-.517"/><path d="M6 18a4 4 0 0 1-2-7.464"/><path d="M6.003 5.125a4 4 0 0 0-2.526 5.77"/>"#
);
lucide_icon!(CHECK, check, "check", r#"<path d="M20 6 9 17l-5-5"/>"#);
lucide_icon!(CHEVRON_LEFT, chevron_left, "chevron-left", r#"<path d="m15 18-6-6 6-6"/>"#);
lucide_icon!(CHEVRON_RIGHT, chevron_right, "chevron-right", r#"<path d="m9 18 6-6-6-6"/>"#);
lucide_icon!(CIRCLE, circle, "circle", r#"<circle cx="12" cy="12" r="10"/>"#);
lucide_icon!(
    CIRCLE_ALERT,
    circle_alert,
    "circle-alert",
    r#"<circle cx="12" cy="12" r="10"/><line x1="12" x2="12" y1="8" y2="12"/><line x1="12" x2="12.01" y1="16" y2="16"/>"#
);
lucide_icon!(
    CIRCLE_CHECK,
    circle_check,
    "circle-check",
    r#"<circle cx="12" cy="12" r="10"/><path d="m16 9-5.5 5.5L8 12"/>"#
);
lucide_icon!(
    COPY,
    copy,
    "copy",
    r#"<rect width="14" height="14" x="8" y="8" rx="2" ry="2"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/>"#
);
lucide_icon!(
    ELLIPSIS,
    ellipsis,
    "ellipsis",
    r#"<circle cx="12" cy="12" r="1"/><circle cx="19" cy="12" r="1"/><circle cx="5" cy="12" r="1"/>"#
);
lucide_icon!(
    EXTERNAL_LINK,
    external_link,
    "external-link",
    r#"<path d="M15 3h6v6"/><path d="M10 14 21 3"/><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/>"#
);
lucide_icon!(
    FILE_PEN_LINE,
    file_pen_line,
    "file-pen-line",
    r#"<path d="M14.364 13.634a2 2 0 0 0-.506.854l-.837 2.87a.5.5 0 0 0 .62.62l2.87-.837a2 2 0 0 0 .854-.506l4.013-4.009a1 1 0 0 0-3.004-3.004z"/><path d="M14.487 7.858A1 1 0 0 1 14 7V2"/><path d="M20 19.645V20a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l2.516 2.516"/><path d="M8 18h1"/>"#
);
lucide_icon!(
    FILE_TEXT,
    file_text,
    "file-text",
    r#"<path d="M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z"/><path d="M14 2v5a1 1 0 0 0 1 1h5"/><path d="M10 9H8"/><path d="M16 13H8"/><path d="M16 17H8"/>"#
);
lucide_icon!(
    FOLD_VERTICAL,
    fold_vertical,
    "fold-vertical",
    r#"<path d="M12 22v-6"/><path d="M12 8V2"/><path d="M4 12H2"/><path d="M10 12H8"/><path d="M16 12h-2"/><path d="M22 12h-2"/><path d="m15 19-3-3-3 3"/><path d="m15 5-3 3-3-3"/>"#
);
lucide_icon!(
    FOLDER,
    folder,
    "folder",
    r#"<path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/>"#
);
lucide_icon!(
    FOLDER_OPEN,
    folder_open,
    "folder-open",
    r#"<path d="m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2"/>"#
);
lucide_icon!(
    GLOBE,
    globe,
    "globe",
    r#"<circle cx="12" cy="12" r="10"/><path d="M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20"/><path d="M2 12h20"/>"#
);
lucide_icon!(
    HELP_CIRCLE,
    help_circle,
    "help-circle",
    r#"<circle cx="12" cy="12" r="10"/><path d="M9.09 9a3 3 0 0 1 5.83 1c0 2-3 3-3 3"/><path d="M12 17h.01"/>"#
);
lucide_icon!(
    LAYERS,
    layers,
    "layers",
    r#"<path d="M12.83 2.18a2 2 0 0 0-1.66 0L2.6 6.08a1 1 0 0 0 0 1.83l8.58 3.91a2 2 0 0 0 1.66 0l8.58-3.9a1 1 0 0 0 0-1.83z"/><path d="M2 12a1 1 0 0 0 .58.91l8.6 3.91a2 2 0 0 0 1.65 0l8.58-3.9A1 1 0 0 0 22 12"/><path d="M2 17a1 1 0 0 0 .58.91l8.6 3.91a2 2 0 0 0 1.65 0l8.58-3.9A1 1 0 0 0 22 17"/>"#
);
lucide_icon!(
    LIST_CHECKS,
    list_checks,
    "list-checks",
    r#"<path d="M13 5h8"/><path d="M13 12h8"/><path d="M13 19h8"/><path d="m3 17 2 2 4-4"/><path d="m3 7 2 2 4-4"/>"#
);
lucide_icon!(
    LOADER_CIRCLE,
    loader_circle,
    "loader-circle",
    r#"<path d="M21 12a9 9 0 1 1-6.219-8.56"/>"#
);
lucide_icon!(
    MAXIMIZE_2,
    maximize_2,
    "maximize-2",
    r#"<path d="M15 3h6v6"/><path d="m21 3-7 7"/><path d="m3 21 7-7"/><path d="M9 21H3v-6"/>"#
);
lucide_icon!(
    MESSAGE_SQUARE_PLUS,
    message_square_plus,
    "message-square-plus",
    r#"<path d="M22 17a2 2 0 0 1-2 2H6.828a2 2 0 0 0-1.414.586l-2.202 2.202A.71.71 0 0 1 2 21.286V5a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2z"/><path d="M12 8v6"/><path d="M9 11h6"/>"#
);
lucide_icon!(
    MESSAGE_SQUARE_TEXT,
    message_square_text,
    "message-square-text",
    r#"<path d="M22 17a2 2 0 0 1-2 2H6.828a2 2 0 0 0-1.414.586l-2.202 2.202A.71.71 0 0 1 2 21.286V5a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2z"/><path d="M7 11h10"/><path d="M7 15h6"/><path d="M7 7h8"/>"#
);
lucide_icon!(MINUS, minus, "minus", r#"<path d="M5 12h14"/>"#);
lucide_icon!(
    MOON,
    moon,
    "moon",
    r#"<path d="M20.985 12.486a9 9 0 1 1-9.473-9.472c.405-.022.617.46.402.803a6 6 0 0 0 8.268 8.268c.344-.215.825-.004.803.401"/>"#
);
lucide_icon!(
    PANEL_LEFT,
    panel_left,
    "panel-left",
    r#"<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M9 3v18"/>"#
);
lucide_icon!(
    PENCIL,
    pencil,
    "pencil",
    r#"<path d="M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z"/><path d="m15 5 4 4"/>"#
);
lucide_icon!(
    PLUG,
    plug,
    "plug",
    r#"<path d="M12 22v-5"/><path d="M15 8V2"/><path d="M17 8a1 1 0 0 1 1 1v4a4 4 0 0 1-4 4h-4a4 4 0 0 1-4-4V9a1 1 0 0 1 1-1z"/><path d="M9 8V2"/>"#
);
lucide_icon!(PLUS, plus, "plus", r#"<path d="M5 12h14"/><path d="M12 5v14"/>"#);
lucide_icon!(
    REFRESH_CW,
    refresh_cw,
    "refresh-cw",
    r#"<path d="M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8"/><path d="M21 3v5h-5"/><path d="M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16"/><path d="M8 16H3v5"/>"#
);
lucide_icon!(
    ROTATE_CCW,
    rotate_ccw,
    "rotate-ccw",
    r#"<path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8"/><path d="M3 3v5h5"/>"#
);
lucide_icon!(
    ROTATE_CW,
    rotate_cw,
    "rotate-cw",
    r#"<path d="M21 12a9 9 0 1 1-9-9c2.52 0 4.93 1 6.74 2.74L21 8"/><path d="M21 3v5h-5"/>"#
);
lucide_icon!(SEARCH, search, "search", r#"<path d="m21 21-4.34-4.34"/><circle cx="11" cy="11" r="8"/>"#);
lucide_icon!(
    SETTINGS,
    settings,
    "settings",
    r#"<path d="M9.671 4.136a2.34 2.34 0 0 1 4.659 0 2.34 2.34 0 0 0 3.319 1.915 2.34 2.34 0 0 1 2.33 4.033 2.34 2.34 0 0 0 0 3.831 2.34 2.34 0 0 1-2.33 4.033 2.34 2.34 0 0 0-3.319 1.915 2.34 2.34 0 0 1-4.659 0 2.34 2.34 0 0 0-3.32-1.915 2.34 2.34 0 0 1-2.33-4.033 2.34 2.34 0 0 0 0-3.831A2.34 2.34 0 0 1 6.35 6.051a2.34 2.34 0 0 0 3.319-1.915"/><circle cx="12" cy="12" r="3"/>"#
);
lucide_icon!(
    SPARKLES,
    sparkles,
    "sparkles",
    r#"<path d="M11.017 2.814a1 1 0 0 1 1.966 0l1.051 5.558a2 2 0 0 0 1.594 1.594l5.558 1.051a1 1 0 0 1 0 1.966l-5.558 1.051a2 2 0 0 0-1.594 1.594l-1.051 5.558a1 1 0 0 1-1.966 0l-1.051-5.558a2 2 0 0 0-1.594-1.594l-5.558-1.051a1 1 0 0 1 0-1.966l5.558-1.051a2 2 0 0 0 1.594-1.594z"/><path d="M20 2v4"/><path d="M22 4h-4"/><circle cx="4" cy="20" r="2"/>"#
);
lucide_icon!(SQUARE, square, "square", r#"<rect width="18" height="18" x="3" y="3" rx="2"/>"#);
lucide_icon!(
    SQUARE_PEN,
    square_pen,
    "square-pen",
    r#"<path d="M12 3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7"/><path d="M18.375 2.625a1 1 0 0 1 3 3l-9.013 9.014a2 2 0 0 1-.853.505l-2.873.84a.5.5 0 0 1-.62-.62l.84-2.873a2 2 0 0 1 .506-.852z"/>"#
);
lucide_icon!(
    SUN,
    sun,
    "sun",
    r#"<circle cx="12" cy="12" r="4"/><path d="M12 2v2"/><path d="M12 20v2"/><path d="m4.93 4.93 1.41 1.41"/><path d="m17.66 17.66 1.41 1.41"/><path d="M2 12h2"/><path d="M20 12h2"/><path d="m6.34 17.66-1.41 1.41"/><path d="m19.07 4.93-1.41 1.41"/>"#
);
lucide_icon!(TERMINAL, terminal, "terminal", r#"<path d="M12 19h8"/><path d="m4 17 6-6-6-6"/>"#);
lucide_icon!(
    TRASH_2,
    trash_2,
    "trash-2",
    r#"<path d="M10 11v6"/><path d="M14 11v6"/><path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6"/><path d="M3 6h18"/><path d="M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/>"#
);
lucide_icon!(
    WRENCH,
    wrench,
    "wrench",
    r#"<path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.106-3.105c.32-.322.863-.22.983.218a6 6 0 0 1-8.259 7.057l-7.91 7.91a1 1 0 0 1-2.999-3l7.91-7.91a6 6 0 0 1 7.057-8.259c.438.12.54.662.219.984z"/>"#
);
lucide_icon!(X, x, "x", r#"<path d="M18 6 6 18"/><path d="m6 6 12 12"/>"#);

// ---------------------------------------------------------------------------
// Custom inline SVGs from apps/desktop/src/components/
// ---------------------------------------------------------------------------

pub const STEP_CHECK: Icon = Icon::svg(
    "step-check",
    r#"<svg viewBox="0 0 16 16" fill="none" stroke="currentColor"><circle cx="8" cy="8" r="6.25" stroke-width="1.45"/><path d="M5.1 8.2l2 2 3.8-4.2" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"/></svg>"#,
);

pub const COMPACT_TICK: Icon = Icon::svg(
    "compact-tick",
    r#"<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3.4 8.4l3.1 3.1 6.2-6.9"/></svg>"#,
);

pub const TODO_CHECK: Icon = Icon::svg(
    "todo-check",
    r#"<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="2.15" stroke-linecap="round" stroke-linejoin="round"><path d="M3.2 8.5l3.1 3 6.5-6.9"/></svg>"#,
);

pub const CTX_CHECK: Icon = Icon::svg(
    "ctx-check",
    r#"<svg viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1.95" stroke-linecap="round" stroke-linejoin="round"><path d="M2.6 6.2L5 8.5L9.5 3.6"/></svg>"#,
);

pub const STOP_SQUARE: Icon = Icon::svg(
    "stop-square",
    r#"<svg viewBox="0 0 10 10" fill="currentColor"><rect width="10" height="10" rx="2.5"/></svg>"#,
);

pub const REACT_ICON: Icon = Icon::svg(
    "file-react",
    r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7"><circle cx="12" cy="12" r="2.1" fill="currentColor" stroke="none"/><ellipse cx="12" cy="12" rx="9.5" ry="3.8"/><ellipse cx="12" cy="12" rx="9.5" ry="3.8" transform="rotate(60 12 12)"/><ellipse cx="12" cy="12" rx="9.5" ry="3.8" transform="rotate(120 12 12)"/></svg>"#,
);

pub const CSS_HASH_ICON: Icon = Icon::svg(
    "file-css",
    r#"<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"><path d="M5.5 2.5L4 13.5M11.5 2.5L10 13.5M2.5 6h11M2 10h11"/></svg>"#,
);

#[inline]
pub fn step_check_icon(size: f32, color: Color) -> El {
    icon(&STEP_CHECK, size).color(color)
}

#[inline]
pub fn compact_tick_icon(size: f32, color: Color) -> El {
    icon(&COMPACT_TICK, size).color(color)
}

#[inline]
pub fn todo_check_icon(size: f32, color: Color) -> El {
    icon(&TODO_CHECK, size).color(color)
}

#[inline]
pub fn ctx_check_icon(size: f32, color: Color) -> El {
    icon(&CTX_CHECK, size).color(color)
}

#[inline]
pub fn stop_square_icon(size: f32, color: Color) -> El {
    icon(&STOP_SQUARE, size).color(color)
}

// ---------------------------------------------------------------------------
// File-type icon helper (apps/desktop/src/components/FileTypeIcon.tsx)
// ---------------------------------------------------------------------------

fn hex(s: &str) -> Color {
    rune::color::hex(s).unwrap_or(Color::BLACK)
}

fn file_extension(path: &str) -> &str {
    let base = path.rsplit(['/', '\\']).next().unwrap_or(path);
    match base.rfind('.') {
        Some(idx) if idx > 0 && idx + 1 < base.len() => &base[idx + 1..],
        _ => "",
    }
}

fn badge(label: &'static str, size: f32, color: Color) -> El {
    el().size(size, size).center().child(
        text(label)
            .font(TextStyle::new((size * 0.6).max(8.5), 700.0).lh(size).tracking(-0.36))
            .color(color),
    )
}

/// Renders a file-type badge or icon matching `FileTypeIcon.tsx` and `files.css`.
pub fn file_type_icon(filename: &str, size: f32, dark: bool) -> El {
    file_type_icon_with_deleted(filename, size, dark, false)
}

/// Renders a file-type badge or icon with optional deleted-status coloring matching `FileTypeIcon.tsx`.
pub fn file_type_icon_with_deleted(filename: &str, size: f32, dark: bool, deleted: bool) -> El {
    let ext = file_extension(filename).to_ascii_lowercase();
    let deleted_color = hex(if dark { "#ff938a" } else { "#dc2626" });
    let default_color = hex(if dark { "#7c7c87" } else { "#6e7078" });
    let pick = |normal: &str| if deleted { deleted_color } else { hex(normal) };

    match ext.as_str() {
        "tsx" | "jsx" => icon(&REACT_ICON, size).color(pick("#0ea5e9")),
        "ts" | "mts" | "cts" => badge("TS", size, pick("#2563eb")),
        "js" | "mjs" | "cjs" => badge("JS", size, pick("#ca8a04")),
        "css" | "scss" => icon(&CSS_HASH_ICON, size * 0.93).color(pick("#7c3aed")),
        "rs" => badge("RS", size, pick("#c2410c")),
        "json" | "toml" | "yaml" | "yml" => badge("{}", size, pick("#d97706")),
        _ => file_text(size * 0.93, if deleted { deleted_color } else { default_color }, 1.65),
    }
}
