use rune::{Color, TextStyle};
use rune_kit::syntax::{Syntax, SyntaxTheme};
use rune_kit::{Kit, MarkdownStyle, ScrollBarStyle};

use super::{
    RADIUS_LG, RADIUS_MD, RADIUS_PANEL, RADIUS_SM, SPRING_DISCLOSURE, SPRING_POP, SPRING_SMOOTH, ThemeTokens,
    color_mix_srgb, hex,
};

pub fn build_kit(dark: bool, tokens: &ThemeTokens) -> Kit {
    let mut k = Kit::neutral(dark);
    k.dark = dark;
    k.c.page = tokens.canvas;
    k.c.bg_base = tokens.canvas;
    k.c.bg_deep = tokens.sidebar;
    k.c.layer_01 = tokens.fill_subtle;
    k.c.layer_02 = tokens.fill;
    k.c.layer_03 = tokens.fill_hover;
    k.c.layer_04 = tokens.button_hover;
    k.c.bg_inverse = tokens.ink;
    k.c.bg_contrast = tokens.ink;
    k.c.bg_button_neutral = tokens.surface_muted;
    k.c.bg_accent = tokens.accent;
    k.c.submit_fg = tokens.ink_on_accent;
    k.c.submit_icon = tokens.ink_on_accent;
    k.c.text_base = tokens.ink;
    k.c.text_muted = tokens.ink_soft;
    k.c.text_faint = tokens.ink_faint;
    k.c.text_inverse = tokens.canvas;
    k.c.text_contrast = tokens.canvas;
    k.c.text_accent = tokens.accent_ink;
    k.c.icon_base = tokens.ink;
    k.c.icon_muted = tokens.ink_soft;
    k.c.icon_faint = tokens.ink_faint;
    k.c.icon_inverse = tokens.canvas;
    k.c.icon_contrast = tokens.canvas;
    k.c.icon_accent = tokens.accent_ink;
    k.c.border_muted = tokens.line;
    k.c.border_base = tokens.card_border;
    k.c.border_strong = tokens.line_strong;
    k.c.border_focus = tokens.accent_focus_ring;
    k.c.hover = tokens.soft_fill;
    k.c.pressed = tokens.soft_fill_hover;
    k.c.scrim = tokens.backdrop_scrim;
    k.c.success.fg = tokens.positive;
    k.c.success.icon = tokens.diff_added_bar;
    k.c.success.bg = tokens.diff_added_bg;
    k.c.success.border = color_mix_srgb(tokens.positive, Color::TRANSPARENT, 0.25);
    k.c.warning.fg = tokens.warning;
    k.c.warning.icon = tokens.warning;
    k.c.warning.bg = color_mix_srgb(tokens.warning, tokens.canvas, if dark { 0.14 } else { 0.10 });
    k.c.warning.border = color_mix_srgb(tokens.warning, Color::TRANSPARENT, 0.28);
    k.c.danger.fg = tokens.danger_ink;
    k.c.danger.icon = tokens.danger;
    k.c.danger.bg = tokens.danger_soft;
    k.c.danger.border = color_mix_srgb(tokens.danger, Color::TRANSPARENT, 0.24);
    k.c.info.fg = tokens.accent_ink;
    k.c.info.icon = tokens.accent;
    k.c.info.bg = tokens.accent_soft;
    k.c.info.border = color_mix_srgb(tokens.accent, Color::TRANSPARENT, 0.24);
    k.c.surface_base = tokens.surface_muted;
    k.c.surface_weak = tokens.fill_subtle;
    k.c.surface_hover = tokens.surface_hover;
    k.c.surface_raised = tokens.raised;
    k.c.surface_raised_base = tokens.card;
    k.c.surface_raised_hover = tokens.fill_subtle;
    k.c.surface_float = tokens.raised;
    k.c.surface_disabled = tokens.surface_muted;
    k.c.border_weak = tokens.line;
    k.c.border_hover = tokens.line_strong;
    k.c.border_active = tokens.accent;
    k.c.border_disabled = tokens.line;
    k.c.text_strong = tokens.ink;
    k.c.text_weak = tokens.ink_soft;
    k.c.text_invert_strong = tokens.ink_on_accent;
    k.c.icon_weaker = tokens.ink_faint;
    k.c.std_border = tokens.line_strong;
    k.c.std_icon = tokens.ink_soft;
    k.c.std_icon_invert = tokens.ink_on_accent;
    k.c.std_icon_strong = tokens.ink;
    k.c.std_text = tokens.ink;

    k.elevation.raised = tokens.shadows.card.clone();
    k.elevation.floating = tokens.shadows.floating.clone();
    k.elevation.overlay = tokens.shadows.floating.clone();
    k.elevation.md = tokens.shadows.soft.clone();

    k.radius.xs = 4.0;
    k.radius.sm = RADIUS_SM;
    k.radius.md = RADIUS_MD;
    k.radius.lg = RADIUS_LG;
    k.radius.xl = RADIUS_PANEL;

    k.motion.control = SPRING_SMOOTH;
    k.motion.overlay = SPRING_POP;
    k.motion.disclosure = SPRING_DISCLOSURE;

    k.roles.meta = Some(tokens.ink_faint);
    k.roles.link = Some(tokens.accent_ink);
    k.roles.code = Some(tokens.ink);
    k.roles.added = Some(tokens.diff_added_ink);
    k.roles.removed = Some(tokens.diff_deleted_ink);
    k.roles.error = Some(tokens.danger_ink);

    k.ty.body = TextStyle::new(tokens.message_font_size, 400.0).lh(tokens.message_font_size * 1.68);
    k.ty.body_medium = TextStyle::new(tokens.message_font_size, 500.0).lh(tokens.message_font_size * 1.68);
    k.ty.ui = TextStyle::new(tokens.block_font_size, 400.0).lh(20.0);
    k.ty.ui_medium = TextStyle::new(tokens.block_font_size, 500.0).lh(20.0);
    k.ty.ui_compact = TextStyle::new(tokens.block_font_size, 400.0).lh(16.0);
    k.ty.mono = TextStyle::new(tokens.block_font_size, 400.0).mono().lh(tokens.block_font_size * 1.6);
    k
}

