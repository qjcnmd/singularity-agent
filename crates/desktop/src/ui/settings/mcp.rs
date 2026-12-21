//! Settings sub-pages (Models, ProviderEditor, ModelEditor, ProtocolPicker, MCP, Skills,
//! Instructions) and reusable Dialog / ConfirmDialog shells.
//!
//! Mirrors `ManagePages.tsx`, `McpSettings.tsx`, `ProviderEditor.tsx`, `ModelEditor.tsx`,
//! `ProtocolPicker.tsx`, and `Dialog.tsx`.
//! Per `docs/decisions.md`, MCP setting cards never display approximate token counts.

use protocol::{McpConnectionState, McpTransportConfig};
use rune::{Cursor, El, ScrollSpec, TextStyle, col, el, row, text};
use rune_kit::Kit;

use crate::state::AppStore;
use crate::state::workspace::workspace_key;
use crate::theme::ThemeTokens;

use super::{
    McpFormState, McpTransportKind, SettingsAction, SettingsUi, field_col, hline, lbl, primary_button,
    secondary_button, settings_card, text_btn,
};

use super::widgets::{area_field, chevron, dialog_shell, input_field, page_frame, tab_pill};

pub(crate) fn mcp_section_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    ui: &SettingsUi,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
) -> El {
    let servers = store
        .active_workspace()
        .and_then(|r| store.mcp_servers.get(&Some(workspace_key(r))))
        .or_else(|| store.mcp_servers.get(&None))
        .map_or(&[][..], Vec::as_slice);
    let mut rows = Vec::new();
    for state in servers {
        let srv = &state.server;
        let open = ui.mcp_expanded_id.as_deref() == Some(srv.server_id.as_str());
        let (tl, ep) = match &srv.transport {
            McpTransportConfig::Stdio { command, args, .. } => {
                ("stdio", format!("{command} {}", args.join(" ")).trim().to_owned())
            }
            McpTransportConfig::Http { url, .. } => ("HTTP", url.clone()),
        };
        // Per docs/decisions.md: MCP settings cards show tool count only, never approximate tokens.
        let (sl, sc) = match &state.connection {
            McpConnectionState::NotConnected => ("尚未连接".into(), tokens.ink_faint),
            McpConnectionState::Connecting => ("连接中…".into(), tokens.warning),
            McpConnectionState::Connected { tools } => (format!("{} 个工具", tools.len()), tokens.positive),
            McpConnectionState::Failed { .. } => ("连接失败".into(), tokens.danger_ink),
        };
        let (sid, t_act) = (srv.server_id.clone(), on_action.clone());
        let mut head = row().w_full().px(8.0).py(4.0).gap(6.0).center_y().child(
            row()
                .role("button")
                .expanded(open)
                .grow(1.0)
                .min_w(0.0)
                .px(8.0)
                .py(8.0)
                .gap(12.0)
                .radius(12.0)
                .center_y()
                .cursor(Cursor::Pointer)
                .hover_fill(tokens.surface_hover)
                .on_press(move |s: &mut S| t_act(s, SettingsAction::ToggleMcpServer(sid.clone())))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(lbl(&srv.server_id, 13.5, 500.0, 18.0, tokens.ink).truncate())
                        .child(
                            text(format!("{tl} · {ep}"))
                                .font(TextStyle::new(11.5, 400.0).mono())
                                .color(tokens.ink_faint)
                                .truncate(),
                        ),
                )
                .child(lbl(sl, 12.0, 400.0, 16.0, sc))
                .child(chevron(open, 15.0, tokens.ink_faint)),
        );
        if open {
            let (e_srv, r_srv, e_act, r_act) =
                (srv.clone(), srv.clone(), on_action.clone(), on_action.clone());
            head = head
                .child(text_btn("编辑", tokens.ink_soft, tokens.soft_fill, false, move |s| {
                    e_act(s, SettingsAction::EditMcp(e_srv.clone()));
                }))
                .child(text_btn("删除", tokens.danger_ink, tokens.danger_soft, false, move |s| {
                    r_act(s, SettingsAction::RequestRemoveMcp(r_srv.clone()));
                }));
        }
        let mut item = col().w_full().child(head);
        let detail_opt = match &state.connection {
            McpConnectionState::Failed { error } => {
                let (rid, ract) = (srv.server_id.clone(), on_action.clone());
                Some(
                    col().w_full().child(hline(tokens.line)).child(
                        col()
                            .w_full()
                            .px(14.0)
                            .py(12.0)
                            .gap(10.0)
                            .child(lbl(error, 12.5, 400.0, 17.0, tokens.danger_ink).wrap_anywhere())
                            .child(secondary_button(
                                "重试连接",
                                ui.mcp_busy || ui.mcp_loading,
                                tokens,
                                move |s| ract(s, SettingsAction::ReconnectMcp(rid.clone())),
                            )),
                    ),
                )
            }
            McpConnectionState::Connected { tools } if !tools.is_empty() => {
                let mut tl_el = col().w_full().px(14.0).py(6.0);
                for (idx, tool) in tools.iter().enumerate() {
                    if idx > 0 {
                        tl_el = tl_el.child(hline(tokens.line));
                    }
                    let mut t = col().w_full().min_w(0.0).py(7.0).gap(3.0).child(
                        text(&tool.name)
                            .font(TextStyle::new(12.0, 500.0).mono())
                            .color(tokens.ink)
                            .wrap_anywhere(),
                    );
                    if !tool.description.is_empty() {
                        t = t.child(
                            lbl(&tool.description, 12.0, 400.0, 17.0, tokens.ink_soft).wrap_anywhere(),
                        );
                    }
                    tl_el = tl_el.child(t);
                }
                Some(col().w_full().child(hline(tokens.line)).child(tl_el))
            }
            _ => None,
        };
        if let Some(detail) = detail_opt {
            item = item.child(
                el().key(format!("mcp-body-{}", srv.server_id))
                    .w_full()
                    .animated_height_auto(open, crate::ui::motion::smooth_anim())
                    .child(detail),
            );
        }
        rows.push(item);
    }
    let add = on_action.clone();
    rows.push(
        el().role("button")
            .w_full()
            .min_h(48.0)
            .px(14.0)
            .center_y()
            .cursor(Cursor::Pointer)
            .hover_fill(tokens.surface_hover)
            .on_press(move |s: &mut S| add(s, SettingsAction::OpenNewMcp))
            .child(lbl("添加 MCP", 13.5, 400.0, 18.0, tokens.accent_ink)),
    );
    let mut content = col().w_full().gap(12.0);
    if let Some(ref err) = ui.mcp_error {
        content = content.child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(lbl(err, 12.5, 400.0, 17.0, tokens.danger_ink).grow(1.0).min_w(0.0).wrap_anywhere())
                .child(
                    text_btn("重新读取", tokens.accent_ink, tokens.soft_fill, false, move |s| {
                        on_action(s, SettingsAction::RetryLoadMcp);
                    })
                    .shrink_by(0.0),
                ),
        );
    }
    page_frame("MCP", None, content.child(settings_card(rows, tokens)), tokens)
}

