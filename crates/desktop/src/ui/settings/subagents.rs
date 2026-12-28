use protocol::{SubagentField as Field, SubagentOptions, SubagentSettings};
use rune::{Cursor, El, col, el, row};
use std::collections::BTreeSet;

use crate::icons::{CHECK, lucide};
use crate::state::AppStore;
use crate::theme::ThemeTokens;
use crate::theme::apply_shadows;
use crate::ui::activity_icons::ActivityIcon;
use crate::ui::composer::{POPOVER_ROW_HEIGHT, module_switch, popover_row};
use crate::ui::primitives::up_down_chevron;

use super::widgets::page_frame;
use super::{
    SettingsAction, SettingsSection, SettingsUi, lbl, primary_button, settings_card, settings_error_retry,
};

const FOLLOW: &str = "跟随主代理";
const ROWS: [(Field, &str); 5] = [
    (Field::Model, "模型"),
    (Field::Instructions, "自定义指令"),
    (Field::Tools, "内置工具"),
    (Field::Skills, "技能"),
    (Field::Mcp, "MCP 服务"),
];

fn group_summary(field: Field, selection: &Option<BTreeSet<String>>) -> String {
    match selection {
        None => FOLLOW.to_owned(),
        Some(ids) if ids.is_empty() && field != Field::Tools => "关闭".to_owned(),
        Some(ids) if field == Field::Tools => format!("{} 个工具", ids.len() + 1),
        Some(ids) => ids.iter().map(|id| option_label(field, id)).collect::<Vec<_>>().join("、"),
    }
}

fn summary(field: Field, s: &SubagentSettings, options: &SubagentOptions) -> String {
    match field {
        Field::Model | Field::ReasoningEffort => super::subagent_selection(s)
            .map(|sel| {
                let duplicate = options
                    .models
                    .iter()
                    .any(|m| m.selection.model == sel.model && m.selection.provider != sel.provider);
                let mut name = if duplicate {
                    format!("{}/{}", sel.provider, sel.model)
                } else {
                    sel.model
                };
                if let Some(tier) = sel.reasoning {
                    name.push_str(" · ");
                    name.push_str(&tier);
                }
                name
            })
            .unwrap_or_else(|| FOLLOW.to_owned()),
        Field::Instructions => group_summary(field, &s.instructions),
        Field::Tools => group_summary(field, &s.tools),
        Field::Mcp => group_summary(field, &s.mcp),
        Field::Skills => match s.skills {
            None => FOLLOW,
            Some(true) => "开启",
            Some(false) => "关闭",
        }
        .to_owned(),
    }
}

fn option_label(field: Field, id: &str) -> &str {
    if field == Field::Mcp {
        return id;
    }
    match id {
        "code-exec" => "执行代码",
        "read" => "读取文件",
        "edit" => "编辑文件",
        "write" => "写入文件",
        "grep" => "搜索内容",
        "glob" => "查找文件",
        "todo" => "任务清单",
        "web" => "联网搜索与网页读取",
        "global-instructions" => "全局指令",
        "project-instructions" => "项目指令",
        _ => id,
    }
}

fn toggle<T: Ord + Clone>(set: &mut BTreeSet<T>, value: T) {
    if !set.remove(&value) {
        set.insert(value);
    }
}

type GroupSelector = fn(&mut SubagentSettings) -> &mut Option<BTreeSet<String>>;

fn choices(
    field: Field,
    options: &SubagentOptions,
    s: &SubagentSettings,
    store: &AppStore,
) -> Vec<(String, bool, SubagentSettings)> {
    let mut rows = Vec::new();
    let mut push = |label: &str, next: SubagentSettings| rows.push((label.to_owned(), &next == s, next));
    match field {
        Field::Model | Field::ReasoningEffort => {}
        Field::Skills => {
            for (label, skills) in [(FOLLOW, None), ("开启", Some(true)), ("关闭", Some(false))] {
                push(label, SubagentSettings { skills, ..s.clone() });
            }
        }
        Field::Instructions | Field::Tools | Field::Mcp => {
            let (ids, selector): (&[String], GroupSelector) = match field {
                Field::Instructions => (&options.instructions, |s| &mut s.instructions),
                Field::Tools => (&options.tools, |s| &mut s.tools),
                _ => (&options.mcp, |s| &mut s.mcp),
            };
            let mut follow = s.clone();
            let current = selector(&mut follow).take();
            push(FOLLOW, follow);
            let prefix = if field == Field::Mcp { "mcp:" } else { "" };
            let enabled = current.unwrap_or_else(|| {
                ids.iter()
                    .filter(|id| {
                        let key = format!("{prefix}{id}");
                        store.active_context_modules().iter().find(|m| m.id == key).map_or_else(
                            || !store.backend.prefs.disabled_modules.contains(&key),
                            |m| m.enabled,
                        )
                    })
                    .cloned()
                    .collect()
            });
            for id in ids {
                let mut next = s.clone();
                let selected = enabled.contains(id);
                toggle(selector(&mut next).get_or_insert_with(|| enabled.clone()), id.clone());
                rows.push((option_label(field, id).to_owned(), selected, next));
            }
        }
    }
    rows
}

