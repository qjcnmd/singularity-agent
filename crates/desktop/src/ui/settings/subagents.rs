use protocol::{BuiltinToolName, SubagentField as Field, SubagentOptions, SubagentSettings};
use rune::{Cursor, El, col, el, row};
use std::collections::BTreeSet;

use crate::icons::{CHECK, lucide};
use crate::state::AppStore;
use crate::theme::ThemeTokens;

use super::widgets::{chevron, page_frame};
use super::{
    SettingsAction, SettingsSection, SettingsUi, lbl, primary_button, settings_card, settings_error_retry,
    text_btn,
};

const FOLLOW: &str = "跟随主代理";
const ROWS: [(Field, &str); 7] = [
    (Field::Model, "模型"),
    (Field::ReasoningEffort, "思考程度"),
    (Field::ForkContext, "上下文"),
    (Field::Instructions, "指令"),
    (Field::Tools, "工具"),
    (Field::Skills, "Skills"),
    (Field::Mcp, "MCP"),
];

fn empty_label(field: Field) -> &'static str {
    match field {
        Field::Instructions => "仅系统提示词",
        Field::Tools => "仅 Bash",
        _ => "关闭",
    }
}

fn group_summary(field: Field, selection: &Option<BTreeSet<String>>) -> String {
    match selection {
        None => FOLLOW.to_owned(),
        Some(ids) if ids.is_empty() => empty_label(field).to_owned(),
        Some(ids) => format!("已选 {} 项", ids.len()),
    }
}

