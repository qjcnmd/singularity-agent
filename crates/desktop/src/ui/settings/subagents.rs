use protocol::{BuiltinToolName, ContextGroup, SubagentField as Field, SubagentSettings};
use rune::{Cursor, El, col, el, row};
use std::collections::BTreeSet;

use crate::icons::{CHECK, lucide};
use crate::state::AppStore;
use crate::state::copy::context_group_label;
use crate::theme::ThemeTokens;

use super::sections::segmented;
use crate::ui::activity_icons::ActivityIcon;

use super::widgets::page_frame;
use super::{SettingsAction, SettingsSection, SettingsUi, lbl, settings_card, settings_error_retry};

const FOLLOW: &str = "跟随主代理";
const ROWS: [(Field, &str); 5] = [
    (Field::Model, "模型"),
    (Field::Instructions, context_group_label(ContextGroup::Instructions)),
    (Field::Tools, context_group_label(ContextGroup::Tools)),
    (Field::Skills, context_group_label(ContextGroup::Skills)),
    (Field::Mcp, context_group_label(ContextGroup::Mcp)),
];

fn option_label<'a>(store: &'a AppStore, field: Field, id: &'a str) -> &'a str {
    if field == Field::Tools
        && let Some(module) = store.active_context_modules().iter().find(|m| m.id == id)
    {
        return &module.label;
    }
    match (field, id) {
        (Field::Tools, "code-exec") => BuiltinToolName::CodeExec.as_str(),
        (Field::Tools, "web") => "web_*",
        (Field::Instructions, "global-instructions") => "全局指令",
        (Field::Instructions, "project-instructions") => "项目指令",
        _ => id,
    }
}

fn toggle<T: Ord + Clone>(set: &mut BTreeSet<T>, value: T) {
    if !set.remove(&value) {
        set.insert(value);
    }
}

fn group(field: Field, s: &mut SubagentSettings) -> &mut Option<BTreeSet<String>> {
    match field {
        Field::Instructions => &mut s.instructions,
        Field::Tools => &mut s.tools,
        Field::Mcp => &mut s.mcp,
        _ => unreachable!(),
    }
}

fn inherited(store: &AppStore, field: Field, ids: &[String]) -> BTreeSet<String> {
    let prefix = if field == Field::Mcp { "mcp:" } else { "" };
    let modules = store.active_context_modules();
    ids.iter()
        .filter(|id| {
            let key = format!("{prefix}{id}");
            modules
                .iter()
                .find(|m| m.id == key)
                .map_or_else(|| !store.backend.prefs.disabled_modules.contains(&key), |m| m.enabled)
        })
        .cloned()
        .collect()
}

