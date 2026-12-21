//! Mermaid diagram lightbox viewer with zoom, pan, reset, keyboard shortcuts, and backdrop scrim.
//!
//! Mirrors `apps/desktop/src/components/DiagramViewer.tsx` and `.diagram-viewer*` in
//! `conversation.css`, using `rune_kit::mermaid::drawing` directly on GPU vectors.

use std::rc::Rc;

use rune::{
    BackdropBlur, Color, Cursor, Drag, El, Key, KeyEvent, Phase, ScrollSpec, TextStyle, Tx, WheelEvent, col,
    el, row, text,
};
use rune_kit::{Kit, math, mermaid};

use crate::icons;
use crate::state::AppStore;
use crate::theme::{
    FONT_SIZE_BLOCK, RADIUS_LG, RADIUS_MODAL, ThemeTokens, apply_shadows, build_markdown_style,
};

pub const MIN_SCALE: f32 = 0.2;
pub const MAX_SCALE: f32 = 8.0;
pub const MAX_FIT_SCALE: f32 = 1.5;
pub const ZOOM_STEP: f32 = 1.2;
pub const PAN_STEP: f32 = 48.0;
const FIT_MARGIN: f32 = 40.0;
const STAGE_MIN_H: f32 = 240.0;
const DRAG_THRESHOLD: f32 = 4.0;
const TOOLBAR_BUTTON_SIZE: f32 = 28.0;

type DiagramCb<S> = Rc<dyn Fn(&mut S, DiagramViewerAction)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagramControl {
    ZoomOut,
    Reset,
    ZoomIn,
    Close,
}

/// Ephemeral UI state for the Mermaid diagram lightbox overlay.
#[derive(Clone, Debug)]
pub struct DiagramViewerUi {
    pub open: bool,
    pub source: String,
    pub zoom: f32,
    pub pan_x: f32,
    pub pan_y: f32,
    pub drag_origin: Option<[f32; 2]>,
    pub dragging: bool,
    pub hovered_control: Option<DiagramControl>,
    pub enter: super::motion::EnterAnim,
}

impl Default for DiagramViewerUi {
    fn default() -> Self {
        Self {
            open: false,
            source: String::new(),
            zoom: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            drag_origin: None,
            dragging: false,
            hovered_control: None,
            enter: super::motion::EnterAnim::settled(super::motion::DUR_SPRING),
        }
    }
}

