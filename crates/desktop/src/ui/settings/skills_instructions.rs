//! Settings sub-pages (Models, ProviderEditor, ModelEditor, ProtocolPicker, MCP, Skills,
//! Instructions) and reusable Dialog / ConfirmDialog shells.
//!
//! Mirrors `ManagePages.tsx`, `McpSettings.tsx`, `ProviderEditor.tsx`, `ModelEditor.tsx`,
//! `ProtocolPicker.tsx`, and `Dialog.tsx`.
//! Per `docs/decisions.md`, MCP setting cards never display approximate token counts.

use protocol::SkillMetadata;
use rune::{Color, Cursor, El, TextEdit, TextStyle, col, el, row, text};
use rune_kit::markdown::MarkdownStyle;
use rune_kit::syntax::SyntaxTheme;
use rune_kit::{Kit, TextArea, TextInput};

use crate::icons::{ARROW_LEFT, CHEVRON_RIGHT, CIRCLE_CHECK, REFRESH_CW, SEARCH, lucide};
use crate::state::AppStore;
use crate::state::copy::workspace_name;
use crate::state::workspace::workspace_key;
use crate::theme::{RADIUS_LG, RADIUS_PILL, RADIUS_SM, ThemeTokens, apply_shadows, color_mix_srgb};
use crate::ui::primitives::skills_cache_read_instant;

use super::{
    SettingsAction, SettingsUi, hline, lbl, primary_button, settings_card, settings_error_retry, text_btn,
};

use super::widgets::{page_frame, tab_pill};
use crate::ui::file_panel::{code_view, markdown_document_view};

