//! Multi-tab file viewer and unified/split git diff panel.
//!
//! Mirrors `FilePanel.tsx`, `DocumentView.tsx`, `EditDiff.tsx`, `files.css`, and `edit-diff.css`.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use protocol::DiffStats;
use rune::{Color, Cursor, El, ScrollSpec, TextStr, TextStyle, col, el, rich_shared, row, text};
use rune_kit::syntax::{SyntaxTheme, lang_for_path};
use rune_kit::{Kit, Markdown};

use crate::icons::{CHECK, COPY, lucide};
use crate::state::workspace::split_path_name_dir;
use crate::theme::{RADIUS_SM, ThemeTokens, build_markdown_style, build_syntax_theme};
use crate::ui::primitives::{
    MdCodeFrameColors, hline, icon_button, lbl, markdown_code_link_href, md_code_frame,
};

use super::{
    CODE_ROW_HEIGHT, DIFF_ROW_HEIGHT, FilePanelAction, MAX_CODE_HIGHLIGHT_CACHE, MAX_DIFF_HIGHLIGHT_CACHE,
    diff_counts_badge, small_icon_btn_color, syntax_session,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    Context,
    Added,
    Deleted,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub number: u32,
    pub text: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunk {
    pub lines: Vec<DiffLine>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDiff {
    pub added: u32,
    pub deleted: u32,
    pub hunks: Vec<DiffHunk>,
    pub truncated: bool,
    pub has_header: bool,
}

pub fn parse_edit_diff(output: &str, diff_stats: Option<&DiffStats>) -> Option<ParsedDiff> {
    let lines: Vec<&str> = output.split('\n').collect();
    let header_counts = lines.first().and_then(|l| {
        let (a, b) = l.strip_prefix('+')?.split_once(" -")?;
        Some((a.parse().ok()?, b.parse().ok()?))
    });
    let (added, deleted) = match diff_stats {
        Some(s) => (s.added, s.deleted),
        None => header_counts?,
    };
    let (mut old_line, mut new_line) = (0u32, 0u32);
    let mut truncated = diff_stats.is_some_and(|s| s.truncated);
    let mut hunks = Vec::new();
    for &line in lines.iter().skip(usize::from(header_counts.is_some())) {
        if let Some((o, n)) = parse_hunk_header(line) {
            (old_line, new_line) = (o, n);
            hunks.push(DiffHunk { lines: Vec::new() });
        } else if line == "[Diff truncated]" {
            truncated = true;
        } else if line.is_empty() || line.starts_with('\\') {
            continue;
        } else {
            let hunk = hunks.last_mut()?;
            if let Some(rest) = line.strip_prefix('+') {
                hunk.lines.push(DiffLine {
                    kind: DiffLineKind::Added,
                    number: new_line,
                    text: rest.to_owned(),
                });
                new_line += 1;
            } else if let Some(rest) = line.strip_prefix('-') {
                hunk.lines.push(DiffLine {
                    kind: DiffLineKind::Deleted,
                    number: old_line,
                    text: rest.to_owned(),
                });
                old_line += 1;
            } else {
                let rest = line.strip_prefix(' ')?;
                hunk.lines.push(DiffLine {
                    kind: DiffLineKind::Context,
                    number: new_line,
                    text: rest.to_owned(),
                });
                old_line += 1;
                new_line += 1;
            }
        }
    }
    Some(ParsedDiff {
        added,
        deleted,
        hunks,
        truncated,
        has_header: header_counts.is_some(),
    })
}

pub(super) fn parse_hunk_header(line: &str) -> Option<(u32, u32)> {
    let (old_p, after) = line.strip_prefix("@@ -")?.split_once(" +")?;
    let new_p = after.split_once(" @@")?.0;
    Some((old_p.split(',').next()?.parse().ok()?, new_p.split(',').next()?.parse().ok()?))
}

pub(super) struct CachedDiffLine {
    pub(super) kind: DiffLineKind,
    number: TextStr,
    display: TextStr,
    is_empty: bool,
    spans: Rc<[rune::Span]>,
}

pub(super) struct CachedHighlightedDiff {
    added: u32,
    deleted: u32,
    truncated: bool,
    has_header: bool,
    pub(super) hunks: Vec<Vec<CachedDiffLine>>,
}

pub(super) struct LruCache<K, V> {
    map: BTreeMap<K, (u64, V)>,
    clock: u64,
    cap: usize,
}

impl<K: Ord + Clone, V: Clone> LruCache<K, V> {
    fn new(cap: usize) -> Self {
        Self { map: BTreeMap::new(), clock: 0, cap }
    }

    fn next_stamp(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    fn get(&mut self, key: &K) -> Option<V> {
        let stamp = self.next_stamp();
        let entry = self.map.get_mut(key)?;
        entry.0 = stamp;
        Some(entry.1.clone())
    }

    fn insert(&mut self, key: K, val: V) {
        let stamp = self.next_stamp();
        if let Some(entry) = self.map.get_mut(&key) {
            *entry = (stamp, val);
            return;
        }
        if self.map.len() >= self.cap
            && let Some(lru_key) = self.map.iter().min_by_key(|(_, (s, _))| *s).map(|(k, _)| k.clone())
        {
            self.map.remove(&lru_key);
        }
        self.map.insert(key, (stamp, val));
    }
}

pub(super) struct CachedCodeLine {
    number: TextStr,
    display: TextStr,
    is_empty: bool,
    spans: Rc<[rune::Span]>,
}

pub(super) type DiffCacheKey = (String, bool, u64);
pub(super) type CodeCacheKey = (String, bool, u64);
pub(super) type CachedCodeLines = Rc<[CachedCodeLine]>;

thread_local! {
    static DIFF_CACHE: RefCell<LruCache<DiffCacheKey, Option<Rc<CachedHighlightedDiff>>>> =
        RefCell::new(LruCache::new(MAX_DIFF_HIGHLIGHT_CACHE));
    static CODE_CACHE: RefCell<LruCache<CodeCacheKey, CachedCodeLines>> =
        RefCell::new(LruCache::new(MAX_CODE_HIGHLIGHT_CACHE));
}

fn empty_spans() -> Rc<[rune::Span]> {
    thread_local! {
        static EMPTY: Rc<[rune::Span]> = Rc::from([]);
    }
    EMPTY.with(Rc::clone)
}

fn cached_display(s: &str) -> (TextStr, bool) {
    if s.is_empty() {
        (TextStr::from_static(" "), true)
    } else {
        (TextStr::from_shared(Rc::from(s)), false)
    }
}

pub(super) fn hash_bytes(bytes: &[u8], stats: Option<&DiffStats>) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    if let Some(s) = stats {
        (s.added, s.deleted, s.truncated).hash(&mut h);
    }
    h.finish()
}

pub(super) fn cached_highlight_diff(
    path: &str,
    output: &str,
    diff_stats: Option<&DiffStats>,
    dark: bool,
    kit: &Kit,
) -> Option<Rc<CachedHighlightedDiff>> {
    let key = (path.to_owned(), dark, hash_bytes(output.as_bytes(), diff_stats));
    if let Some(hit) = DIFF_CACHE.with(|c| c.borrow_mut().get(&key)) {
        return hit;
    }
    let built = parse_edit_diff(output, diff_stats).map(|parsed| {
        let (lang, syn_theme) = (lang_for_path(path), build_syntax_theme(kit, dark));
        let hunks = highlight_hunks(&parsed.hunks, lang, &syn_theme);
        Rc::new(CachedHighlightedDiff {
            added: parsed.added,
            deleted: parsed.deleted,
            truncated: parsed.truncated,
            has_header: parsed.has_header,
            hunks,
        })
    });
    DIFF_CACHE.with(|c| c.borrow_mut().insert(key, built.clone()));
    built
}

pub(super) fn highlight_hunks(
    hunks: &[DiffHunk],
    lang: Option<&str>,
    syn_theme: &SyntaxTheme,
) -> Vec<Vec<CachedDiffLine>> {
    let total_lines: usize = hunks.iter().map(|h| h.lines.len()).sum();
    let mut old_src = String::new();
    let mut new_src = String::new();
    let mut maps: Vec<(bool, usize)> = Vec::with_capacity(total_lines);
    let (mut oi, mut ni, mut has_deleted, mut has_new) = (0usize, 0usize, false, false);
    for hunk in hunks {
        for l in &hunk.lines {
            match l.kind {
                DiffLineKind::Deleted => {
                    has_deleted = true;
                    maps.push((true, oi));
                    old_src.push_str(&l.text);
                    old_src.push('\n');
                    oi += 1;
                }
                // Feed context lines into both old and new grammars so deleted lines keep surrounding state.
                DiffLineKind::Context => {
                    has_new = true;
                    maps.push((false, ni));
                    old_src.push_str(&l.text);
                    old_src.push('\n');
                    new_src.push_str(&l.text);
                    new_src.push('\n');
                    oi += 1;
                    ni += 1;
                }
                DiffLineKind::Added => {
                    has_new = true;
                    maps.push((false, ni));
                    new_src.push_str(&l.text);
                    new_src.push('\n');
                    ni += 1;
                }
            }
        }
    }
    let mut old_s = has_deleted.then(|| syntax_session(lang, &old_src)).flatten();
    let mut new_s = has_new.then(|| syntax_session(lang, &new_src)).flatten();
    let empty = empty_spans();
    let mut cursor = 0usize;
    hunks
        .iter()
        .map(|hunk| {
            let mut out = Vec::with_capacity(hunk.lines.len());
            for line in &hunk.lines {
                let (is_old, li) = maps[cursor];
                cursor += 1;
                let spans = if is_old { old_s.as_mut() } else { new_s.as_mut() }
                    .and_then(|s| s.line_spans(li, syn_theme, 0))
                    .map_or_else(|| Rc::clone(&empty), |(_, v)| Rc::from(v));
                let (display, is_empty) = cached_display(&line.text);
                out.push(CachedDiffLine {
                    kind: line.kind,
                    number: TextStr::from_args(format_args!("{}", line.number)),
                    display,
                    is_empty,
                    spans,
                });
            }
            out
        })
        .collect()
}

pub(super) fn cached_highlight_code(
    code: &str,
    path_or_lang: &str,
    dark: bool,
    kit: &Kit,
) -> CachedCodeLines {
    let key = (path_or_lang.to_owned(), dark, hash_bytes(code.as_bytes(), None));
    if let Some(hit) = CODE_CACHE.with(|c| c.borrow_mut().get(&key)) {
        return hit;
    }
    let normalized = code.replace("\r\n", "\n");
    let lang = lang_for_path(path_or_lang).or(Some(path_or_lang)).filter(|l| !l.is_empty());
    let syn_theme = build_syntax_theme(kit, dark);
    let mut session = syntax_session(lang, &normalized);
    let empty = empty_spans();
    let lines: Vec<CachedCodeLine> = normalized
        .split('\n')
        .enumerate()
        .map(|(idx, line)| {
            let spans = session
                .as_mut()
                .and_then(|s| s.line_spans(idx, &syn_theme, 0))
                .map_or_else(|| Rc::clone(&empty), |(_, v)| Rc::from(v));
            let (display, is_empty) = cached_display(line);
            CachedCodeLine {
                number: TextStr::from_args(format_args!("{}", idx + 1)),
                display,
                is_empty,
                spans,
            }
        })
        .collect();
    let rc: CachedCodeLines = Rc::from(lines);
    CODE_CACHE.with(|c| c.borrow_mut().insert(key, Rc::clone(&rc)));
    rc
}

/// Renders a syntax-highlighted unified diff card matching `EditDiff.tsx` & `edit-diff.css`.
#[expect(
    clippy::too_many_arguments,
    reason = "flat parameter list for UI/state helper; wrapper struct adds boilerplate"
)]
pub fn edit_diff_view<S: 'static>(
    path: &str,
    output: &str,
    diff_stats: Option<&DiffStats>,
    bare: bool,
    embedded: bool,
    copied: bool,
    tokens: &ThemeTokens,
    kit: &Kit,
    on_open_file: Option<impl Fn(&mut S) + 'static>,
    on_copy: Option<impl Fn(&mut S, String) + 'static>,
) -> El {
    let cached = cached_highlight_diff(path, output, diff_stats, tokens.dark, kit);
    let (filename, _) = split_path_name_dir(path);
    let mut card = col().w_full().min_w(0.0);
    if !bare {
        let name_el = match on_open_file {
            Some(cb) => el()
                .role("button")
                .min_w(0.0)
                .shrink_by(1.0)
                .cursor(Cursor::Pointer)
                .px(6.0)
                .py(2.0)
                .radius(RADIUS_SM)
                .hover_fill(tokens.soft_fill)
                .help(path.to_owned())
                .on_press(cb)
                .child(lbl(filename, tokens.block_font_size, 400.0, 18.0, tokens.ink_soft).truncate()),
            None => lbl(filename, tokens.block_font_size, 400.0, 18.0, tokens.ink_soft).truncate(),
        };
        let mut head = row().w_full().min_h(34.0).px(12.0).py(5.0).gap(10.0).center_y().child(name_el);
        if let Some(ref d) = cached {
            head = head.child(diff_counts_badge(d.added, d.deleted, true, tokens)).child(el().grow(1.0));
            if let Some(copy_cb) = on_copy {
                let copy_txt = if d.has_header {
                    output.split_once('\n').map_or("", |(_, r)| r).to_owned()
                } else {
                    output.to_owned()
                };
                head = head.child(small_icon_btn_color(
                    if copied { "已复制" } else { "复制差异" },
                    if copied { &CHECK } else { &COPY },
                    13.0,
                    if copied { tokens.positive } else { tokens.ink_soft },
                    tokens,
                    move |s| copy_cb(s, copy_txt.clone()),
                ));
            }
        }
        card = card.child(head).child(hline(tokens.line));
    }
    if let Some(d) = cached {
        let mut body = col().w_full().min_w(0.0);
        for (idx, hunk) in d.hunks.iter().enumerate() {
            let hunk_el = render_unified_hunk(hunk, tokens);
            if idx > 0 {
                body = body.child(
                    col()
                        .w_full()
                        .min_w(0.0)
                        .mt(5.0)
                        .pt(5.0)
                        .border_sides([1.0, 0.0, 0.0, 0.0], tokens.line)
                        .child(hunk_el),
                );
            } else {
                body = body.child(hunk_el);
            }
        }
        let scroller = if bare {
            body
        } else {
            col()
                .w_full()
                .min_w(0.0)
                .max_h(360.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .child(body)
        };
        card = card.child(scroller);
        if d.truncated {
            card = card.child(hline(tokens.line)).child(el().px(12.0).py(8.0).child(lbl(
                "差异已截断（文件已完整写入）",
                tokens.meta_font_size,
                400.0,
                16.0,
                tokens.ink_soft,
            )));
        }
    } else {
        card = card.child(
            col().w_full().min_w(0.0).px(16.0).py(12.0).child(
                text(output)
                    .font(TextStyle::new(tokens.block_font_size, 400.0).lh(18.0))
                    .color(tokens.ink_faint)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere()
                    .selectable(true),
            ),
        );
    }
    if bare || embedded {
        card
    } else {
        card.radius(11.0).clip_rounded(11.0).border(1.0, tokens.line)
    }
}

pub(super) fn render_unified_hunk(lines: &[CachedDiffLine], tokens: &ThemeTokens) -> El {
    // Fixed non-selectable left gutter + horizontally scrollable selectable code column keeps
    // line numbers and diff accent bars pinned on horizontal scroll (matching `position: sticky`).
    let mut gutter_rows = Vec::with_capacity(lines.len());
    let mut code_rows = Vec::with_capacity(lines.len());
    let style = TextStyle::new(tokens.block_font_size, 400.0).lh(DIFF_ROW_HEIGHT);
    for line in lines {
        let (bg, bar, nc) = match line.kind {
            DiffLineKind::Added => (tokens.diff_added_bg, tokens.diff_added_bar, tokens.diff_added_ink),
            DiffLineKind::Deleted => {
                (tokens.diff_deleted_bg, tokens.diff_deleted_bar, tokens.diff_deleted_ink)
            }
            DiffLineKind::Context => (Color::TRANSPARENT, Color::TRANSPARENT, tokens.ink_soft),
        };
        let mut g = row()
            .w(56.0)
            .h(DIFF_ROW_HEIGHT)
            .pr(12.0)
            .center_y()
            .justify_end()
            .child(text(&line.number).font(style).color(nc));
        let mut c = row().w_full().h(DIFF_ROW_HEIGHT).pr(16.0).center_y().child(highlighted_line(
            &line.display,
            line.is_empty,
            &line.spans,
            tokens.ink,
            style,
        ));
        if bg != Color::TRANSPARENT {
            g = g.fill(bg);
            c = c.fill(bg);
        }
        if bar != Color::TRANSPARENT {
            g = g.border_sides([0.0, 0.0, 0.0, 4.0], bar);
        }
        gutter_rows.push(g);
        code_rows.push(c);
    }
    row().w_full().min_w(0.0).child(col().w(56.0).shrink_by(0.0).children(gutter_rows)).child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .scroll_x()
            .selection_group(true)
            .child(col().min_w_frac(1.0).children(code_rows)),
    )
}

