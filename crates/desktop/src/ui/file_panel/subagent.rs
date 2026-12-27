use protocol::{HistoryItem, HistoryMessageRole, ToolStatus};
use rune::{Color, Cursor, El, col, el, row};
use rune_kit::markdown::MarkdownStyle;

use super::{FilePanelAction, ROTATE_CW, markdown_document_view, small_icon_btn};
use crate::state::AppStore;
use crate::state::copy::{format_token_count, format_turn_duration};
use crate::state::tool_catalog::{first_line, get_tool_spec, tool_argument, tool_summary};
use crate::theme::ThemeTokens;
use crate::ui::primitives::lbl;
use crate::ui::right_rail::{chevron_glyph, hover_tint};

pub(super) fn toolbar<S: 'static>(
    bar: El,
    store: &AppStore,
    agent_id: &str,
    tokens: &ThemeTokens,
    action: impl Fn(&mut S, FilePanelAction) + 'static,
) -> El {
    let Some(agent) = store
        .backend
        .sync
        .session
        .as_ref()
        .and_then(|s| s.subagents.iter().find(|a| a.agent_id == agent_id))
    else {
        return bar;
    };
    let model = &agent.selection;
    let id = agent.agent_id.as_str();
    let short_id = id.get(id.len().saturating_sub(8)..).unwrap_or(id);
    let mut info = format!("{short_id} · {}/{}", model.provider, model.model);
    if let Some(effort) = &model.reasoning {
        info.push_str(" · ");
        info.push_str(effort);
    }
    if let Some(usage) = agent.usage.as_ref().and_then(|u| u.tokens) {
        info.push_str(" · ");
        info.push_str(&format_token_count(usage.total_tokens));
        info.push_str(" tokens");
    }
    bar.child(lbl(info, 12.0, 460.0, 16.0, tokens.ink_soft).help(id).min_w(0.0).grow(1.0).truncate())
        .child(small_icon_btn("刷新执行记录", &ROTATE_CW, 13.0, tokens, move |s| {
            action(s, FilePanelAction::RefreshSubagent);
        }))
}

fn paragraph(body: &str, color: Color) -> El {
    lbl(body, 13.0, 400.0, 20.0, color).w_full().min_w(0.0).wrap_anywhere().selectable(true)
}

pub(super) fn history<S: 'static>(
    store: &AppStore,
    agent_id: &str,
    expanded_item: Option<&str>,
    tokens: &ThemeTokens,
    md_style: &MarkdownStyle,
    action: impl Fn(&mut S, FilePanelAction) + Clone + 'static,
) -> El {
    let Some(session) = &store.backend.sync.session else {
        return el();
    };
    let Some(detail) = session.subagent_detail.as_ref().filter(|d| d.agent_id == agent_id) else {
        return el();
    };
    let agent_error =
        session.subagents.iter().find(|a| a.agent_id == agent_id).and_then(|a| a.error.as_ref());
    let mut history = col().w_full().min_w(0.0).px(16.0).pb(20.0).gap(10.0).selection_group(true);
    if let Some(data) = &detail.history {
        match data {
            Err(err) => history = history.child(paragraph(&err.message, tokens.danger_ink)),
            Ok(record) => {
                for turn in &record.turns {
                    for item in &turn.items {
                        history = history.child(history_item(
                            item,
                            tokens,
                            md_style,
                            expanded_item,
                            action.clone(),
                        ));
                    }
                    if let Some(error) = &turn.error
                        && agent_error != Some(&error.message)
                    {
                        history = history.child(paragraph(&error.message, tokens.danger_ink));
                    }
                }
            }
        }
    }
    if let Some(error) = agent_error {
        history = history.child(paragraph(error, tokens.danger_ink));
    }
    history
}

fn history_item<S: 'static>(
    item: &HistoryItem,
    tokens: &ThemeTokens,
    md_style: &MarkdownStyle,
    expanded_item: Option<&str>,
    action: impl Fn(&mut S, FilePanelAction) + 'static,
) -> El {
    let expanded = expanded_item == Some(item.id());
    let (title, color, content) = match item {
        HistoryItem::Message { role, text, .. } => {
            let label = match role {
                HistoryMessageRole::Assistant => "子代理",
                HistoryMessageRole::User => "主代理",
            };
            return col().w_full().gap(2.0).child(lbl(label, 12.0, 550.0, 16.0, tokens.ink_faint)).child(
                match role {
                    HistoryMessageRole::Assistant => markdown_document_view(text, false, md_style),
                    HistoryMessageRole::User => paragraph(text, tokens.ink),
                },
            );
        }
        HistoryItem::Thinking { text, .. } => {
            ("思考".into(), tokens.ink_faint, expanded.then(|| text.clone()))
        }
        HistoryItem::Compaction { summary, .. } => {
            ("压缩摘要".into(), tokens.ink_soft, expanded.then(|| summary.clone()))
        }
        HistoryItem::CompactionResult { message, .. } => {
            return message.as_deref().map_or_else(el, |msg| paragraph(msg, tokens.ink_soft));
        }
        HistoryItem::Tool { name, args, result, status, .. } => {
            let color = if *status == ToolStatus::Failed {
                tokens.danger_ink
            } else {
                tokens.ink_soft
            };
            let mut title = get_tool_spec(name).and_then(|s| s.title).unwrap_or(name).to_owned();
            if let Some(arg) = tool_summary(name, args).or_else(|| tool_argument(name, args)) {
                title.push_str(" · ");
                title.push_str(&first_line(&arg));
            }
            let output = expanded.then(|| {
                let mut body = args.to_string();
                if let Some(result) = result {
                    if let Some(ms) = result.duration_ms {
                        body.push_str(" · ");
                        body.push_str(&format_turn_duration(ms));
                    }
                    body.push('\n');
                    body.push_str(&result.output);
                }
                body
            });
            (title, color, output)
        }
    };
    let id = item.id().to_owned();
    let head = row()
        .key(format!("agent-item-{id}"))
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .center_y()
        .h(22.0)
        .role("button")
        .expanded(expanded)
        .cursor(Cursor::Pointer)
        .radius(5.0)
        .hover_fill(hover_tint(tokens))
        .on_press(move |s: &mut S| action(s, FilePanelAction::ToggleSubagentActivity(id.clone())))
        .child(chevron_glyph(expanded, 10.0, color))
        .child(lbl(title, 12.5, 450.0, 17.0, color).grow(1.0).min_w(0.0).truncate());
    col()
        .w_full()
        .min_w(0.0)
        .child(head)
        .children(content.map(|body| paragraph(&body, tokens.ink_soft)))
}