fn model_section<S: 'static>(
    header: El,
    store: &AppStore,
    draft: &SubagentSettings,
    models: &[protocol::SubagentModelOption],
    tokens: &ThemeTokens,
    action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
) -> El {
    use crate::model_icons::{find_model_icon, render_model_icon};
    use crate::state::models::sort_reasoning_variants;
    use crate::ui::model_picker::ModelPickerAction;
    let catalog = store.backend.sync.bootstrap.as_ref().map(|b| &b.model_catalog);
    let parent = store.model_selection();
    let fixed = draft.model.is_some();
    let choose = |model: &protocol::ModelSelection| {
        let mut next = draft.clone();
        let mut current = next.model.take().or_else(|| parent.clone());
        if let Some(sel) = &mut current
            && fixed
        {
            sel.reasoning = next.reasoning_effort.clone();
        }
        let pick = ModelPickerAction::SelectModel {
            provider_id: model.provider.clone(),
            model_id: model.model.clone(),
        };
        next.model = pick.selection(catalog, current);
        next.reasoning_effort = next.model.as_mut().and_then(|m| m.reasoning.take());
        next
    };
    let mut next = draft.clone();
    if fixed {
        next.model = None;
        next.reasoning_effort = None;
    } else if let Some(default) = models
        .iter()
        .find(|m| {
            parent
                .as_ref()
                .is_some_and(|p| p.provider == m.selection.provider && p.model == m.selection.model)
        })
        .or_else(|| models.first())
    {
        next = choose(&default.selection);
    } else {
        return header.child(lbl("未配置", 12.5, 400.0, 16.0, tokens.ink_faint));
    }
    let switch = action.clone();
    let mut section = col().w_full().child(header.child(segmented(
        &[(false, FOLLOW), (true, "指定模型")],
        fixed,
        tokens,
        move |s: &mut S, value| {
            if value != fixed {
                switch(s, SettingsAction::EditSubagents(Box::new(next.clone())));
            }
        },
    )));
    let Some(selected) = draft.model.as_ref() else {
        return section;
    };
    let mut list = col().w_full();
    for model in models {
        let sel = &model.selection;
        let active = selected == sel;
        let title = if models
            .iter()
            .any(|m| m.selection.model == sel.model && m.selection.provider != sel.provider)
        {
            format!("{}/{}", sel.provider, sel.model)
        } else {
            sel.model.clone()
        };
        let mut line = row()
            .w_full()
            .h(34.0)
            .shrink_by(0.0)
            .px(8.0)
            .center_y()
            .gap(8.0)
            .radius(7.0)
            .role("radio")
            .label(&title)
            .checked(active)
            .hover_fill(tokens.surface_hover)
            .cursor(Cursor::Pointer);
        if let Some(icon) = catalog
            .and_then(|c| c.resolve_selection(sel))
            .and_then(|(_, m)| m.icon.as_deref())
            .and_then(find_model_icon)
        {
            line = line.child(render_model_icon(icon, 15.0, tokens.ink));
        }
        line = line
            .child(
                lbl(&title, 13.0, 400.0, 17.0, tokens.ink)
                    .min_w(0.0)
                    .truncate()
                    .help_when_truncated(&title),
            )
            .child(el().grow(1.0));
        if active {
            line = line.child(lucide(&CHECK, 15.0, tokens.accent));
        }
        let edit = action.clone();
        let value = choose(sel);
        list = list.child(line.on_press(move |s: &mut S| {
            if !active {
                edit(s, SettingsAction::EditSubagents(Box::new(value.clone())));
            }
        }));
    }
    section = section.child(col().w_full().pl(25.0).child(list));
    if let Some(m) = models.iter().find(|m| &m.selection == selected)
        && !m.reasoning_variants.is_empty()
    {
        let mut line = row()
            .w_full()
            .pl(33.0)
            .pr(8.0)
            .py(6.0)
            .gap(6.0)
            .center_y()
            .flex_wrap()
            .child(lbl("思考程度", 12.5, 400.0, 17.0, tokens.ink_soft))
            .child(el().grow(1.0));
        let mut variants = sort_reasoning_variants(Some(&m.reasoning_variants));
        if !variants.iter().any(|v| v == "default") {
            variants.insert(0, "default".into());
        }
        let current =
            variants.iter().position(|v| v == draft.reasoning_effort.as_deref().unwrap_or("default"));
        let labels = variants
            .iter()
            .enumerate()
            .map(|(i, v)| {
                (
                    Some(i),
                    if v == "default" {
                        "模型默认"
                    } else {
                        v.as_str()
                    },
                )
            })
            .collect::<Vec<_>>();
        let draft = draft.clone();
        let values = variants.clone();
        line = line.child(segmented(&labels, current, tokens, move |s: &mut S, index| {
            let mut next = draft.clone();
            next.reasoning_effort = index.and_then(|i| values.get(i).cloned());
            action(s, SettingsAction::EditSubagents(Box::new(next)));
        }));
        section = section.child(line);
    }
    section.pb(8.0)
}

