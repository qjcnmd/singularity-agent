//! Shared flat UI primitives reused across Singularity desktop views.

use std::collections::BTreeSet;
use std::f32::consts::FRAC_PI_2;
use std::sync::OnceLock;
use std::time::Instant;

use protocol::ChangedFileStatus;
use rune::{
    Anim, BackdropBlur, Color, Cursor, Drag, El, IntoTextStr, Key, Phase, TextStyle, col, el, row, text,
};

use crate::icons;
use crate::state::workspace::{MarkdownLinkTarget, classify_markdown_href, path_base_name};
use crate::theme::{FONT_SIZE_BLOCK, RADIUS_MD, RADIUS_SM, ThemeTokens, color_mix_srgb};

use super::motion::{backdrop_alpha, fast_anim};

pub(crate) fn lbl(content: impl IntoTextStr, size: f32, weight: f32, lh: f32, color: Color) -> El {
    text(content).font(TextStyle::new(size, weight).lh(lh)).color(color)
}

pub(crate) fn txt(content: impl IntoTextStr, size: f32, weight: f32, color: Color) -> El {
    text(content).font(TextStyle::new(size, weight)).color(color)
}

pub(crate) fn hline(color: Color) -> El {
    el().w_full().h(1.0).fill(color)
}

pub(crate) fn vline(color: Color) -> El {
    el().w(1.0).h_full().fill(color)
}

pub(crate) fn toggle_set(set: &mut BTreeSet<String>, key: &str) {
    if !set.remove(key) {
        set.insert(key.to_owned());
    }
}

/// Stable instant for view-side skill cache reads so 30s TTL never flips empty queries to loading.
pub(crate) fn skills_cache_read_instant() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

pub(crate) fn icon_button<S: 'static>(
    size: f32,
    radius: f32,
    label: impl Into<String>,
    hover_fill: Color,
    icon_el: El,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let base = el().role("button").label(label.into()).size(size, size).radius(radius);
    let base = base.fill(Color::TRANSPARENT).hover_fill(hover_fill).cursor(Cursor::Pointer);
    base.focusable(true).center().on_press(on_press).child(icon_el)
}

pub(crate) fn close_button<S: 'static>(
    size: f32,
    icon_size: f32,
    label: &'static str,
    icon_color: Color,
    hover_fill: Color,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let icon = icons::lucide(&icons::X, icon_size, icon_color);
    icon_button(size, RADIUS_SM, label, hover_fill, icon, on_press)
}

fn chevron_el(angle: f32, size: f32, color: Color, stroke: f32, anim: Anim) -> El {
    let icon = icons::chevron_right(size, color, stroke);
    el().size(size, size).center().rotate(angle).rotate_motion(anim).child(icon)
}

pub(crate) fn rotating_chevron(expanded: bool, size: f32, color: Color, stroke: f32, anim: Anim) -> El {
    chevron_el(if expanded { FRAC_PI_2 } else { 0.0 }, size, color, stroke, anim)
}

pub(crate) fn up_down_chevron(up: bool, size: f32, color: Color, stroke: f32, anim: Anim) -> El {
    chevron_el(if up { -FRAC_PI_2 } else { FRAC_PI_2 }, size, color, stroke, anim)
}

pub(crate) fn menu_item<S: 'static>(
    key: &'static str,
    label: &'static str,
    icon_el: Option<El>,
    danger: bool,
    tokens: &ThemeTokens,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let (hover, color) = if danger {
        (tokens.danger_soft, tokens.danger)
    } else {
        (tokens.surface_hover, tokens.ink)
    };
    let base = row().key(key).w_full().h(30.0).px(10.0).gap(8.0).radius(RADIUS_MD);
    let base = base.fill(Color::TRANSPARENT).hover_fill(hover).cursor(Cursor::Pointer);
    let base = base.focusable(true).role("menuitem").label(label).center_y();
    base.on_press(on_press).children(icon_el).child(lbl(label, 13.0, 400.0, 18.0, color))
}