#[expect(
    clippy::too_many_arguments,
    reason = "flat view builder parameters; single-use props struct adds boilerplate"
)]
pub(crate) fn skills_section_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    kit: &Kit,
    syn_theme: &SyntaxTheme,
    md_style: &MarkdownStyle,
    ui: &SettingsUi,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
    on_ui: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsUi + Clone + 'static,
) -> El {
    let root = store
        .active_workspace()
        .map(str::to_owned)
        .or_else(|| store.workspaces().first().map(|w| w.root.clone()));
    if let Some(ref skill) = ui.selected_skill {
        return skill_detail_view(skill, root.as_deref(), store, tokens, syn_theme, md_style, ui, on_action);
    }
    let catalog = root.as_deref().and_then(|r| store.skills.get(r, skills_cache_read_instant()));
    let skill_loading = ui.skill_loading;
    let r_act = on_action.clone();
    let refresh_btn = el()
        .role("button")
        .label("刷新 Skills 列表")
        .size(32.0, 32.0)
        .radius(9.0)
        .fill(tokens.card)
        .border(1.0, tokens.line_strong)
        .center()
        .cursor(if skill_loading {
            Cursor::Default
        } else {
            Cursor::Pointer
        })
        .opacity(if skill_loading { 0.5 } else { 1.0 })
        .hover_fill(tokens.fill_subtle)
        .on_press(move |s: &mut S| {
            if !skill_loading {
                r_act(s, SettingsAction::RefreshSkills);
            }
        })
        .child(if skill_loading {
            el().size(15.0, 15.0)
                .center()
                .rotate(ui.skill_spin_sec / 0.8 * std::f32::consts::TAU)
                .child(lucide(&REFRESH_CW, 15.0, tokens.ink_soft))
        } else {
            lucide(&REFRESH_CW, 15.0, tokens.ink_soft)
        });
    let (skills, diagnostics) = (
        catalog.map_or(&[][..], |c| c.skills.as_slice()),
        catalog.map_or(&[][..], |c| c.diagnostics.as_slice()),
    );
    let mut content = col().w_full().gap(12.0);
    if !skills.is_empty() {
        content = content.child(
            row()
                .w_full()
                .h(36.0)
                .px(12.0)
                .gap(8.0)
                .radius(RADIUS_LG)
                .fill(tokens.card)
                .border(1.0, tokens.line_strong)
                .center_y()
                .child(lucide(&SEARCH, 14.0, tokens.ink_faint))
                .child(
                    TextInput::new(&ui.skill_search)
                        .label("搜索 Skills")
                        .plain()
                        .placeholder(format!("搜索 {} 个技能…", skills.len()))
                        .on_edit_opt(move |s: &mut S| Some(&mut on_ui(s).skill_search))
                        .build(kit)
                        .grow(1.0),
                ),
        );
    }
    if let Some(ref err) = ui.skill_error {
        content = content.child(lbl(err, 12.5, 400.0, 17.0, tokens.danger_ink).wrap_anywhere());
    }
    if !diagnostics.is_empty() {
        let mut dbox = col()
            .w_full()
            .px(12.0)
            .py(12.0)
            .gap(4.0)
            .radius(RADIUS_LG)
            .fill(tokens.danger_soft)
            .border(1.0, color_mix_srgb(tokens.danger, Color::TRANSPARENT, 0.24))
            .child(lbl(
                format!("部分技能未能加载（{}）", diagnostics.len()),
                12.5,
                600.0,
                17.0,
                tokens.danger_ink,
            ));
        for d in diagnostics {
            dbox = dbox.child(lbl(d, 12.0, 400.0, 16.0, tokens.danger_ink).wrap_anywhere());
        }
        content = content.child(dbox);
    }
    let q = ui.skill_search.text.trim().to_ascii_lowercase();
    let filtered: Vec<&SkillMetadata> = skills
        .iter()
        .filter(|sk| {
            q.is_empty()
                || sk.name.to_ascii_lowercase().contains(&q)
                || sk.description.to_ascii_lowercase().contains(&q)
        })
        .collect();
    if ui.skill_loading && catalog.is_none() {
        content = content.child(lbl("读取中…", 12.5, 400.0, 17.0, tokens.ink_faint));
    } else if skills.is_empty() {
        content = content.child(lbl("没有可用的 Skills", 12.5, 400.0, 17.0, tokens.ink_faint));
    } else if filtered.is_empty() {
        content = content.child(lbl("没有匹配的 Skills", 12.5, 400.0, 17.0, tokens.ink_faint));
    } else {
        let mut list = col().w_full().px(4.0).py(4.0).gap(1.0);
        for sk in filtered {
            let (sk_c, o_act) = (sk.clone(), on_action.clone());
            let mut hline_row = row()
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .child(lbl(&sk.name, 13.5, 500.0, 19.0, tokens.ink).min_w(0.0).truncate());
            let scope = match (sk.user_invocable, sk.disable_model_invocation) {
                (false, true) => Some("不可调用"),
                (false, false) => Some("仅模型"),
                (true, true) => Some("仅手动"),
                (true, false) => None,
            };
            if let Some(tag) = scope {
                hline_row = hline_row.child(
                    el().px(6.0)
                        .py(1.0)
                        .shrink_by(0.0)
                        .radius(RADIUS_PILL)
                        .fill(tokens.soft_fill)
                        .child(lbl(tag, 11.0, 400.0, 14.0, tokens.ink_faint)),
                );
            }
            list = list.child(
                row()
                    .role("button")
                    .w_full()
                    .min_w(0.0)
                    .px(12.0)
                    .py(10.0)
                    .gap(12.0)
                    .radius(RADIUS_LG)
                    .center_y()
                    .cursor(Cursor::Pointer)
                    .hover_fill(tokens.soft_fill)
                    .on_press(move |s: &mut S| o_act(s, SettingsAction::SelectSkill(sk_c.clone())))
                    .child(
                        col().grow(1.0).min_w(0.0).gap(2.0).child(hline_row).child(
                            lbl(&sk.description, 12.5, 400.0, 18.0, tokens.ink_faint)
                                .wrap_anywhere()
                                .max_lines(2),
                        ),
                    )
                    .child(lucide(&CHEVRON_RIGHT, 14.0, tokens.ink_faint)),
            );
        }
        content = content.child(settings_card(vec![list], tokens));
    }
    page_frame("Skills", Some(refresh_btn), content, tokens)
}