const GITHUB_LIGHT_PALETTE: [(Syntax, &str); 16] = [
    (Syntax::Keyword, "#d73a49"),
    (Syntax::String, "#032f62"),
    (Syntax::Number, "#005cc5"),
    (Syntax::Comment, "#6a737d"),
    (Syntax::Type, "#005cc5"),
    (Syntax::Function, "#6f42c1"),
    (Syntax::Property, "#005cc5"),
    (Syntax::Heading, "#005cc5"),
    (Syntax::Link, "#032f62"),
    (Syntax::Attribute, "#6f42c1"),
    (Syntax::Regex, "#032f62"),
    (Syntax::Operator, "#d73a49"),
    (Syntax::Variable, "#24292e"),
    (Syntax::Punctuation, "#24292e"),
    (Syntax::Inserted, "#22863a"),
    (Syntax::Deleted, "#b31d28"),
];

const GITHUB_DARK_PALETTE: [(Syntax, &str); 16] = [
    (Syntax::Keyword, "#f97583"),
    (Syntax::String, "#9ecbff"),
    (Syntax::Number, "#79b8ff"),
    (Syntax::Comment, "#6a737d"),
    (Syntax::Type, "#79b8ff"),
    (Syntax::Function, "#b392f0"),
    (Syntax::Property, "#79b8ff"),
    (Syntax::Heading, "#79b8ff"),
    (Syntax::Link, "#9ecbff"),
    (Syntax::Attribute, "#b392f0"),
    (Syntax::Regex, "#9ecbff"),
    (Syntax::Operator, "#f97583"),
    (Syntax::Variable, "#e1e4e8"),
    (Syntax::Punctuation, "#e1e4e8"),
    (Syntax::Inserted, "#85e89d"),
    (Syntax::Deleted, "#fdaeb7"),
];

/// GitHub Light/Dark syntax palette matching WebView2's Shiki `github-light` / `github-dark`.
pub fn build_syntax_theme(kit: &Kit, dark: bool) -> SyntaxTheme {
    let mut theme = SyntaxTheme::from_kit(kit);
    let palette = if dark {
        &GITHUB_DARK_PALETTE
    } else {
        &GITHUB_LIGHT_PALETTE
    };
    for &(kind, color_hex) in palette {
        theme = theme.with(kind, hex(color_hex));
    }
    theme
}