fn highlighted_line(
    display: &TextStr,
    is_empty: bool,
    spans: &Rc<[rune::Span]>,
    default_color: Color,
    style: TextStyle,
) -> El {
    let el = if spans.is_empty() || is_empty {
        text(display)
    } else {
        rich_shared(display, Rc::clone(spans))
    };
    el.font(style).color(default_color).selectable(true)
}

/// Syntax-highlighted code viewer matching `DocumentView.tsx::CodeView`.
pub fn code_view(code: &str, path_or_lang: &str, tokens: &ThemeTokens, kit: &Kit) -> El {
    let lines = cached_highlight_code(code, path_or_lang, tokens.dark, kit);
    let mut gutter_rows = Vec::with_capacity(lines.len());
    let mut code_rows = Vec::with_capacity(lines.len());
    let num_style = TextStyle::new(12.0, 400.0).mono().lh(CODE_ROW_HEIGHT);
    let code_style = TextStyle::new(12.5, 400.0).mono().lh(CODE_ROW_HEIGHT);
    for line in lines.iter() {
        gutter_rows.push(
            row()
                .w(48.0)
                .h(CODE_ROW_HEIGHT)
                .pr(12.0)
                .center_y()
                .justify_end()
                .child(text(&line.number).font(num_style).color(tokens.ink_faint)),
        );
        code_rows.push(row().w_full().h(CODE_ROW_HEIGHT).pr(16.0).center_y().child(highlighted_line(
            &line.display,
            line.is_empty,
            &line.spans,
            tokens.ink,
            code_style,
        )));
    }
    row().w_full().min_w(0.0).child(col().w(48.0).shrink_by(0.0).children(gutter_rows)).child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .scroll_x()
            .selection_group(true)
            .child(col().min_w_frac(1.0).children(code_rows)),
    )
}