pub(crate) fn inline_error_retry_row<S: 'static>(
    error: &str,
    font_size: f32,
    lh: f32,
    truncate: bool,
    retry_label: &'static str,
    tokens: &ThemeTokens,
    on_retry: impl Fn(&mut S) + 'static,
) -> El {
    let err = lbl(error, font_size, 400.0, lh, tokens.danger_ink).grow(1.0).min_w(0.0);
    let err = if truncate {
        err.truncate()
    } else {
        err.wrap_anywhere()
    };
    let retry_text = lbl(retry_label, font_size, 500.0, lh, tokens.accent_ink);
    let retry = el().role("button").cursor(Cursor::Pointer).on_press(on_retry).child(retry_text);
    row().w_full().min_w(0.0).gap(8.0).center_y().child(err).child(retry)
}

pub(crate) fn file_chip(
    path: &str,
    height: f32,
    icon_el: El,
    remove_btn: Option<El>,
    tokens: &ThemeTokens,
) -> El {
    let has_rm = remove_btn.is_some();
    let name = lbl(path_base_name(path), FONT_SIZE_BLOCK, 400.0, 18.0, tokens.ink);
    let name = if has_rm { name.truncate().min_w(0.0) } else { name };
    let pr = if has_rm { 6.0 } else { 10.0 };
    let base = row().h(height).pl(10.0).pr(pr).gap(6.0).radius(12.0).fill(tokens.fill);
    base.center_y().child(icon_el).child(name).children(remove_btn)
}

pub(crate) fn dialog_body_max_h(viewport_h: f32) -> f32 {
    (560.0_f32.min((viewport_h - 48.0).max(240.0)) - 120.0).max(140.0)
}

pub(crate) fn dialog_footer(cancel_btn: El, confirm_btn: El) -> El {
    let r = row().w_full().px(20.0).py(16.0).gap(8.0);
    r.child(el().grow(1.0)).child(cancel_btn).child(confirm_btn)
}

#[expect(clippy::cast_possible_truncation, reason = "bounded alpha narrows to u8")]
pub(crate) fn blurred_scrim<S: 'static>(
    key: &'static str,
    enter_progress: f32,
    blur_radius: f32,
    child: El,
    on_dismiss: impl Fn(&mut S) + 'static,
) -> El {
    let scrim_alpha = (71.0 * backdrop_alpha(enter_progress)).round() as u8;
    let base = el().key(key).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
    let base = base
        .fill(Color::srgba_u8(20, 20, 30, scrim_alpha))
        .backdrop_blur(BackdropBlur::new(blur_radius));
    base.center().modal(true, on_dismiss).child(child)
}

pub(crate) fn changed_status_color(status: ChangedFileStatus, tokens: &ThemeTokens) -> Color {
    match status {
        ChangedFileStatus::Added => tokens.diff_added_ink,
        ChangedFileStatus::Deleted => tokens.diff_deleted_ink,
        ChangedFileStatus::Modified => tokens.ink_faint,
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "bounded compact diff count narrows to u64"
)]
pub(crate) fn format_compact_diff(count: u32) -> String {
    if count < 10_000 {
        return count.to_string();
    }
    let k = f64::from(count) / 1000.0;
    if k >= 100.0 {
        format!("{}k", k.round() as u64)
    } else {
        let s = format!("{k:.1}");
        format!("{}k", s.strip_suffix(".0").unwrap_or(&s))
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "flat style parameters for diff count badges"
)]
pub(crate) fn diff_counts_row(
    added: u32,
    deleted: u32,
    show_zero: bool,
    compact: bool,
    size: f32,
    weight: f32,
    lh: f32,
    gap: f32,
    tokens: &ThemeTokens,
) -> El {
    let mut r = row().gap(gap).center_y();
    let fmt = |n: u32| {
        if compact {
            format_compact_diff(n)
        } else {
            n.to_string()
        }
    };
    if show_zero || added > 0 {
        r = r.child(lbl(format!("+{}", fmt(added)), size, weight, lh, tokens.diff_added_ink));
    }
    if show_zero || deleted > 0 {
        r = r.child(lbl(format!("-{}", fmt(deleted)), size, weight, lh, tokens.diff_deleted_ink));
    }
    r
}