#[expect(
    clippy::too_many_arguments,
    reason = "flat view builder parameters; single-use props struct adds boilerplate"
)]
pub(super) fn skill_detail_view<S: 'static>(
    skill: &SkillMetadata,
    root: Option<&str>,
    store: &AppStore,
    tokens: &ThemeTokens,
    syn_theme: &SyntaxTheme,
    md_style: &MarkdownStyle,
    ui: &SettingsUi,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
) -> El {
    let norm = crate::state::workspace::normalize_path(&skill.path);
    let doc = store
        .open_documents
        .get(&norm)
        .or_else(|| root.and_then(|r| store.open_documents.get(&format!("{}\0{norm}", workspace_key(r)))));
    let (b_act, t_act) = (on_action.clone(), on_action.clone());
    let mut nav = row()
        .w_full()
        .pr(36.0)
        .pb(10.0)
        .center_y()
        .child(
            row()
                .role("button")
                .gap(5.0)
                .px(8.0)
                .h(28.0)
                .radius(RADIUS_SM)
                .center_y()
                .cursor(Cursor::Pointer)
                .hover_fill(tokens.soft_fill)
                .on_press(move |s: &mut S| b_act(s, SettingsAction::BackToSkills))
                .child(lucide(&ARROW_LEFT, 14.0, tokens.ink_soft))
                .child(lbl("返回 Skills", 13.0, 400.0, 16.0, tokens.ink_soft)),
        )
        .child(el().grow(1.0));
    if doc.is_some() {
        nav = nav.child(text_btn(
            if ui.skill_show_source { "预览" } else { "源码" },
            tokens.ink_soft,
            tokens.soft_fill,
            false,
            move |s| t_act(s, SettingsAction::ToggleSkillSource),
        ));
    }
    let mut page = col().w_full().min_w(0.0).gap(8.0).child(nav).child(
        col()
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .pb(6.0)
            .child(lbl(&skill.name, 18.0, 600.0, 24.0, tokens.ink).wrap_anywhere())
            .child(
                text(doc.map_or(skill.path.as_str(), |d| d.path.as_str()))
                    .font(TextStyle::new(11.5, 400.0).mono())
                    .color(tokens.ink_soft)
                    .wrap_anywhere(),
            ),
    );
    if let Some(d) = doc {
        let body = if ui.skill_show_source {
            code_view(&d.content, "markdown", tokens, syn_theme)
        } else {
            markdown_document_view(&d.content, true, md_style)
        };
        page = page.child(el().w_full().min_w(0.0).scroll_x().child(body));
    } else if let Some(ref err) = ui.skill_error {
        page = page.child(settings_error_retry(err, "重试", tokens, move |s| {
            on_action(s, SettingsAction::RetrySkillDetail);
        }));
    } else {
        page = page.child(lbl("读取中…", 12.5, 400.0, 17.0, tokens.ink_faint));
    }
    crate::ui::motion::apply_slide_x_enter(page, ui.skill_detail_enter.progress(), 14.0)
}

