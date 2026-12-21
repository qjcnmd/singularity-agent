use rune::{Color, Cursor, El, Key, SurfaceFit, TextStyle, col, el, row, text, text_input};

use crate::icons;
use crate::state::{LoadStatus, ToastKind};
use crate::theme::{RADIUS_LG, RADIUS_MD, RADIUS_XL, ThemeTokens, apply_shadows, color_mix_srgb};

use super::settings::dialog_shell;
use super::{APP_TITLE, DesktopApp, ImageLightboxState, RenameDialogState, motion};

pub(super) fn image_lightbox_view(
    lb: &ImageLightboxState,
    enter_progress: f32,
    viewport_size: (f32, f32),
    tokens: &ThemeTokens,
) -> El {
    let max_w = (viewport_size.0 - 96.0).max(240.0);
    let max_h = (viewport_size.1 - 140.0).max(200.0);
    let content = if let Some(px) = lb.pixels.as_ref() {
        el().key("image-lightbox-img")
            .max_w(max_w)
            .max_h(max_h)
            .size(max_w.min(960.0), max_h.min(680.0))
            .pixels_fit(px, SurfaceFit::Fit)
    } else {
        el().key("image-lightbox-loading")
            .px(24.0)
            .py(24.0)
            .center()
            .child(text("图片加载中…").font(TextStyle::new(13.0, 400.0)).color(Color::WHITE.alpha(0.8)))
    };
    let meta = match lb.dimensions {
        Some((w, h)) => format!("{} ({w}×{h})", lb.name),
        None => lb.name.clone(),
    };
    let header = row()
        .w_full()
        .h(44.0)
        .px(16.0)
        .center_y()
        .child(text(meta).font(TextStyle::new(13.0, 500.0)).color(Color::WHITE).max_w(max_w).truncate())
        .child(el().grow(1.0))
        .child(
            el().role("button")
                .label("关闭")
                .size(30.0, 30.0)
                .radius(RADIUS_MD)
                .center()
                .cursor(Cursor::Pointer)
                .hover_fill(Color::WHITE.alpha(0.14))
                .on_press(|s: &mut DesktopApp| s.image_lightbox = None)
                .child(icons::x(16.0, Color::WHITE, 1.8)),
        );
    let card = motion::apply_modal_enter(col().gap(10.0).center().child(content), enter_progress);
    let _ = tokens;
    el().key("image-lightbox-backdrop")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(0.82 * motion::backdrop_alpha(enter_progress)))
        .on_press(|s: &mut DesktopApp| s.image_lightbox = None)
        .child(col().w_full().h_full().child(header).child(el().grow(1.0).w_full().center().child(card)))
}

pub(super) fn submit_rename_dialog(s: &mut DesktopApp) {
    if s.pending_rename_sid.is_some() {
        return;
    }
    let Some(d) = s.rename_dialog.as_ref() else {
        return;
    };
    let name = d.input.text.trim().to_owned();
    if name.is_empty() {
        s.rename_dialog_error = Some("标题不能为空。".to_owned());
        return;
    }
    let sid = d.session_id.clone();
    if let Some(bridge) = s.bridge.as_ref() {
        s.pending_rename_sid = Some(sid.clone());
        s.rename_dialog_error = None;
        s.store.begin_pending("session.rename", &crate::state::origin_rename_session(&sid));
        bridge.rename_session(sid, name);
    }
}

pub(super) fn rename_session_dialog(
    dlg: &RenameDialogState,
    pending: bool,
    error: Option<&str>,
    enter_progress: f32,
    viewport_size: (f32, f32),
    tokens: &ThemeTokens,
) -> El {
    let input = text_input(&dlg.input, TextStyle::new(13.5, 400.0).lh(20.0))
        .key("rename-session-input")
        .w_full()
        .h(34.0)
        .px(10.0)
        .radius(RADIUS_MD)
        .fill(tokens.fill_subtle)
        .border(1.0, tokens.line_strong)
        .color(tokens.ink)
        .label("新标题")
        .placeholder("输入新标题", tokens.ink_faint)
        .on_edit(|s: &mut DesktopApp| &mut s.rename_dialog.as_mut().expect("rename dialog open").input)
        .on_key(|s: &mut DesktopApp, ev, _tx| {
            if ev.key == Key::Enter
                && !ev.mods.shift
                && s.rename_dialog.as_ref().is_some_and(|d| d.input.preedit().is_none())
            {
                submit_rename_dialog(s);
                return true;
            }
            false
        });
    let mut body = col().w_full().gap(10.0).child(input);
    if let Some(err) = error {
        body = body.child(text(err).font(TextStyle::new(12.5, 400.0).lh(17.0)).color(tokens.danger_ink));
    }
    body = body.child(
        row()
            .w_full()
            .gap(8.0)
            .child(el().grow(1.0))
            .child(
                el().role("button")
                    .h(30.0)
                    .px(12.0)
                    .radius(RADIUS_MD)
                    .border(1.0, tokens.line)
                    .center()
                    .cursor(if pending { Cursor::Default } else { Cursor::Pointer })
                    .on_press(|s: &mut DesktopApp| {
                        s.rename_dialog = None;
                        s.pending_rename_sid = None;
                        s.rename_dialog_error = None;
                    })
                    .child(text("取消").font(TextStyle::new(12.5, 500.0)).color(tokens.ink_soft)),
            )
            .child(
                el().role("button")
                    .h(30.0)
                    .px(14.0)
                    .radius(RADIUS_MD)
                    .fill(tokens.accent)
                    .opacity(if pending { 0.65 } else { 1.0 })
                    .center()
                    .cursor(if pending { Cursor::Default } else { Cursor::Pointer })
                    .on_press(|s: &mut DesktopApp| submit_rename_dialog(s))
                    .child(
                        text(if pending { "保存中…" } else { "保存" })
                            .font(TextStyle::new(12.5, 500.0))
                            .color(Color::WHITE),
                    ),
            ),
    );
    dialog_shell(
        "rename-session-dialog",
        380.0,
        "重命名会话",
        enter_progress,
        viewport_size,
        body,
        None,
        tokens,
        |s: &mut DesktopApp| {
            s.rename_dialog = None;
            s.pending_rename_sid = None;
            s.rename_dialog_error = None;
        },
    )
}