fn summary(field: Field, s: &SubagentSettings) -> String {
    match field {
        Field::Model => s
            .model
            .as_ref()
            .map(|selection| format!("{}/{}", selection.provider, selection.model))
            .unwrap_or_else(|| FOLLOW.to_owned()),
        Field::ReasoningEffort => match s.reasoning_effort.as_deref() {
            Some("default") => "模型默认".to_owned(),
            Some(tier) => tier.to_owned(),
            None => FOLLOW.to_owned(),
        },
        Field::ForkContext => if s.fork_context { "继承对话" } else { "独立" }.to_owned(),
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

fn option_label(id: &str) -> &str {
    if Some(id) == BuiltinToolName::CodeExec.module_id() {
        return "code_exec";
    }
    if Some(id) == BuiltinToolName::WebSearch.module_id() {
        return "web_*";
    }
    match id {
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
) -> Vec<(String, bool, SubagentSettings)> {
    let mut rows = Vec::new();
    let mut push = |label: &str, next: SubagentSettings| rows.push((label.to_owned(), &next == s, next));
    match field {
        Field::Model => {
            push(FOLLOW, SubagentSettings { model: None, ..s.clone() });
            for option in &options.models {
                let name = format!("{}/{}", option.selection.provider, option.selection.model);
                push(
                    &name,
                    SubagentSettings {
                        model: Some(option.selection.clone()),
                        ..s.clone()
                    },
                );
            }
        }
        Field::ReasoningEffort => {
            push(FOLLOW, SubagentSettings { reasoning_effort: None, ..s.clone() });
            let mut tiers = options
                .models
                .iter()
                .filter(|option| {
                    s.model.as_ref().is_none_or(|selection| {
                        selection.provider == option.selection.provider
                            && selection.model == option.selection.model
                    })
                })
                .flat_map(|option| option.reasoning_variants.iter().cloned())
                .collect::<Vec<_>>();
            tiers.sort();
            tiers.dedup();
            let tiers = crate::state::models::sort_reasoning_variants(Some(&tiers));
            push(
                "模型默认",
                SubagentSettings {
                    reasoning_effort: Some("default".into()),
                    ..s.clone()
                },
            );
            for tier in tiers {
                push(
                    &tier,
                    SubagentSettings {
                        reasoning_effort: Some(tier.clone()),
                        ..s.clone()
                    },
                );
            }
        }
        Field::ForkContext => {
            push("独立", SubagentSettings { fork_context: false, ..s.clone() });
            push("继承对话", SubagentSettings { fork_context: true, ..s.clone() });
        }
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
            let mut empty = s.clone();
            *selector(&mut empty) = Some(BTreeSet::new());
            push(empty_label(field), empty);
            if !ids.is_empty() {
                for id in ids {
                    let mut next = s.clone();
                    let selected = current.as_ref().is_some_and(|set| set.contains(id));
                    toggle(selector(&mut next).get_or_insert_default(), id.clone());
                    let label = if field == Field::Mcp { id } else { option_label(id) };
                    rows.push((label.to_owned(), selected, next));
                }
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
    } else if let Some(notice) = &options.notice {
        content = content.child(lbl(notice, 12.5, 400.0, 17.0, tokens.warning).wrap_anywhere());
    }
    let draft = store.ui.subagent_draft.as_ref().unwrap_or(&options.settings);
    let busy = store.pending.subagent_settings_busy;
    let save = on_action.clone();
    let button = primary_button("保存", busy || draft == &options.settings, tokens, move |s| {
        save(s, SettingsAction::SaveSubagents);
    });
    let mut rows = Vec::new();
    for (field, label) in ROWS {
        let act = on_action.clone();
        let locked = draft.locked.contains(&field);
        let expanded = ui.expanded_subagent == Some(field);
        let mut next = draft.clone();
        toggle(&mut next.locked, field);
        let lock = on_action.clone();
        let head = row()
            .w_full()
            .center_y()
            .gap(6.0)
            .px(8.0)
            .py(5.0)
            .child(
                row()
                    .role("button")
                    .label(label)
                    .expanded(expanded)
                    .key(format!("subagent-setting-{field:?}"))
                    .grow(1.0)
                    .min_w(0.0)
                    .px(8.0)
                    .h(38.0)
                    .center_y()
                    .gap(14.0)
                    .radius(9.0)
                    .cursor(Cursor::Pointer)
                    .hover_fill(tokens.surface_hover)
                    .on_press(move |s: &mut S| act(s, SettingsAction::ToggleSubagentField(field)))
                    .child(lbl(label, 13.5, 500.0, 18.0, tokens.ink).shrink_by(0.0))
                    .child(el().grow(1.0))
                    .child(
                        lbl(summary(field, draft), 12.5, 400.0, 16.0, tokens.ink_soft).min_w(0.0).truncate(),
                    )
                    .child(chevron(expanded, 15.0, tokens.ink_faint)),
            )
            .child(
                text_btn(
                    if locked { "已锁定" } else { "可覆盖" },
                    if locked {
                        tokens.accent_ink
                    } else {
                        tokens.ink_soft
                    },
                    tokens.soft_fill,
                    busy,
                    move |s| lock(s, SettingsAction::EditSubagents(Box::new(next.clone()))),
                )
                .key(format!("subagent-lock-{field:?}"))
                .shrink_by(0.0),
            );
        let mut block = col().w_full().child(head);
        if expanded {
            let mut list = col().w_full().px(14.0).pb(10.0);
            if field == Field::Mcp && options.mcp.is_empty() {
                list = list.child(el().px(8.0).py(5.0).child(lbl(
                    "尚未配置 MCP 服务器",
                    12.0,
                    400.0,
                    16.0,
                    tokens.ink_faint,
                )));
            }
            for (name, selected, next) in choices(field, options, draft) {
                let choose = on_action.clone();
                let mut option = row()
                    .w_full()
                    .h(32.0)
                    .px(10.0)
                    .center_y()
                    .gap(10.0)
                    .radius(8.0)
                    .role("checkbox")
                    .checked(selected)
                    .label(name.clone())
                    .cursor(Cursor::Pointer)
                    .hover_fill(tokens.surface_hover)
                    .on_press(move |s: &mut S| {
                        choose(s, SettingsAction::EditSubagents(Box::new(next.clone())));
                    })
                    .child(
                        lbl(
                            &name,
                            13.0,
                            400.0,
                            16.0,
                            if selected {
                                tokens.accent_ink
                            } else {
                                tokens.ink_soft
                            },
                        )
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                    );
                if selected {
                    option = option.child(lucide(&CHECK, 15.0, tokens.accent));
                }
                list = list.child(option);
            }
            block = block.child(list);
        }
        rows.push(block);
    }
    content = content.child(settings_card(rows, tokens));
    page_frame(title, Some(button), content, tokens)
}