impl DiagramViewerUi {
    pub fn tick(&mut self, dt: f64) -> bool {
        if self.open { self.enter.tick(dt) } else { false }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum DiagramViewerAction {
    Open {
        source: String,
    },
    Close,
    ZoomIn,
    ZoomOut,
    Reset,
    WheelZoom {
        delta_y: f32,
        focal: [f32; 2],
        fit_scale: f32,
    },
    PanStart,
    PanMove {
        dx: f32,
        dy: f32,
    },
    PanEnd,
    PanBy {
        dx: f32,
        dy: f32,
    },
    HoverControl(Option<DiagramControl>),
}

/// Applies a [`DiagramViewerAction`] to [`DiagramViewerUi`], keeping zoom/pan clamped and finite.
pub fn apply_diagram_action(ui: &mut DiagramViewerUi, action: DiagramViewerAction) {
    match action {
        DiagramViewerAction::Open { source } => {
            *ui = DiagramViewerUi { open: true, source, ..Default::default() };
            ui.enter.restart();
        }
        DiagramViewerAction::Close => {
            ui.open = false;
            ui.drag_origin = None;
            ui.dragging = false;
            ui.hovered_control = None;
        }
        DiagramViewerAction::ZoomIn => {
            let prev = clamp_zoom(ui.zoom);
            let next = clamp_zoom(prev * ZOOM_STEP);
            let ratio = next / prev;
            ui.pan_x *= ratio;
            ui.pan_y *= ratio;
            ui.zoom = next;
        }
        DiagramViewerAction::ZoomOut => {
            let prev = clamp_zoom(ui.zoom);
            let next = clamp_zoom(prev / ZOOM_STEP);
            let ratio = next / prev;
            ui.pan_x *= ratio;
            ui.pan_y *= ratio;
            ui.zoom = next;
        }
        DiagramViewerAction::Reset => {
            ui.zoom = 1.0;
            ui.pan_x = 0.0;
            ui.pan_y = 0.0;
            ui.drag_origin = None;
            ui.dragging = false;
        }
        DiagramViewerAction::WheelZoom { delta_y, focal, fit_scale } if delta_y.is_finite() => {
            let fit = if fit_scale.is_finite() && fit_scale > 0.0 {
                fit_scale
            } else {
                1.0
            };
            let prev_zoom = clamp_zoom(ui.zoom);
            let prev_eff = (fit * prev_zoom).clamp(MIN_SCALE, MAX_SCALE);
            let next_eff = (prev_eff * (-delta_y * 0.0015).exp()).clamp(MIN_SCALE, MAX_SCALE);
            let next_zoom = clamp_zoom(next_eff / fit);
            let final_eff = (fit * next_zoom).clamp(MIN_SCALE, MAX_SCALE);
            let ratio = final_eff / prev_eff;
            ui.pan_x = focal[0] - (focal[0] - ui.pan_x) * ratio;
            ui.pan_y = focal[1] - (focal[1] - ui.pan_y) * ratio;
            ui.zoom = next_zoom;
        }
        DiagramViewerAction::PanStart => {
            ui.drag_origin = Some([ui.pan_x, ui.pan_y]);
            ui.dragging = false;
        }
        DiagramViewerAction::PanMove { dx, dy } if dx.is_finite() && dy.is_finite() => {
            let origin = ui.drag_origin.unwrap_or([ui.pan_x, ui.pan_y]);
            if dx.hypot(dy) > DRAG_THRESHOLD {
                ui.dragging = true;
            }
            if ui.dragging {
                ui.pan_x = origin[0] + dx;
                ui.pan_y = origin[1] + dy;
            }
        }
        DiagramViewerAction::PanEnd => {
            ui.drag_origin = None;
            ui.dragging = false;
        }
        DiagramViewerAction::PanBy { dx, dy } if dx.is_finite() && dy.is_finite() => {
            ui.pan_x += dx;
            ui.pan_y += dy;
        }
        DiagramViewerAction::HoverControl(control) => ui.hovered_control = control,
        _ => {}
    }
}

pub fn clamp_zoom(zoom: f32) -> f32 {
    if zoom.is_finite() {
        zoom.clamp(MIN_SCALE, MAX_SCALE)
    } else {
        1.0
    }
}

fn compute_fit(content: [f32; 2], stage_w: f32, max_stage_h: f32) -> (f32, f32) {
    let (cw, ch) = (content[0].max(1.0), content[1].max(1.0));
    let fit_scale = ((stage_w - FIT_MARGIN * 2.0).max(1.0) / cw)
        .min((max_stage_h - FIT_MARGIN * 2.0).max(1.0) / ch)
        .min(MAX_FIT_SCALE)
        .clamp(MIN_SCALE, MAX_FIT_SCALE);
    let stage_h = (ch * fit_scale + FIT_MARGIN * 2.0).clamp(STAGE_MIN_H, max_stage_h.max(STAGE_MIN_H));
    (fit_scale, stage_h)
}

#[expect(
    clippy::too_many_arguments,
    reason = "flat view builder parameters; single-use props struct adds boilerplate"
)]
fn control_btn<S: 'static>(
    key: &'static str,
    label: &'static str,
    icon_el: El,
    hovered: bool,
    control: DiagramControl,
    tokens: &ThemeTokens,
    action: DiagramViewerAction,
    on_action: &DiagramCb<S>,
) -> El {
    let (cb_h, cb_p) = (std::rc::Rc::clone(on_action), std::rc::Rc::clone(on_action));
    el().key(key)
        .size(TOOLBAR_BUTTON_SIZE, TOOLBAR_BUTTON_SIZE)
        .radius(RADIUS_LG - 3.0)
        .continuous_corners()
        .fill(if hovered {
            tokens.soft_fill
        } else {
            Color::TRANSPARENT
        })
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .label(label)
        .help(label)
        .center()
        .on_hover_change(move |s: &mut S, inside: bool, _| {
            cb_h(s, DiagramViewerAction::HoverControl(inside.then_some(control)));
        })
        .on_press(move |s: &mut S| cb_p(s, action.clone()))
        .child(icon_el)
}