pub(super) fn status_banner_and_toasts(app: &DesktopApp, tokens: &ThemeTokens) -> Vec<El> {
    let mut overlays = Vec::new();
    let danger_bg = color_mix_srgb(tokens.danger, tokens.canvas, 0.12);
    if let LoadStatus::Error(err) = &app.store.bootstrap_load {
        let banner = row()
            .key("bootstrap-error-banner")
            .px(14.0)
            .py(10.0)
            .gap(10.0)
            .radius(RADIUS_XL)
            .fill(danger_bg)
            .border(1.0, tokens.danger.alpha(0.32))
            .center_y()
            .child(icons::help_circle(15.0, tokens.danger, 1.8))
            .child(
                text(format!("{APP_TITLE} 初始化失败：{err}"))
                    .font(TextStyle::new(12.5, 500.0).lh(17.0))
                    .color(tokens.danger_ink)
                    .max_w(480.0)
                    .wrap_anywhere(),
            )
            .child(
                el().role("button")
                    .px(10.0)
                    .h(26.0)
                    .shrink_by(0.0)
                    .radius(RADIUS_MD)
                    .fill(tokens.canvas)
                    .border(1.0, tokens.line)
                    .center()
                    .cursor(Cursor::Pointer)
                    .on_press(|s: &mut DesktopApp| {
                        if let Some(bridge) = s.bridge.as_ref() {
                            s.store.resync(bridge);
                        }
                    })
                    .child(text("重试").font(TextStyle::new(12.0, 500.0)).color(tokens.ink)),
            );
        overlays.push(
            el().key("overlay-bootstrap-banner")
                .pin(Some(0.0), Some(12.0), Some(0.0), None)
                .child(row().w_full().center().child(apply_shadows(banner, &tokens.shadows.floating))),
        );
    }
    let mut toast_items = Vec::new();
    for toast in app.store.toasts.iter().rev().take(3) {
        let (bg, fg, border) = match toast.kind {
            ToastKind::Error => {
                (Color::srgba_u8(196, 41, 31, 240), Color::WHITE, Color::srgba_u8(196, 41, 31, 240))
            }
            ToastKind::Success => (tokens.canvas, tokens.ink, tokens.line_strong),
            ToastKind::Info => (tokens.canvas, tokens.ink_soft, tokens.line),
        };
        let tid = toast.id;
        let card = row()
            .key(format!("toast-{tid}"))
            .px(12.0)
            .py(8.0)
            .gap(8.0)
            .radius(RADIUS_LG)
            .fill(bg)
            .border(1.0, border)
            .center_y()
            .child(
                text(toast.message.clone())
                    .font(TextStyle::new(12.5, 450.0))
                    .color(fg)
                    .max_w(420.0)
                    .wrap_anywhere(),
            )
            .child(
                el().role("button")
                    .size(18.0, 18.0)
                    .shrink_by(0.0)
                    .center()
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut DesktopApp| s.store.dismiss_toast(tid))
                    .child(icons::x(12.0, fg, 1.8)),
            );
        let card = apply_shadows(card, &tokens.shadows.floating);
        let animated = if tid == app.last_toast_id {
            motion::apply_slide_y_enter(card, app.toast_enter.progress(), 8.0)
        } else {
            card
        };
        toast_items.push(animated);
    }
    if !toast_items.is_empty() {
        overlays.push(
            col()
                .key("overlay-toasts")
                .pin(Some(0.0), None, Some(0.0), Some(124.0))
                .gap(8.0)
                .children(toast_items.into_iter().map(|item| row().w_full().center().child(item))),
        );
    }
    overlays
}
