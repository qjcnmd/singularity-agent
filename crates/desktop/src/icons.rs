//! Exact Lucide v1.42 SVG icons and file-type badges ported from `apps/desktop/src/`.
//!
//! All Lucide paths match `node_modules/lucide-react/dist/esm/icons/*.mjs` so native Rune views
//! keep pixel-faithful iconography across Sidebar, Header, Composer, Conversation, ToolCard,
//! Annotations, RightRail, FilePanel, Settings, ManagePages, and Dialogs.

use rune::{Color, El, Icon, TextStyle, el, icon, text};

use crate::theme::hex;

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
fn render_lucide(ic: &'static Icon, size: f32, color: Color, stroke_width: f32) -> El {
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
lucide_icon!(ARROW_UP, arrow_up, "arrow-up", r#"<path d="M12 20V4M5 11l7-7 7 7"/>"#);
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
    FILE_TEXT,
    file_text,
    "file-text",
    r#"<path d="M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z"/><path d="M14 2v5a1 1 0 0 0 1 1h5"/><path d="M10 9H8"/><path d="M16 13H8"/><path d="M16 17H8"/>"#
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
    HELP_CIRCLE,
    help_circle,
    "help-circle",
    r#"<circle cx="12" cy="12" r="10"/><path d="M9.09 9a3 3 0 0 1 5.83 1c0 2-3 3-3 3"/><path d="M12 17h.01"/>"#
);
lucide_icon!(
    IMAGES,
    images,
    "images",
    r#"<path d="M18 22H4a2 2 0 0 1-2-2V6"/><path d="m22 13-1.296-1.296a2.41 2.41 0 0 0-3.408 0L11 18"/><circle cx="12" cy="8" r="2"/><rect width="16" height="16" x="6" y="2" rx="2"/>"#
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
lucide_icon!(
    TRASH_2,
    trash_2,
    "trash-2",
    r#"<path d="M10 11v6"/><path d="M14 11v6"/><path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6"/><path d="M3 6h18"/><path d="M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/>"#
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

pub const RUST_GEAR_ICON: Icon = Icon::svg(
    "file-rust",
    r#"<svg viewBox="0 0 24 24" fill="currentColor"><path d="m23.835 11.703l-1.008-.623l-.028-.294l.866-.807a.348.348 0 0 0-.116-.578l-1.106-.414a9 9 0 0 0-.087-.285l.69-.96a.346.346 0 0 0-.226-.544l-1.166-.19a9 9 0 0 0-.14-.261l.49-1.076a.34.34 0 0 0-.028-.336a.35.35 0 0 0-.3-.154l-1.185.041a7 7 0 0 0-.188-.227l.273-1.153a.347.347 0 0 0-.417-.417l-1.153.273l-.228-.188l.041-1.184a.344.344 0 0 0-.49-.328l-1.076.49l-.262-.14l-.19-1.167a.348.348 0 0 0-.545-.226l-.96.69a9 9 0 0 0-.285-.086L14.597.453a.348.348 0 0 0-.578-.116l-.807.867a9 9 0 0 0-.294-.028L12.295.168a.346.346 0 0 0-.59 0l-.623 1.008l-.294.028L9.98.337a.346.346 0 0 0-.578.116l-.414 1.106l-.285.086l-.959-.69a.348.348 0 0 0-.545.226l-.19 1.167a9 9 0 0 0-.262.14l-1.076-.49a.346.346 0 0 0-.49.328l.041 1.184a8 8 0 0 0-.228.187l-1.153-.272a.347.347 0 0 0-.417.417l.271 1.153l-.186.227l-1.184-.042a.346.346 0 0 0-.328.49l.49 1.077a9 9 0 0 0-.14.262l-1.166.19a.348.348 0 0 0-.226.544l.69.958l-.087.286l-1.106.414a.348.348 0 0 0-.116.578l.866.807a9 9 0 0 0-.028.294l-1.008.623a.344.344 0 0 0 0 .59l1.008.623q.012.147.028.294l-.866.807a.346.346 0 0 0 .116.578l1.106.415q.042.144.087.285l-.69.959a.345.345 0 0 0 .227.544l1.166.19q.069.132.14.262l-.49 1.076a.346.346 0 0 0 .328.49l1.183-.041q.093.115.187.227l-.27 1.154a.346.346 0 0 0 .416.417l1.153-.272q.113.096.228.187l-.041 1.184a.344.344 0 0 0 .49.327l1.076-.49q.13.073.262.14l.19 1.167a.348.348 0 0 0 .545.227l.959-.69a9 9 0 0 0 .285.086l.414 1.107a.345.345 0 0 0 .578.115l.808-.865l.294.03l.623 1.006a.347.347 0 0 0 .59 0l.623-1.007q.148-.013.294-.03l.807.866a.348.348 0 0 0 .578-.115l.414-1.107a9 9 0 0 0 .285-.087l.959.69a.345.345 0 0 0 .545-.226l.19-1.166l.262-.14l1.076.49a.347.347 0 0 0 .49-.328l-.041-1.184a7 7 0 0 0 .227-.187l1.153.272a.347.347 0 0 0 .417-.416l-.272-1.155q.095-.112.187-.227l1.184.041a.344.344 0 0 0 .328-.49l-.49-1.076q.072-.13.141-.262l1.166-.19a.348.348 0 0 0 .226-.544l-.69-.959l.087-.285l1.106-.414a.346.346 0 0 0 .116-.579l-.866-.807q.016-.147.028-.294l1.008-.624a.344.344 0 0 0 0-.589zm-6.742 8.355a.714.714 0 0 1 .299-1.396a.714.714 0 1 1-.3 1.396zm-.342-2.314a.65.65 0 0 0-.771.5l-.358 1.669a8.7 8.7 0 0 1-3.619.78a8.7 8.7 0 0 1-3.695-.815L7.95 18.21a.65.65 0 0 0-.772-.5l-1.473.317a9 9 0 0 1-.761-.898h7.167c.081 0 .136-.014.136-.088v-2.536c0-.074-.054-.088-.136-.088h-2.096v-1.608h2.268c.206 0 1.106.059 1.393 1.209c.09.353.288 1.504.424 1.873c.134.413.683 1.238 1.268 1.238h3.572a1 1 0 0 0 .13-.013a9 9 0 0 1-.813.952zm-9.914 2.28a.714.714 0 1 1-.3-1.396a.714.714 0 0 1 .3 1.396M4.117 8.997a.714.714 0 1 1-1.303.58a.714.714 0 0 1 1.304-.58m-.834 1.981l1.534-.682a.65.65 0 0 0 .33-.858l-.316-.715h1.244v5.602H3.567a8.8 8.8 0 0 1-.284-3.348zm6.734-.543V8.784h2.96c.153 0 1.08.177 1.08.87c0 .574-.712.78-1.296.78zm10.757 1.486q0 .329-.024.651h-.9c-.09 0-.127.059-.127.148v.413c0 .973-.548 1.184-1.03 1.238c-.457.052-.964-.191-1.027-.472c-.27-1.518-.72-1.843-1.43-2.403c.882-.56 1.799-1.386 1.799-2.492c0-1.193-.82-1.945-1.377-2.315c-.783-.516-1.65-.62-1.883-.62H5.468a8.77 8.77 0 0 1 4.907-2.77l1.098 1.152a.65.65 0 0 0 .918.02l1.227-1.173a8.78 8.78 0 0 1 6.004 4.276l-.84 1.898a.65.65 0 0 0 .33.859l1.618.718q.042.43.042.872zm-9.3-9.6a.713.713 0 1 1 .984 1.032a.714.714 0 0 1-.984-1.031m8.339 6.71a.71.71 0 0 1 .939-.362a.714.714 0 1 1-.94.364z"/></svg>"#,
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
pub fn stop_square_icon(size: f32, color: Color) -> El {
    icon(&STOP_SQUARE, size).color(color)
}

// ---------------------------------------------------------------------------
// File-type icon helper (apps/desktop/src/components/FileTypeIcon.tsx)
// ---------------------------------------------------------------------------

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
        "rs" => icon(&RUST_GEAR_ICON, size).color(pick("#c2591a")),
        "json" | "toml" | "yaml" | "yml" => badge("{}", size, pick("#d97706")),
        _ => file_text(size * 0.93, if deleted { deleted_color } else { default_color }, 1.65),
    }
}