/// Renders Markdown file content (with optional YAML frontmatter hiding/fencing).
pub fn markdown_document_view(content: &str, hide_frontmatter: bool, tokens: &ThemeTokens, kit: &Kit) -> El {
    Markdown::new(transform_frontmatter(content, hide_frontmatter))
        .selectable(true)
        .scroll_wide(true)
        .render(&build_markdown_style(kit, tokens))
}

/// Interactive Markdown document view with links, copyable code blocks, and zoomable diagrams.
pub fn markdown_document_view_interactive<S: 'static>(
    content: &str,
    hide_frontmatter: bool,
    tokens: &ThemeTokens,
    kit: &Kit,
    on_action: impl Fn(&mut S, FilePanelAction) + Clone + 'static,
    copied_key: Option<&str>,
) -> El {
    let colors = MdCodeFrameColors::from_tokens(tokens);
    let (act_l, act_c, act_d) = (on_action.clone(), on_action.clone(), on_action);
    let copied = copied_key.map(str::to_owned);
    Markdown::new(transform_frontmatter(content, hide_frontmatter))
        .selectable(true)
        .scroll_wide(true)
        .on_link_key(0u8)
        .on_link(move |s: &mut S, url: &str| act_l(s, FilePanelAction::OpenMarkdownLink(url.to_owned())))
        .code_link(tokens.accent_ink, markdown_code_link_href)
        .code_frame_key((tokens.dark, copied.clone()))
        .code_frame(move |card, frame| {
            let ck = format!("fp-md-code-{}", frame.index);
            let is_copied = copied.as_deref() == Some(ck.as_str());
            let (src, act) = (frame.source.to_owned(), act_c.clone());
            let label = if is_copied { "已复制" } else { "复制代码" };
            let copy_btn = icon_button(
                26.0,
                RADIUS_SM,
                label,
                colors.soft_fill,
                lucide(
                    if is_copied { &CHECK } else { &COPY },
                    13.0,
                    if is_copied {
                        colors.positive
                    } else {
                        colors.ink_faint
                    },
                ),
                move |s| act(s, FilePanelAction::CopyDiff { key: ck.clone(), text: src.clone() }),
            )
            .help(label)
            .press_fill(colors.soft_fill_hover)
            .press_scale(0.94);
            md_code_frame(None, frame.language, card, copy_btn, colors, false, false, false, None)
        })
        .diagram_frame(move |card, frame| {
            let (src, act) = (frame.source.to_owned(), act_d.clone());
            el().w_full()
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut S| act(s, FilePanelAction::OpenDiagram(src.clone())))
                .child(el().w_full().min_w(0.0).scroll_x().child(card))
        })
        .render(&build_markdown_style(kit, tokens))
}

pub(super) fn transform_frontmatter(content: &str, hide: bool) -> String {
    let Some(rest) = content.strip_prefix("---\r\n").or_else(|| content.strip_prefix("---\n")) else {
        return content.to_owned();
    };
    let Some(end) = rest.find("\n---\r\n").or_else(|| rest.find("\n---\n")) else {
        return content.to_owned();
    };
    let (yaml, after) = (&rest[..end], &rest[end + 4..]);
    let body = after.strip_prefix("\r\n").or_else(|| after.strip_prefix('\n')).unwrap_or(after);
    if hide {
        body.trim_start_matches(['\r', '\n']).to_owned()
    } else {
        format!("```yaml\n{yaml}\n```\n\n{body}")
    }
}