pub(super) fn view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    ui: &SettingsUi,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
) -> El {
    let mut content = col().w_full().gap(12.0);
    if let Some(error) = &store.pending.subagent_settings_error {
        if store.ui.subagent_draft.is_none() {
            let retry = on_action.clone();
            content = content.child(settings_error_retry(error, "重试", tokens, move |s| {
                retry(s, SettingsAction::SelectSection(SettingsSection::Subagents));
            }));
        } else {
            content = content.child(lbl(error, 12.5, 400.0, 17.0, tokens.danger_ink).wrap_anywhere());
        }
    }
    let title = "子代理";
    let Some(options) = &store.backend.subagent_options else {
        return page_frame(title, None, content, tokens);
    };
    if let Some(unavailable) = &options.unavailable {
        content = content.child(lbl(unavailable, 12.5, 400.0, 17.0, tokens.danger_ink).wrap_anywhere());
    }
    if let Some(notice) = &options.notice {
        content = content.child(lbl(notice, 12.5, 400.0, 17.0, tokens.warning).wrap_anywhere());
    }
    let draft = store.ui.subagent_draft.as_ref().unwrap_or(&options.settings);
    let save = on_action.clone();
    let button = primary_button("保存", store.subagent_settings_to_save().is_none(), tokens, move |s| {
        save(s, SettingsAction::SaveSubagents);
    });
    let mut rows = Vec::new();
    for (field, label) in ROWS {
        let act = on_action.clone();
        let layout = on_action.clone();
        let expanded = ui.expanded_subagent == Some(field);
        let icon = match field {
            Field::Skills => ActivityIcon::ReadSkill,
            Field::Mcp => ActivityIcon::Mcp,
            Field::ReasoningEffort => ActivityIcon::Thinking,
            Field::Tools => ActivityIcon::OtherTool,
            Field::Model => ActivityIcon::Model,
            Field::Instructions => ActivityIcon::Instructions,
        };
        let value = summary(field, draft, options);
        rows.push(
            ui.icon_row(row(), format!("subagent-setting-{field:?}"), icon, tokens, on_action.clone())
                .w_full()
                .px(8.0)
                .h(50.0)
                .center_y()
                .role("button")
                .label(label)
                .expanded(expanded)
                .cursor(Cursor::Pointer)
                .on_layout(move |s: &mut S, rect| layout(s, SettingsAction::SubagentAnchor(field, rect)))
                .on_press(move |s: &mut S| act(s, SettingsAction::ToggleSubagentField(field)))
                .child(lbl(label, 13.5, 500.0, 18.0, tokens.ink).shrink_by(0.0))
                .child(el().grow(1.0))
                .child(
                    lbl(&value, 12.5, 400.0, 16.0, tokens.ink_soft)
                        .min_w(0.0)
                        .truncate()
                        .help_when_truncated(&value),
                )
                .child(up_down_chevron(
                    expanded,
                    14.0,
                    tokens.ink_faint,
                    1.75,
                    crate::ui::motion::smooth_anim(),
                )),
        );
    }
    content = content.child(settings_card(rows, tokens));
    page_frame(title, Some(button), content, tokens)
}