#[derive(Clone, Copy)]
pub(crate) struct MdCodeFrameColors {
    pub card: Color,
    pub line: Color,
    pub ink_faint: Color,
    pub positive: Color,
    pub soft_fill: Color,
    pub soft_fill_hover: Color,
    pub meta_font_size: f32,
}

impl MdCodeFrameColors {
    pub(crate) fn from_tokens(t: &ThemeTokens) -> Self {
        Self {
            card: t.card,
            line: t.line,
            ink_faint: t.ink_faint,
            positive: t.positive,
            soft_fill: t.soft_fill,
            soft_fill_hover: t.soft_fill_hover,
            meta_font_size: t.meta_font_size,
        }
    }
}

fn looks_like_inline_code_file_path(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '(' | ')'
                        | '{'
                        | '}'
                        | '['
                        | ']'
                        | '<'
                        | '>'
                        | '"'
                        | '\''
                        | '`'
                        | ','
                        | ';'
                        | '='
                        | '|'
                        | '&'
                        | '*'
                        | '?'
                )
        })
        || trimmed.contains("::")
    {
        return false;
    }
    // Strip optional `:line` or `:line:col` suffix.
    let mut base = trimmed;
    for _ in 0..2 {
        if let Some((head, tail)) = base.rsplit_once(':')
            && !head.is_empty()
            && !tail.is_empty()
            && tail.chars().all(|c| c.is_ascii_digit())
        {
            base = head;
        } else {
            break;
        }
    }
    if base.is_empty() || base.starts_with("http://") || base.starts_with("https://") {
        return false;
    }
    let normalized = base.replace('\\', "/");
    // Must contain at least one ASCII alphanumeric character (rejects bare symbols like `∞` or `/`).
    if !normalized.chars().any(|c| c.is_ascii_alphanumeric()) {
        return false;
    }
    // Relative/absolute path containing a slash: require non-empty segments and either a file extension
    // or trailing slash / multi-segment directory path (e.g. `crates/desktop/src/ui/conversation/`).
    if normalized.contains('/') {
        let segs: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
        if segs.is_empty() {
            return false;
        }
        let last = *segs.last().unwrap_or(&"");
        let has_ext = last.rsplit_once('.').is_some_and(|(s, e)| {
            !s.is_empty() && (1..=8).contains(&e.len()) && e.chars().all(|c| c.is_ascii_alphanumeric())
        });
        let explicit_dir = normalized.ends_with('/')
            || normalized.starts_with("./")
            || normalized.starts_with("../")
            || normalized.starts_with('/')
            || segs.len() >= 3;
        return has_ext || explicit_dir;
    }
    // Bare filename without slash: require a clear filename with a recognized extension (e.g. `activity.rs`, `Cargo.toml`).
    let Some((stem, ext)) = normalized.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() || !stem.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')) {
        return false;
    }
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "rs" | "ts"
            | "tsx"
            | "js"
            | "jsx"
            | "mjs"
            | "cjs"
            | "mts"
            | "cts"
            | "json"
            | "toml"
            | "yaml"
            | "yml"
            | "md"
            | "markdown"
            | "txt"
            | "css"
            | "scss"
            | "html"
            | "htm"
            | "xml"
            | "svg"
            | "png"
            | "jpg"
            | "jpeg"
            | "webp"
            | "gif"
            | "py"
            | "go"
            | "c"
            | "h"
            | "cc"
            | "cpp"
            | "hpp"
            | "java"
            | "kt"
            | "swift"
            | "rb"
            | "php"
            | "sh"
            | "bash"
            | "zsh"
            | "ps1"
            | "bat"
            | "cmd"
            | "sql"
            | "lock"
            | "ini"
            | "cfg"
            | "conf"
            | "env"
            | "vue"
            | "svelte"
            | "wgsl"
    )
}