pub(crate) fn instructions_section_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    kit: &Kit,
    ui: &SettingsUi,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
    on_ui: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsUi + Clone + 'static,
) -> El {
    let g_act = on_action.clone();
    let mut tabs = row()
        .self_start()
        .max_w_full()
        .scroll_x()
        .px(2.0)
        .py(2.0)
        .radius(RADIUS_LG)
        .fill(tokens.fill)
        .gap(2.0)
        .child(tab_pill("全局".into(), ui.instructions_target.is_none(), tokens, move |s| {
            g_act(s, SettingsAction::SelectInstructionsTarget(None));
        }));
    for ws in store.workspaces() {
        let key = workspace_key(&ws.root);
        let raw_root = ws.root.clone();
        let active = ui.instructions_target.as_deref().map(workspace_key).as_deref() == Some(key.as_str());
        let act = on_action.clone();
        tabs = tabs.child(tab_pill(workspace_name(ws), active, tokens, move |s| {
            act(s, SettingsAction::SelectInstructionsTarget(Some(raw_root.clone())));
        }));
    }
    let lookup = ui.instructions_target.as_deref().map(workspace_key);
    let dkey = lookup.clone().unwrap_or_else(|| "global".into());
    let saved = store.instructions.get(&lookup);
    let fallback = TextEdit::new(saved.map_or("", |d| d.content.as_str()));
    let draft = ui.instructions_drafts.get(&dkey).unwrap_or(&fallback);
    let dirty = saved.is_some_and(|d| draft.text != d.content);
    let dkey_e = dkey;
    let editor = TextArea::new(draft)
        .label("自定义指令内容")
        .plain()
        .return_inserts_newline(true)
        .disabled(saved.is_none() || ui.instructions_loading)
        .rows(20)
        .max_height(340.0)
        .scroll_bar(true)
        .on_edit_opt(move |s: &mut S| on_ui(s).instructions_drafts.get_mut(&dkey_e))
        .build(kit)
        .w_full();

    let mut status = row().gap(6.0).center_y();
    if ui.instructions_saved {
        status = status.child(lucide(&CIRCLE_CHECK, 14.0, tokens.positive)).child(lbl(
            "保存成功",
            12.0,
            400.0,
            16.0,
            tokens.positive,
        ));
    } else if ui.instructions_loading {
        status = status.child(lbl("读取中…", 12.0, 400.0, 16.0, tokens.ink_faint));
    } else if dirty {
        status = status.child(lbl("有未保存修改", 12.0, 400.0, 16.0, tokens.ink_faint));
    }
    let inst_path = saved.map_or(
        if ui.instructions_loading {
            "读取中…"
        } else {
            "—"
        },
        |d| d.path.as_str(),
    );
    let mut card = col()
        .w_full()
        .min_w(0.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .min_h(36.0)
                .px(14.0)
                .py(8.0)
                .fill(tokens.fill_subtle)
                .center_y()
                .child(
                    text(inst_path)
                        .font(TextStyle::new(11.5, 400.0).mono())
                        .color(tokens.ink_soft)
                        .help(saved.map_or("", |d| d.path.as_str()))
                        .truncate(),
                ),
        )
        .child(hline(tokens.line));
    if let Some(ref err) = ui.instructions_error {
        card =
            card.child(
                col().w_full().min_w(0.0).px(14.0).pt(10.0).child(
                    lbl(err, 12.5, 400.0, 17.0, tokens.danger_ink).w_full().min_w(0.0).wrap_anywhere(),
                ),
            );
    }
    card = card.child(el().w_full().px(14.0).py(10.0).child(editor)).child(hline(tokens.line)).child(
        row()
            .w_full()
            .px(14.0)
            .py(9.0)
            .fill(tokens.fill_subtle)
            .center_y()
            .child(status)
            .child(el().grow(1.0))
            .child(primary_button(
                if ui.instructions_saving {
                    "保存中…"
                } else {
                    "保存"
                },
                !dirty || ui.instructions_saving || ui.instructions_loading,
                tokens,
                move |s| on_action(s, SettingsAction::SaveInstructions),
            )),
    );
    let mut framed = apply_shadows(
        card.radius(14.0)
            .continuous_corners()
            .clip_rounded(14.0)
            .fill(tokens.card)
            .border(1.0, tokens.card_border),
        &tokens.shadows.card,
    );
    if ui.instructions_enter.is_active() {
        framed = framed.opacity(crate::ui::motion::ease_out(f64::from(ui.instructions_enter.progress())));
    }
    page_frame("自定义指令", None, col().w_full().gap(12.0).child(tabs).child(framed), tokens)
}