#[expect(
    clippy::too_many_arguments,
    reason = "flat parameter list for UI/state helper; wrapper struct adds boilerplate"
)]
pub(crate) fn mcp_editor_dialog<S: 'static>(
    form: &McpFormState,
    busy: bool,
    mutation_error: Option<&str>,
    enter_progress: f32,
    viewport_size: (f32, f32),
    tokens: &ThemeTokens,
    kit: &Kit,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
    on_ui: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsUi + Clone + 'static,
) -> El {
    let (li, la, lb) = (on_ui.clone(), on_action.clone(), on_action.clone());
    let mut f = col()
        .w_full()
        .px(24.0)
        .py(8.0)
        .gap(12.0)
        .child(input_field("名称", &form.server_id, "", false, !form.is_new, tokens, kit, move |s| {
            li(s).mcp_editor.as_mut().map(|m| &mut m.server_id)
        }))
        .child(field_col(
            "连接方式",
            row()
                .px(2.0)
                .py(2.0)
                .radius(9.0)
                .fill(tokens.surface_muted)
                .gap(2.0)
                .child(tab_pill(
                    "本地进程（stdio）".into(),
                    form.transport_kind == McpTransportKind::Stdio,
                    tokens,
                    move |s| la(s, SettingsAction::SetMcpTransportKind(McpTransportKind::Stdio)),
                ))
                .child(tab_pill(
                    "远程服务（HTTP）".into(),
                    form.transport_kind == McpTransportKind::Http,
                    tokens,
                    move |s| lb(s, SettingsAction::SetMcpTransportKind(McpTransportKind::Http)),
                )),
            tokens,
        ));
    match form.transport_kind {
        McpTransportKind::Stdio => {
            let (l1, l2, l3, l4) = (on_ui.clone(), on_ui.clone(), on_ui.clone(), on_ui.clone());
            f = f
                .child(input_field("命令", &form.command, "", false, false, tokens, kit, move |s| {
                    l1(s).mcp_editor.as_mut().map(|m| &mut m.command)
                }))
                .child(area_field("参数 (JSON 数组)", &form.args_json, 64.0, tokens, kit, move |s| {
                    l2(s).mcp_editor.as_mut().map(|m| &mut m.args_json)
                }))
                .child(input_field(
                    "工作目录",
                    &form.cwd,
                    "默认使用项目目录",
                    false,
                    false,
                    tokens,
                    kit,
                    move |s| l3(s).mcp_editor.as_mut().map(|m| &mut m.cwd),
                ))
                .child(area_field("环境变量 (JSON)", &form.env_json, 64.0, tokens, kit, move |s| {
                    l4(s).mcp_editor.as_mut().map(|m| &mut m.env_json)
                }));
        }
        McpTransportKind::Http => {
            let (l1, l2) = (on_ui.clone(), on_ui.clone());
            f = f
                .child(input_field("服务地址", &form.url, "", false, false, tokens, kit, move |s| {
                    l1(s).mcp_editor.as_mut().map(|m| &mut m.url)
                }))
                .child(area_field("请求头 (JSON)", &form.headers_json, 68.0, tokens, kit, move |s| {
                    l2(s).mcp_editor.as_mut().map(|m| &mut m.headers_json)
                }));
        }
    }
    let (ls, lt) = (on_ui.clone(), on_ui);
    f = f.child(
        row()
            .w_full()
            .gap(14.0)
            .child(
                input_field(
                    "连接超时（秒）",
                    &form.startup_timeout,
                    "",
                    false,
                    false,
                    tokens,
                    kit,
                    move |s| ls(s).mcp_editor.as_mut().map(|m| &mut m.startup_timeout),
                )
                .grow(1.0),
            )
            .child(
                input_field(
                    "调用超时（秒）",
                    &form.tool_timeout,
                    "",
                    false,
                    false,
                    tokens,
                    kit,
                    move |s| lt(s).mcp_editor.as_mut().map(|m| &mut m.tool_timeout),
                )
                .grow(1.0),
            ),
    );
    if let Some(err) = form.error.as_deref().or(mutation_error) {
        f = f.child(lbl(err, 12.5, 400.0, 17.0, tokens.danger_ink).wrap_anywhere());
    }
    let form_max_h = (560.0_f32.min((viewport_size.1 - 48.0).max(240.0)) - 120.0).max(140.0);
    let (cl, ca, ok) = (on_action.clone(), on_action.clone(), on_action);
    let footer = row()
        .w_full()
        .px(20.0)
        .py(16.0)
        .gap(8.0)
        .child(el().grow(1.0))
        .child(secondary_button("取消", busy, tokens, move |s| ca(s, SettingsAction::CloseMcpEditor)))
        .child(primary_button(if busy { "保存中…" } else { "保存" }, busy, tokens, move |s| {
            ok(s, SettingsAction::SaveMcp);
        }));
    dialog_shell(
        "mcp-editor-dialog",
        520.0,
        if form.is_new { "添加 MCP" } else { "编辑 MCP" },
        enter_progress,
        viewport_size,
        f.max_h(form_max_h).scroll(ScrollSpec { stick_bottom: false }),
        Some(footer),
        tokens,
        move |s| cl(s, SettingsAction::CloseMcpEditor),
    )
}