pub(super) fn picker<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    ui: &SettingsUi,
    viewport: (f32, f32),
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
    on_ui: impl Fn(&mut S) -> &mut SettingsUi + Clone + 'static,
) -> Option<El> {
    let field = ui.expanded_subagent?;
    let [x, y, w, h] = *ui.subagent_anchors.get(&field)?;
    let options = store.backend.subagent_options.as_ref()?;
    let draft = store.ui.subagent_draft.as_ref().unwrap_or(&options.settings);
    let close = on_action.clone();
    let dismiss = close.clone();
    let backdrop = el()
        .key("subagent-picker-backdrop")
        .modal(false, move |s: &mut S| dismiss(s, SettingsAction::ToggleSubagentField(field)))
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .transition(rune::Transition::none())
        .on_press(move |s: &mut S| close(s, SettingsAction::ToggleSubagentField(field)));
    if field == Field::Model {
        let width = crate::theme::MODEL_PICKER_WIDTH;
        let left = (x + w - width).clamp(8.0, (viewport.0 - width - 8.0).max(8.0));
        let selection = super::subagent_selection(draft);
        let follow = on_action.clone();
        let reset = SubagentSettings {
            model: None,
            reasoning_effort: None,
            ..draft.clone()
        };
        let mut header = row()
            .w_full()
            .h(30.0)
            .px(12.0)
            .center_y()
            .role("option")
            .label(FOLLOW)
            .cursor(Cursor::Pointer)
            .hover_fill(tokens.surface_hover)
            .on_press(move |s: &mut S| {
                follow(s, SettingsAction::EditSubagents(Box::new(reset.clone())));
                follow(s, SettingsAction::ToggleSubagentField(field));
            })
            .child(lbl(FOLLOW, 13.0, 400.0, 17.0, tokens.ink).grow(1.0));
        if selection.is_none() {
            header = header.child(lucide(&CHECK, 15.0, tokens.accent));
        }
        let menu = crate::ui::model_picker::model_picker_popover(
            store.backend.sync.bootstrap.as_ref().map(|b| &b.model_catalog),
            selection.as_ref(),
            store.backend.prefs.model_picker_style.resolve_sky(tokens.dark),
            tokens,
            &ui.subagent_model,
            Some(header),
            false,
            move |s: &mut S| &mut on_ui(s).subagent_model,
            move |s: &mut S, a| on_action(s, SettingsAction::PickSubagentModel(a)),
        );
        let panel = col().w(width).child(menu);
        let needed = crate::ui::model_picker::popover_list_height(
            store.backend.sync.bootstrap.as_ref().map(|b| &b.model_catalog),
        ) + 116.0;
        return Some(backdrop.child(if y >= needed {
            panel.pin(Some(left), None, None, Some(viewport.1 - y + 5.0))
        } else {
            panel.absolute(left, (y + h + 5.0).min((viewport.1 - needed).max(8.0)))
        }));
    }
    let multi = matches!(field, Field::Instructions | Field::Tools | Field::Mcp);
    let mut rows = Vec::new();
    for (index, (name, selected, next)) in choices(field, options, draft, store).into_iter().enumerate() {
        let is_toggle = multi && index > 0;

        let choose = on_action.clone();
        let mut option = popover_row(&format!("subagent-option-{field:?}-{index}"), &name, false)
            .px(8.0)
            .role(if is_toggle { "switch" } else { "option" })
            .checked(selected)
            .hover_fill(tokens.surface_hover)
            .on_press(move |s: &mut S| {
                choose(s, SettingsAction::EditSubagents(Box::new(next.clone())));
                if !is_toggle {
                    choose(s, SettingsAction::ToggleSubagentField(field));
                }
            });
        if is_toggle {
            option = module_switch(
                option,
                &name,
                selected,
                false,
                if selected {
                    tokens.ink_soft
                } else {
                    tokens.ink_faint
                },
                tokens,
            );
        } else {
            option = option.child(
                lbl(&name, 13.0, 400.0, 17.0, tokens.ink)
                    .min_w(0.0)
                    .grow(1.0)
                    .truncate()
                    .help_when_truncated(&name),
            );
            if selected {
                option = option.child(lucide(&CHECK, 15.0, tokens.accent));
            }
        }
        rows.push(option);
        if index == 0 && field == Field::Tools {
            let bash = popover_row("subagent-bash", "Bash", true).px(8.0).role("switch").checked(true);
            rows.push(module_switch(bash, "Bash", true, true, tokens.ink_soft, tokens));
        }
    }
    if field == Field::Mcp && options.mcp.is_empty() {
        rows.push(row().h(POPOVER_ROW_HEIGHT).px(8.0).center_y().child(lbl(
            "尚未配置 MCP 服务器",
            12.0,
            400.0,
            16.0,
            tokens.ink_faint,
        )));
    }
    let width = 224.0_f32.min(viewport.0 - 16.0);
    let wanted = rows.iter().fold(10.0_f32, |height, _| height + POPOVER_ROW_HEIGHT).min(330.0);
    let above = y - 14.0;
    let below = viewport.1 - y - h - 14.0;
    let up = above >= wanted || above >= below;
    let height = wanted.min(if up { above } else { below });
    let top = if up { y - height - 5.0 } else { y + h + 5.0 };
    let left = (x + w - width).clamp(8.0, (viewport.0 - width - 8.0).max(8.0));
    let menu = col()
        .key(format!("subagent-menu-{field:?}"))
        .w(width)
        .h(height)
        .padding(5.0)
        .radius(12.0)
        .continuous_corners()
        .fill(tokens.raised)
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .children(rows);
    Some(backdrop.child(apply_shadows(menu, &tokens.shadows.floating).absolute(left, top)))
}