pub(crate) fn markdown_code_link_href(code: &str) -> Option<String> {
    let trimmed = code.trim();
    match classify_markdown_href(trimmed) {
        MarkdownLinkTarget::External(_) => Some(trimmed.to_owned()),
        MarkdownLinkTarget::File(_) if looks_like_inline_code_file_path(trimmed) => Some(trimmed.to_owned()),
        _ => None,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "flat builder parameters for shared markdown code frame"
)]
pub(crate) fn md_code_frame(
    key: Option<String>,
    language: Option<&str>,
    card: El,
    copy_btn: El,
    colors: MdCodeFrameColors,
    continuous: bool,
    scroll_x_card: bool,
    float_opacity: Option<f32>,
) -> El {
    let body = if scroll_x_card {
        el().w_full().min_w(0.0).scroll_x().child(card)
    } else {
        card
    };
    let radius = 12.0;
    let apply_shell = |container: El| {
        let c = if let Some(k) = key {
            container.key(k)
        } else {
            container
        };
        let c = c.w_full().min_w(0.0).radius(radius);
        let c = if continuous { c.continuous_corners() } else { c };
        c.clip_rounded(radius).fill(colors.card).border(0.75, colors.line)
    };
    if let Some(lang) = language {
        let lang_lbl = text(lang)
            .font(TextStyle::new((colors.meta_font_size - 0.5).max(11.0), 400.0).mono().lh(16.0))
            .color(colors.ink_faint);
        let head = row()
            .w_full()
            .pl(14.0)
            .pr(8.0)
            .pt(8.0)
            .pb(0.0)
            .center_y()
            .child(lang_lbl)
            .child(el().grow(1.0))
            .child(copy_btn);
        apply_shell(col()).child(head).child(body)
    } else {
        let pin = el().pin(None, Some(6.0), Some(6.0), None);
        let pin = if let Some(op) = float_opacity {
            pin.opacity(op).opacity_motion(fast_anim())
        } else {
            pin
        };
        let shell = apply_shell(if scroll_x_card { el() } else { col() });
        shell.child(body).child(pin.child(copy_btn))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ResizeHandleSpec {
    pub key: &'static str,
    pub label: &'static str,
    pub hit_width: f32,
    pub offset_x: f32,
    pub cursor: Cursor,
    pub resizing: bool,
}

pub(crate) fn resize_handle<S: 'static>(
    spec: ResizeHandleSpec,
    tokens: &ThemeTokens,
    on_key: impl Fn(&mut S, &Key) -> bool + 'static,
    on_drag: impl Fn(&mut S, &mut Drag) + 'static,
) -> El {
    let bar_color = if spec.resizing {
        tokens.accent
    } else {
        color_mix_srgb(tokens.accent, Color::TRANSPARENT, 0.45)
    };
    let (w, fill) = if spec.resizing {
        (3.0, bar_color)
    } else {
        (2.0, Color::TRANSPARENT)
    };
    let bar = el().w(w).h_full().my(8.0).radius(2.0).fill(fill).hover_fill(bar_color);
    let base = el().key(spec.key).absolute(spec.offset_x, 0.0).w(spec.hit_width).h_full();
    let base = base.cursor(spec.cursor).focusable(true).role("separator").label(spec.label).center();
    base.on_key(move |s: &mut S, ev, _tx| on_key(s, &ev.key))
        .on_drag(move |s: &mut S, drag: &mut Drag, _tx| on_drag(s, drag))
        .child(bar)
}

pub(crate) fn dispatch_resize_drag<S>(
    s: &mut S,
    drag: &mut Drag,
    start_w: f32,
    invert_dx: bool,
    clamp: impl Fn(f32) -> f32,
    set_resizing: impl Fn(&mut S, bool),
    resize_width: impl Fn(&mut S, f32),
) {
    match drag.phase {
        Phase::Down => {
            drag.data = start_w;
            set_resizing(s, true);
        }
        Phase::Move => {
            let delta = if invert_dx { -drag.dx } else { drag.dx };
            resize_width(s, clamp(drag.data + delta));
        }
        Phase::Up => set_resizing(s, false),
    }
}