/// Renders the Mermaid diagram lightbox overlay when `ui.open` is `true`.
#[expect(
    clippy::too_many_arguments,
    reason = "flat parameter list for UI/state helper; wrapper struct adds boilerplate"
)]
pub fn diagram_viewer_view<S: 'static>(
    _store: &AppStore,
    tokens: &ThemeTokens,
    kit: &Kit,
    _math: &math::Client,
    ui: &DiagramViewerUi,
    viewport_size: (f32, f32),
    _selection_rects: &[[f32; 4]],
    on_action: impl Fn(&mut S, DiagramViewerAction) + Clone + 'static,
) -> Option<El> {
    if !ui.open {
        return None;
    }
    let stage_w = (viewport_size.0 - 48.0).clamp(320.0, 1100.0);
    let max_stage_h = (viewport_size.1 - 64.0).clamp(STAGE_MIN_H, 760.0);
    let cb: DiagramCb<S> = Rc::new(on_action);
    let md_style = build_markdown_style(kit, tokens);
    let (fit_scale, stage_h, stage_content) = match mermaid::drawing(&ui.source, &md_style, stage_w) {
        Some(drawing) => {
            let [cw, ch] = [drawing.size[0].max(1.0), drawing.size[1].max(1.0)];
            let (fit_scale, fitted_h) = compute_fit([cw, ch], stage_w, max_stage_h);
            let scale = clamp_zoom(fit_scale * clamp_zoom(ui.zoom));
            let x = (stage_w - cw * scale) * 0.5 + ui.pan_x;
            let y = (fitted_h - ch * scale) * 0.5 + ui.pan_y;
            let node = el()
                .key("diagram-viewer-canvas")
                .absolute(x, y)
                .size(cw, ch)
                .origin(0.0, 0.0)
                .scale(scale)
                .child(drawing.el);
            (fit_scale, fitted_h, node)
        }
        None => {
            let fallback = col().w_full().h(STAGE_MIN_H).padding(24.0).center().child(
                col()
                    .w_full()
                    .max_w(720.0)
                    .min_w(0.0)
                    .padding(14.0)
                    .gap(6.0)
                    .radius(RADIUS_LG)
                    .fill(tokens.fill_subtle)
                    .border(0.75, tokens.line)
                    .child(
                        text("无法渲染此图表，以下为原始 Mermaid 代码")
                            .font(TextStyle::new(12.0, 500.0))
                            .color(tokens.ink_faint),
                    )
                    .child(
                        col()
                            .w_full()
                            .min_w(0.0)
                            .max_h((max_stage_h - 110.0).max(120.0))
                            .scroll(ScrollSpec { stick_bottom: false })
                            .child(
                                text(ui.source.clone())
                                    .font(TextStyle::new(FONT_SIZE_BLOCK, 400.0).mono().lh(20.0))
                                    .color(tokens.ink)
                                    .w_full()
                                    .min_w(0.0)
                                    .wrap_anywhere(),
                            ),
                    ),
            );
            (1.0, STAGE_MIN_H, fallback)
        }
    };

    let c = |ctrl: DiagramControl| {
        if ui.hovered_control == Some(ctrl) {
            tokens.ink
        } else {
            tokens.ink_soft
        }
    };
    let toolbar = apply_shadows(
        row()
            .key("diagram-viewer-controls")
            .pin(None, Some(12.0), Some(12.0), None)
            .h(TOOLBAR_BUTTON_SIZE + 4.0)
            .px(2.0)
            .gap(2.0)
            .radius(RADIUS_LG)
            .continuous_corners()
            .fill(tokens.raised.alpha(0.94))
            .border(0.75, tokens.line)
            .center_y(),
        &tokens.shadows.soft,
    )
    .child(control_btn(
        "diagram-zoom-out",
        "缩小",
        icons::minus(15.0, c(DiagramControl::ZoomOut), 1.8),
        ui.hovered_control == Some(DiagramControl::ZoomOut),
        DiagramControl::ZoomOut,
        tokens,
        DiagramViewerAction::ZoomOut,
        &cb,
    ))
    .child(control_btn(
        "diagram-zoom-reset",
        "重置视图",
        icons::rotate_ccw(14.0, c(DiagramControl::Reset), 1.8),
        ui.hovered_control == Some(DiagramControl::Reset),
        DiagramControl::Reset,
        tokens,
        DiagramViewerAction::Reset,
        &cb,
    ))
    .child(control_btn(
        "diagram-zoom-in",
        "放大",
        icons::plus(15.0, c(DiagramControl::ZoomIn), 1.8),
        ui.hovered_control == Some(DiagramControl::ZoomIn),
        DiagramControl::ZoomIn,
        tokens,
        DiagramViewerAction::ZoomIn,
        &cb,
    ))
    .child(control_btn(
        "diagram-close",
        "关闭",
        icons::x(16.0, c(DiagramControl::Close), 1.8),
        ui.hovered_control == Some(DiagramControl::Close),
        DiagramControl::Close,
        tokens,
        DiagramViewerAction::Close,
        &cb,
    ));

    let (cb_drag, cb_wheel, cb_key, cb_bg, cb_esc, cb_stage_bg) = (
        std::rc::Rc::clone(&cb),
        std::rc::Rc::clone(&cb),
        std::rc::Rc::clone(&cb),
        std::rc::Rc::clone(&cb),
        std::rc::Rc::clone(&cb),
        cb,
    );
    let stage = el()
        .key("diagram-viewer-stage")
        .w(stage_w)
        .h(stage_h)
        .clip_rounded(RADIUS_MODAL)
        .cursor(if ui.dragging {
            Cursor::Grabbing
        } else {
            Cursor::Grab
        })
        .focusable(true)
        .role("group")
        .label("图表视图")
        .on_background_press(move |s: &mut S| cb_stage_bg(s, DiagramViewerAction::Close))
        .on_drag(move |s: &mut S, d: &mut Drag, _: &mut Tx| match d.phase {
            Phase::Down => cb_drag(s, DiagramViewerAction::PanStart),
            Phase::Move => cb_drag(s, DiagramViewerAction::PanMove { dx: d.dx, dy: d.dy }),
            Phase::Up => cb_drag(s, DiagramViewerAction::PanEnd),
        })
        .on_wheel(move |s: &mut S, ev: WheelEvent, _: &mut Tx| {
            cb_wheel(
                s,
                DiagramViewerAction::WheelZoom {
                    delta_y: ev.dy,
                    focal: [ev.x - stage_w * 0.5, ev.y - stage_h * 0.5],
                    fit_scale,
                },
            );
            true
        })
        .on_key(move |s: &mut S, ev: &KeyEvent, _: &mut Tx| {
            if ev.mods.ctrl || ev.mods.alt || ev.mods.logo {
                return false;
            }
            let action = match &ev.key {
                Key::Escape => DiagramViewerAction::Close,
                Key::Left => DiagramViewerAction::PanBy { dx: PAN_STEP, dy: 0.0 },
                Key::Right => DiagramViewerAction::PanBy { dx: -PAN_STEP, dy: 0.0 },
                Key::Up => DiagramViewerAction::PanBy { dx: 0.0, dy: PAN_STEP },
                Key::Down => DiagramViewerAction::PanBy { dx: 0.0, dy: -PAN_STEP },
                Key::Text(ch) if ch == "+" || ch == "=" => DiagramViewerAction::ZoomIn,
                Key::Text(ch) if ch == "-" || ch == "_" => DiagramViewerAction::ZoomOut,
                Key::Text(ch) if ch == "0" => DiagramViewerAction::Reset,
                _ => return false,
            };
            cb_key(s, action);
            true
        })
        .child(stage_content);

    let enter_p = ui.enter.progress();
    let card = apply_shadows(
        col()
            .key("diagram-viewer")
            .w(stage_w)
            .h(stage_h)
            .radius(RADIUS_MODAL)
            .continuous_corners()
            .clip_rounded(RADIUS_MODAL)
            .fill(tokens.card)
            .border(0.75, tokens.line_strong)
            .role("dialog")
            .label("图表放大查看")
            .on_press(|_: &mut S| {})
            .child(stage)
            .child(toolbar),
        &tokens.shadows.floating,
    );
    let card = super::motion::apply_modal_enter(card, enter_p);
    let scrim = tokens
        .backdrop_scrim
        .alpha(tokens.backdrop_scrim.a * super::motion::backdrop_alpha(enter_p));
    Some(
        col()
            .key("diagram-viewer-backdrop")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(scrim)
            .backdrop_blur(BackdropBlur::new(6.0))
            .center()
            .on_background_press(move |s: &mut S| cb_bg(s, DiagramViewerAction::Close))
            .on_escape(move |s: &mut S, _: &mut Tx| cb_esc(s, DiagramViewerAction::Close))
            .child(card),
    )
}