/// Builds Singularity's Markdown rendering style matching `conversation.css` typography,
/// spacing, inline code chips, blockquotes, full-width GFM tables, diff hues, and Mermaid styling.
pub fn build_markdown_style(kit: &Kit, tokens: &ThemeTokens) -> MarkdownStyle {
    let msg = tokens.message_font_size;
    let blk = tokens.block_font_size;
    let inline_bg = color_mix_srgb(tokens.ink, Color::TRANSPARENT, if tokens.dark { 0.08 } else { 0.045 });
    let body = TextStyle::new(msg, 400.0).lh((msg * 1.68).max(20.0));
    let heading = |scale: f32, lh: f32| TextStyle::new(msg * scale, 600.0).lh(lh).tracking(-0.015 * msg);
    let scroll_bar = ScrollBarStyle::from_kit(kit);
    let syn_theme = build_syntax_theme(kit, tokens.dark);

    let mut md = MarkdownStyle::from_kit(kit)
        .text(tokens.message_ink)
        .muted(tokens.ink_soft)
        .body_font(body)
        .strong_weight(600.0)
        .heading_color(tokens.ink)
        .lead_heading_margin(false)
        .heading_font(1, heading(1.16, (msg * 1.68).max(20.0)))
        .heading_margin(1, 14.0, 4.0)
        .heading_font(2, heading(1.08, (msg * 1.57).max(19.0)))
        .heading_margin(2, 14.0, 4.0)
        .heading_font(3, heading(1.02, (msg * 1.48).max(18.0)))
        .heading_margin(3, 14.0, 4.0)
        .heading_font(4, heading(0.98, (msg * 1.43).max(18.0)))
        .heading_margin(4, 10.0, 4.0)
        .paragraph_margin(0.0, 10.0)
        .list(20.0, 4.0)
        .list_markers_outside(true)
        .quote(tokens.line_strong, 2.0, 13.0, tokens.ink_soft)
        .rule(tokens.line)
        .link(tokens.accent_ink)
        .link_underline(tokens.accent_ink.alpha(0.4))
        .link_hover(tokens.accent)
        .inline_code_bg(inline_bg)
        .inline_code_text(tokens.ink)
        .inline_code_font(0.92, 400.0)
        .inline_code_pad(4.0)
        .code_block(Color::TRANSPARENT, Color::TRANSPARENT)
        .code_block_text(tokens.ink)
        .code_block_font(TextStyle::new((blk - 0.5).max(12.0), 400.0).mono().lh((blk * 1.65).max(20.0)))
        .code_block_padding(14.0, 10.0)
        .code_block_radius(0.0)
        .code_margin(10.0, 10.0)
        .code_scroll_bar(scroll_bar)
        .table_full_width(true)
        .table_outline(Some(tokens.line))
        .table_radius(RADIUS_LG)
        .table_rules(tokens.line)
        .table_header_fill(tokens.fill_subtle)
        .table_header_text(tokens.ink_soft)
        .table_header_weight(500.0)
        .table_header_rule(tokens.line)
        .table_cell_padding(10.0, 6.0)
        .table_font(TextStyle::new(blk, 400.0).lh((blk * 1.6).max(19.0)))
        .table_margin(10.0, 10.0)
        .table_fade(0.0)
        .table_scroll_bar(tokens.scrollbar_thumb, tokens.scrollbar_thumb_hover)
        .diff(tokens.diff_added_bg, tokens.diff_deleted_bg)
        .diff_text(tokens.diff_added_ink, tokens.diff_deleted_ink)
        .diff_hunk(tokens.ink_faint)
        .diagram(tokens.card, tokens.line_strong, tokens.mermaid_line)
        .diagram_surface(tokens.card, tokens.line, tokens.fill_subtle)
        .diagram_font(TextStyle::new(blk, 400.0).lh(18.0))
        .selection(tokens.accent_selection);
    let palette = if tokens.dark {
        &GITHUB_DARK_PALETTE
    } else {
        &GITHUB_LIGHT_PALETTE
    };
    for &(kind, _) in palette {
        md = md.syntax(kind, syn_theme.color(kind));
    }
    md
}