pub(super) fn view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    ui: &SettingsUi,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
) -> El {
    let mut content = col().w_full().gap(12.0);
    if let Some(error) = &store.pending.subagent_settings_error {
        let retry = on_action.clone();
        let draft = store.ui.subagent_draft.clone();
        content = content.child(settings_error_retry(error, "重试", tokens, move |s| {
            retry(
                s,
                match &draft {
                    Some(value) => SettingsAction::EditSubagents(Box::new(value.clone())),
                    None => SettingsAction::SelectSection(SettingsSection::Subagents),
                },
            );
        }));
    }
    let title = "子代理";
    let Some(options) = &store.backend.subagent_options else {
        return page_frame(title, None, content, tokens);
    };
    if let Some(unavailable) = &options.unavailable {
        content = content.child(lbl(unavailable, 12.5, 400.0, 17.0, tokens.danger_ink).wrap_anywhere());
    }
    if let Some(notice) = &options.notice {
        let clean = on_action.clone();
        let resolved = options.settings.clone();
        if store.ui.subagent_draft.is_none() {
            content = content.child(
                row()
                    .w_full()
                    .center_y()
                    .gap(8.0)
                    .child(
                        lbl(notice, 12.5, 400.0, 17.0, tokens.warning).grow(1.0).min_w(0.0).wrap_anywhere(),
                    )
                    .child(super::text_btn(
                        "移除无效项",
                        tokens.accent_ink,
                        tokens.soft_fill,
                        false,
                        move |s| {
                            clean(s, SettingsAction::EditSubagents(Box::new(resolved.clone())));
                        },
                    )),
            );
        }
    }
    let draft = store.ui.subagent_draft.as_ref().unwrap_or(&options.settings);
    let mut rows = Vec::new();
    for (field, label) in ROWS {
        let act = on_action.clone();
        let mut next = draft.clone();
        let icon = match field {
            Field::Skills => ActivityIcon::ReadSkill,
            Field::Mcp => ActivityIcon::Mcp,
            Field::ReasoningEffort => ActivityIcon::Thinking,
            Field::Tools => ActivityIcon::OtherTool,
            Field::Model => ActivityIcon::Model,
            Field::Instructions => ActivityIcon::Instructions,
        };
        let header = ui
            .icon_row(row(), format!("subagent-setting-{field:?}"), icon, tokens, on_action.clone())
            .w_full()
            .px(8.0)
            .min_h(50.0)
            .center_y()
            .child(lbl(label, 13.5, 500.0, 18.0, tokens.ink).shrink_by(0.0))
            .child(el().grow(1.0));
        let mut section = col().w_full();
        match field {
            Field::Model => {
                section = model_section(header, store, draft, &options.models, tokens, act);
            }
            Field::Skills => {
                section = section.child(header.child(segmented(
                    &[(None, FOLLOW), (Some(true), "开启"), (Some(false), "关闭")],
                    draft.skills,
                    tokens,
                    move |s: &mut S, skills| {
                        act(
                            s,
                            SettingsAction::EditSubagents(Box::new(SubagentSettings {
                                skills,
                                ..next.clone()
                            })),
                        );
                    },
                )));
            }
            Field::ReasoningEffort => unreachable!(),
            _ => {
                let ids = match field {
                    Field::Tools => &options.tools,
                    Field::Instructions => &options.instructions,
                    _ => &options.mcp,
                };
                let current = group(field, &mut next).take();
                let custom = current.is_some();
                if ids.is_empty() && !custom {
                    section = section.child(header.child(lbl("未配置", 12.5, 400.0, 16.0, tokens.ink_faint)));
                } else {
                    *group(field, &mut next) = if custom {
                        None
                    } else {
                        Some(inherited(store, field, ids))
                    };
                    section = section.child(header.child(segmented(
                        &[(false, FOLLOW), (true, "自定义")],
                        custom,
                        tokens,
                        move |s: &mut S, value| {
                            if value != custom {
                                act(s, SettingsAction::EditSubagents(Box::new(next.clone())));
                            }
                        },
                    )));
                    if let Some(selected) = current {
                        let mut items = Vec::new();
                        if field == Field::Tools {
                            items.push(item(field, BuiltinToolName::Bash.as_str(), true, true, tokens));
                        }
                        for id in ids {
                            let mut changed = draft.clone();
                            let mut updated = selected.clone();
                            toggle(&mut updated, id.clone());
                            *group(field, &mut changed) = Some(updated);
                            let edit = on_action.clone();
                            items.push(
                                item(
                                    field,
                                    option_label(store, field, id),
                                    selected.contains(id),
                                    false,
                                    tokens,
                                )
                                .cursor(Cursor::Pointer)
                                .on_press(move |s: &mut S| {
                                    edit(s, SettingsAction::EditSubagents(Box::new(changed.clone())));
                                }),
                            );
                        }
                        let mut grid = col().w_full().pl(33.0).pr(8.0).pb(12.0);
                        if field == Field::Tools {
                            grid = grid.children(items);
                        } else {
                            let mut items = items.into_iter();
                            while let Some(first) = items.next() {
                                grid = grid.child(
                                    row()
                                        .w_full()
                                        .gap(12.0)
                                        .child(first)
                                        .child(items.next().unwrap_or_else(|| el().w(0.0).grow(1.0))),
                                );
                            }
                        }
                        section = section.child(grid);
                    }
                }
            }
        }
        rows.push(section.clip_rounded(0.0));
    }
    content = content.child(settings_card(rows, tokens));
    page_frame(title, None, content, tokens)
}

fn item(field: Field, label: &str, checked: bool, locked: bool, tokens: &ThemeTokens) -> El {
    if field == Field::Tools {
        let line = row()
            .w_full()
            .h(30.0)
            .center_y()
            .role("switch")
            .checked(checked)
            .focusable(!locked)
            .label(label);
        return crate::ui::composer::module_switch(
            line,
            label,
            checked,
            locked,
            if checked {
                tokens.ink_soft
            } else {
                tokens.ink_faint
            },
            tokens,
        );
    }
    row()
        .w(0.0)
        .grow(1.0)
        .h(32.0)
        .gap(9.0)
        .center_y()
        .role("checkbox")
        .checked(checked)
        .label(label)
        .child(checkbox(checked, tokens))
        .child(lbl(label, 13.0, 400.0, 17.0, tokens.ink).min_w(0.0).truncate().help_when_truncated(label))
}

fn checkbox(checked: bool, tokens: &ThemeTokens) -> El {
    let mark = el().w(14.0).h(14.0).shrink_by(0.0).radius(4.0).center();
    if checked {
        mark.fill(tokens.accent).child(lucide(&CHECK, 12.0, tokens.ink_on_accent))
    } else {
        mark.border(1.0, tokens.ink_faint)
    }
}
