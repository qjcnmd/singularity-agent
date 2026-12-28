use protocol::{ModelSelection, RedactedModelCatalog};
use rune::{Color, Cursor, El, Key, ScrollSpec, TextStyle, col, el, row, text};

use crate::model_icons::{find_model_icon, render_model_icon};
use crate::state::models::{selected_model, sort_reasoning_variants};
use crate::state::prefs::ModelPickerSky;
use crate::theme::{RADIUS_MODAL, ThemeTokens, apply_shadows, color_mix_srgb, glass_card, shadow};

use super::effort_slider::{EffortSliderState, ScalarTween, effort_slider};
pub use super::motion::PopoverPhase;
use super::motion::{PopoverAnim, PopoverSpec, clamp_dt, ease_cubic_bezier_y};

const LIST_PAD_X: f32 = 5.0;
const LIST_PAD_TOP: f32 = 6.0;
const LIST_PAD_BOTTOM: f32 = 5.0;
const LIST_MAX_HEIGHT: f32 = 210.0;
pub(super) const LIST_KEY: &str = "sg-model-list";
const PILL_INSET_X: f32 = 2.0;
const PILL_RADIUS: f32 = 9.0;
const ROW_HEIGHT: f32 = 29.0;
const ROW_GAP: f32 = 1.0;
const GROUP_TITLE_HEIGHT: f32 = 19.0;
const GROUP_DIVIDER_GAP: f32 = 13.0;

const DUR_HOVER_MOVE: f64 = 0.15;
const DUR_HOVER_ALPHA: f64 = 0.12;
const DUR_CHOSEN_MOVE: f64 = 0.24;
const DUR_CHECK_DRAW: f64 = 0.26;
const MODEL_PICKER_POPOVER_SPEC: PopoverSpec = PopoverSpec {
    open_alpha_dur: 0.145,
    open_transform_dur: 0.165,
    open_alpha_bezier: [0.16, 1.0, 0.3, 1.0],
    open_transform_bezier: [0.16, 1.0, 0.3, 1.0],
    open_dx: 0.0,
    open_dy: 4.0,
    open_scale: 0.97,
    close_alpha_dur: 0.105,
    close_transform_dur: 0.110,
    close_alpha_bezier: [0.4, 0.0, 1.0, 1.0],
    close_transform_bezier: [0.4, 0.0, 1.0, 1.0],
    close_dx: 0.0,
    close_dy: 4.0,
    close_scale: 0.97,
};

#[derive(Clone, Debug, PartialEq)]
pub enum ModelPickerAction {
    SelectModel { provider_id: String, model_id: String },
    SetEffort(String),
    Close,
    ToggleEffort,
    OpenSettingsModels,
}

impl ModelPickerAction {
    pub(super) fn selection(
        self,
        catalog: Option<&RedactedModelCatalog>,
        current: Option<ModelSelection>,
    ) -> Option<ModelSelection> {
        match self {
            Self::SelectModel { provider_id, model_id } => {
                let effort = catalog
                    .and_then(|c| c.providers.iter().find(|p| p.provider_id == provider_id))
                    .and_then(|p| p.models.iter().find(|m| m.model_id == model_id))
                    .and_then(|m| m.reasoning_variants.as_ref())
                    .and_then(|vs| {
                        let prev = current.and_then(|s| s.reasoning);
                        prev.filter(|p| vs.contains(p))
                            .or_else(|| vs.iter().find(|v| v.as_str() == "high").cloned())
                            .or_else(|| vs.iter().find(|v| v.as_str() == "medium").cloned())
                            .or_else(|| vs.first().cloned())
                    });
                let next = ModelSelection {
                    provider: provider_id,
                    model: model_id,
                    reasoning: effort,
                };
                Some(next)
            }
            Self::SetEffort(effort) => {
                let mut sel = current?;
                sel.reasoning = Some(effort);
                Some(sel)
            }
            Self::ToggleEffort => {
                let mut sel = current?;
                sel.reasoning = Some(match sel.reasoning.as_deref() {
                    Some("off") => "on".to_owned(),
                    _ => "off".to_owned(),
                });
                Some(sel)
            }
            Self::Close | Self::OpenSettingsModels => None,
        }
    }
}
#[derive(Clone, Debug, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "flat independent UI/persisted flags; nesting adds indirection"
)]
pub struct ModelPickerUi {
    pub open: bool,
    popover_anim: PopoverAnim,
    pub hovered_model_index: Option<usize>,
    pub effort: EffortSliderState,
    pub time_sec: f64,
    pub pending_scroll_selected: bool,
    hover_y: ScalarTween,
    hover_alpha: ScalarTween,
    chosen_y: ScalarTween,
    chosen_key: Option<(String, String)>,
    chosen_initialized: bool,
    check_anim_start: f64,
    check_anim_active: bool,
}

impl ModelPickerUi {
    pub fn is_visible(&self) -> bool {
        self.popover_anim.is_visible()
    }

    pub fn set_open(&mut self, open: bool, rm: bool) {
        if self.open == open {
            return;
        }
        self.open = open;
        self.popover_anim.set_open(open, rm);
        if open {
            self.pending_scroll_selected = true;
        } else {
            self.pending_scroll_selected = false;
            self.hovered_model_index = None;
            self.hover_y.active = false;
            self.hover_alpha.snap(0.0);
            self.chosen_initialized = false;
            self.effort.cancel_drag(rm);
        }
    }

    pub fn snap_open(&mut self) {
        self.open = true;
        self.pending_scroll_selected = true;
        self.popover_anim.snap(true);
    }

    pub fn popover_motion(&self) -> (f32, f32, f32) {
        let (opacity, _, dy, scale) = self.popover_anim.motion(&MODEL_PICKER_POPOVER_SPEC);
        (opacity, dy, scale)
    }

    fn set_hover(&mut self, index: Option<usize>, y: Option<f32>, rm: bool) {
        self.hovered_model_index = index;
        match y {
            Some(target_y) => {
                if self.hover_alpha.value <= 0.01 || rm {
                    self.hover_y.snap(target_y);
                } else if (target_y - self.hover_y.target).abs() > 0.25 {
                    self.hover_y.animate_to(target_y, self.time_sec, DUR_HOVER_MOVE, false);
                }
                if (1.0 - self.hover_alpha.target).abs() > 0.01 {
                    self.hover_alpha.animate_to(1.0, self.time_sec, DUR_HOVER_ALPHA, rm);
                }
            }
            None => {
                self.hover_y.active = false;
                if self.hover_alpha.target > 0.01 {
                    self.hover_alpha.animate_to(0.0, self.time_sec, DUR_HOVER_ALPHA, rm);
                }
            }
        }
    }

    pub fn sync_chosen(
        &mut self,
        provider_id: Option<&str>,
        model_id: Option<&str>,
        row_y: Option<f32>,
        rm: bool,
    ) {
        let next_key = match (provider_id, model_id) {
            (Some(p), Some(m)) => Some((p.to_owned(), m.to_owned())),
            _ => None,
        };
        let Some(target_y) = row_y else {
            self.chosen_initialized = false;
            self.chosen_key = None;
            self.chosen_y.active = false;
            return;
        };
        if !self.chosen_initialized || rm {
            self.chosen_initialized = true;
            self.chosen_key = next_key;
            self.chosen_y.snap(target_y);
            self.check_anim_active = false;
        } else if self.chosen_key != next_key {
            self.chosen_key = next_key;
            self.chosen_y.animate_to(target_y, self.time_sec, DUR_CHOSEN_MOVE, false);
            self.check_anim_start = self.time_sec;
            self.check_anim_active = true;
        } else if !self.chosen_y.active {
            self.chosen_y.snap(target_y);
        }
    }

    pub fn tick(&mut self, dt_sec: f64, sky: ModelPickerSky, is_max_effort: bool, rm: bool) -> bool {
        if !self.popover_anim.is_visible() {
            return false;
        }
        let dt = clamp_dt(dt_sec);
        self.time_sec += dt;

        if rm {
            self.popover_anim.snap(self.open);
            self.hover_y.snap(self.hover_y.target);
            self.hover_alpha.snap(self.hover_alpha.target);
            self.chosen_y.snap(self.chosen_y.target);
            self.check_anim_active = false;
            return false;
        }

        let pop_active = self.popover_anim.tick(dt, &MODEL_PICKER_POPOVER_SPEC, false);
        if !self.popover_anim.is_visible() {
            return pop_active;
        }

        let hm = self.hover_y.advance(self.time_sec, ease_hover_move);
        let ha = self.hover_alpha.advance(self.time_sec, |p| p);
        let cm = self.chosen_y.advance(self.time_sec, ease_chosen_move);
        if self.check_anim_active && self.time_sec - self.check_anim_start >= DUR_CHECK_DRAW {
            self.check_anim_active = false;
        }
        let effort_active = self.effort.tick(dt, self.open, sky, is_max_effort, false);
        pop_active || hm || ha || cm || self.check_anim_active || effort_active
    }
}

fn ease_hover_move(p: f64) -> f64 {
    ease_cubic_bezier_y(0.16, 0.96, 0.30, 1.0, p)
}

fn ease_chosen_move(p: f64) -> f64 {
    ease_cubic_bezier_y(0.18, 0.98, 0.30, 1.07, p)
}

struct FlatModelRow<'a> {
    provider_id: &'a str,
    model_id: &'a str,
    y: f32,
}

fn flatten_model_rows(catalog: Option<&RedactedModelCatalog>) -> (Vec<FlatModelRow<'_>>, f32) {
    let mut rows = Vec::new();
    let Some(providers) = catalog.map(|c| c.providers.as_slice()) else {
        return (rows, 0.0);
    };
    let multiple = providers.len() > 1;
    let mut y = 0.0;
    for (gi, provider) in providers.iter().enumerate() {
        if gi > 0 {
            y += GROUP_DIVIDER_GAP;
        }
        if multiple {
            y += GROUP_TITLE_HEIGHT;
        }
        for (mi, model) in provider.models.iter().enumerate() {
            if mi > 0 {
                y += ROW_GAP;
            }
            rows.push(FlatModelRow {
                provider_id: &provider.provider_id,
                model_id: &model.model_id,
                y,
            });
            y += ROW_HEIGHT;
        }
    }
    (rows, y)
}

pub(super) fn popover_list_height(catalog: Option<&RedactedModelCatalog>) -> f32 {
    flatten_model_rows(catalog).1.min(LIST_MAX_HEIGHT)
}

fn chosen_pill_el(sky: ModelPickerSky, dark: bool, y: f32) -> El {
    let (angle_deg, stops, inset_alpha, drop_blur, drop_color) = match (dark, sky) {
        (false, ModelPickerSky::Day) => (
            102.0_f32,
            [
                (0.0, Color::srgba_u8(104, 158, 240, 41)),
                (0.54, Color::srgba_u8(153, 201, 250, 38)),
                (1.0, Color::srgba_u8(255, 218, 148, 71)),
            ],
            0.72,
            3.0,
            Color::srgba_u8(32, 64, 118, 15),
        ),
        (false, ModelPickerSky::Night) => (
            105.0_f32,
            [
                (0.0, Color::srgba_u8(46, 68, 148, 41)),
                (0.68, Color::srgba_u8(92, 72, 168, 38)),
                (1.0, Color::srgba_u8(242, 214, 140, 51)),
            ],
            0.70,
            3.0,
            Color::srgba_u8(24, 34, 84, 20),
        ),
        (true, ModelPickerSky::Night) => (
            105.0_f32,
            [
                (0.0, Color::srgba_u8(54, 82, 168, 92)),
                (0.68, Color::srgba_u8(106, 86, 188, 87)),
                (1.0, Color::srgba_u8(255, 236, 178, 41)),
            ],
            0.15,
            4.0,
            Color::BLACK.alpha(0.24),
        ),
        (true, ModelPickerSky::Day) => (
            102.0_f32,
            [
                (0.0, Color::srgba_u8(84, 148, 240, 71)),
                (0.54, Color::srgba_u8(132, 188, 250, 56)),
                (1.0, Color::srgba_u8(255, 214, 138, 61)),
            ],
            0.15,
            4.0,
            Color::BLACK.alpha(0.24),
        ),
    };
    apply_shadows(
        el().key("sg-chosen-pill")
            .pin(Some(PILL_INSET_X), Some(y), Some(PILL_INSET_X), None)
            .h(ROW_HEIGHT)
            .radius(PILL_RADIUS)
            .linear_gradient(angle_deg.to_radians(), stops),
        &[
            shadow(1.0, 0.0, 0.0, Color::WHITE.alpha(inset_alpha), true),
            shadow(1.0, drop_blur, 0.0, drop_color, false),
        ],
    )
}

pub(super) fn picker_variants(
    current: Option<&crate::state::models::SelectedModel<'_>>,
    include_default: bool,
) -> Vec<String> {
    let mut variants = sort_reasoning_variants(current.and_then(|c| c.model.reasoning_variants.as_deref()));
    if include_default && current.is_some_and(|c| c.effort.is_none()) && !variants.is_empty() {
        variants.insert(0, "模型默认".to_owned());
    }
    variants
}

#[expect(
    clippy::too_many_arguments,
    reason = "flat parameter list for UI/state helper; wrapper struct adds boilerplate"
)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
)]
pub fn model_picker_popover<S: 'static>(
    catalog: Option<&RedactedModelCatalog>,
    selection: Option<&ModelSelection>,
    sky: ModelPickerSky,
    tokens: &ThemeTokens,
    ui: &ModelPickerUi,
    header: Option<El>,
    reduced_motion: bool,
    ui_mut: impl Fn(&mut S) -> &mut ModelPickerUi + Clone + 'static,
    on_action: impl Fn(&mut S, ModelPickerAction) + Clone + 'static,
) -> El {
    let providers = catalog.map_or(&[][..], |c| c.providers.as_slice());
    let multiple_providers = providers.len() > 1;
    let current = selected_model(catalog, selection);
    let has_header = header.is_some();
    let variants = picker_variants(current.as_ref(), has_header);
    let resolved_index = current
        .as_ref()
        .and_then(|c| c.effort)
        .and_then(|e| variants.iter().position(|v| v == e))
        .unwrap_or(0);

    let (flat_rows, content_height) = flatten_model_rows(catalog);
    let chosen_y = current.as_ref().and_then(|c| {
        flat_rows
            .iter()
            .find(|r| r.provider_id == c.provider.provider_id && r.model_id == c.model.model_id)
            .map(|r| r.y)
    });
    let check_progress = if ui.check_anim_active {
        let p = ((ui.time_sec - ui.check_anim_start) / DUR_CHECK_DRAW).clamp(0.0, 1.0) as f32;
        1.0 - (1.0 - p).powi(3)
    } else {
        1.0
    };

    let list_body = if providers.is_empty() {
        let on_settings = on_action.clone();
        col()
            .w_full()
            .py(6.0)
            .px(10.0)
            .gap(4.0)
            .child(text("尚未配置模型").font(TextStyle::new(12.5, 400.0).lh(18.0)).color(tokens.ink_faint))
            .child(
                el().key("sg-open-settings-models")
                    .h(26.0)
                    .px(8.0)
                    .radius(8.0)
                    .fill(tokens.soft_fill)
                    .center_y()
                    .cursor(Cursor::Pointer)
                    .focusable(true)
                    .role("button")
                    .label("模型设置")
                    .on_press(move |s: &mut S| on_settings(s, ModelPickerAction::OpenSettingsModels))
                    .child(text("模型设置").font(TextStyle::new(12.0, 500.0)).color(tokens.accent_ink)),
            )
    } else {
        let mut stack = el().key("sg-groups-stack").w_full().h(content_height);
        if ui.hover_alpha.value > 0.005 {
            stack = stack.child(
                el().key("sg-hover-pill")
                    .pin(Some(PILL_INSET_X), Some(ui.hover_y.value), Some(PILL_INSET_X), None)
                    .h(ROW_HEIGHT)
                    .radius(PILL_RADIUS)
                    .fill(tokens.glass_hover)
                    .opacity(ui.hover_alpha.value),
            );
        }
        if let Some(fallback_y) = chosen_y {
            let draw_y = if ui.chosen_initialized {
                ui.chosen_y.value
            } else {
                fallback_y
            };
            stack = stack.child(chosen_pill_el(sky, tokens.dark, draw_y));
        }

        let any_icon = providers
            .iter()
            .any(|p| p.models.iter().any(|m| m.icon.as_deref().and_then(find_model_icon).is_some()));
        let mut rows_col = col().w_full();
        let mut flat_idx = 0usize;
        for (gi, provider) in providers.iter().enumerate() {
            if gi > 0 {
                rows_col = rows_col.child(el().w_full().mt(7.0).h(GROUP_DIVIDER_GAP - 7.0).border_sides(
                    [1.0, 0.0, 0.0, 0.0],
                    color_mix_srgb(tokens.ink, Color::TRANSPARENT, 0.06),
                ));
            }
            if multiple_providers {
                let heading = provider.display_name.as_deref().unwrap_or(&provider.provider_id);
                rows_col = rows_col.child(
                    el().w_full().h(GROUP_TITLE_HEIGHT).pt(2.0).pb(4.0).px(9.0).center_y().child(
                        text(heading)
                            .font(TextStyle::new(10.5, 500.0).lh(13.0).tracking(0.315))
                            .color(tokens.ink_faint)
                            .truncate(),
                    ),
                );
            }
            for (mi, model) in provider.models.iter().enumerate() {
                if mi > 0 {
                    rows_col = rows_col.child(el().h(ROW_GAP));
                }
                let is_selected = current.as_ref().is_some_and(|c| {
                    c.provider.provider_id == provider.provider_id && c.model.model_id == model.model_id
                });
                let row_y = flat_rows[flat_idx].y;
                let row_idx = flat_idx;
                let (pid, mid) = (provider.provider_id.clone(), model.model_id.clone());
                let (ui_hover, act_select) = (ui_mut.clone(), on_action.clone());

                let icon_slot = any_icon.then(|| {
                    if let Some(spec) = model.icon.as_deref().and_then(find_model_icon) {
                        render_model_icon(spec, 15.0, tokens.ink)
                    } else {
                        el().size(15.0, 15.0).shrink_by(0.0)
                    }
                });
                let mut option = row()
                    .key(format!("sg-option-{row_idx}"))
                    .w_full()
                    .h(ROW_HEIGHT)
                    .px(9.0)
                    .gap(8.0)
                    .radius(8.0)
                    .center_y()
                    .cursor(Cursor::Pointer)
                    .focusable(true)
                    .focus_ring(1.5, -1.5, color_mix_srgb(tokens.accent, Color::TRANSPARENT, 0.55))
                    .press_on_return()
                    .role("option")
                    .label(model.model_id.clone())
                    .press_scale(0.985)
                    .checked(is_selected)
                    .on_hover_change(move |s: &mut S, over, _tx| {
                        let st = ui_hover(s);
                        if over {
                            st.set_hover(Some(row_idx), Some(row_y), reduced_motion);
                        } else if st.hovered_model_index == Some(row_idx) {
                            st.set_hover(None, None, reduced_motion);
                        }
                    })
                    .on_press(move |s: &mut S| {
                        act_select(
                            s,
                            ModelPickerAction::SelectModel {
                                provider_id: pid.clone(),
                                model_id: mid.clone(),
                            },
                        );
                    })
                    .children(icon_slot)
                    .child(
                        text(model.model_id.clone())
                            .font(TextStyle::new(12.5, if is_selected { 560.0 } else { 400.0 }).lh(16.0))
                            .color(tokens.ink)
                            .truncate()
                            .help_when_truncated(model.model_id.clone()),
                    )
                    .child(el().grow(1.0));

                if is_selected {
                    option = option.child(el().size(14.0, 14.0).shape(super::motion::draw_check_shape(
                        check_progress,
                        14.0,
                        1.9,
                        tokens.ink,
                    )));
                }
                rows_col = rows_col.child(option);
                flat_idx += 1;
            }
        }
        let mut viewport = col()
            .key(LIST_KEY)
            .role("listbox")
            .focus_group()
            .no_focus_follows()
            .w_full()
            .max_h(LIST_MAX_HEIGHT);
        if content_height > LIST_MAX_HEIGHT {
            viewport = viewport
                .scroll(ScrollSpec { stick_bottom: false })
                .scroll_mouse_drag(true)
                .scroll_edge_fade(14.0);
        }
        viewport.child(stack.child(rows_col))
    };

    let mut menu = col().key("sg-menu").w_full();
    if let Some(header) = header {
        menu = menu.child(header);
    }
    menu = menu.child(col().w_full().pt(LIST_PAD_TOP).px(LIST_PAD_X).pb(LIST_PAD_BOTTOM).child(list_body));

    if current.is_some() && (!variants.is_empty() || !has_header) {
        let ui_effort = ui_mut.clone();
        let on_commit_variants = variants.clone();
        let (act_effort, act_toggle) = (on_action.clone(), on_action.clone());
        let is_toggle =
            variants.len() == 2 && variants.iter().any(|v| v == "off") && variants.iter().any(|v| v == "on");

        let slider_el = effort_slider(
            &variants,
            resolved_index,
            variants.len() <= 1,
            sky,
            tokens,
            &ui.effort,
            reduced_motion,
            move |s: &mut S| &mut ui_effort(s).effort,
            move |s: &mut S, idx| {
                if let Some(variant) = on_commit_variants.get(idx) {
                    act_effort(s, ModelPickerAction::SetEffort(variant.clone()));
                }
            },
        );
        let mut effort_wrap = col()
            .key("sg-effort-divider")
            .w_full()
            .border_sides([1.0, 0.0, 0.0, 0.0], color_mix_srgb(tokens.ink, Color::TRANSPARENT, 0.075))
            .child(slider_el);
        if is_toggle {
            effort_wrap = effort_wrap.child(
                el().key("sg-effort-toggle-hit")
                    .pin(
                        Some(super::effort_slider::EFFORT_PAD_X),
                        Some(9.0),
                        Some(super::effort_slider::EFFORT_PAD_X),
                        None,
                    )
                    .h(16.0)
                    .cursor(Cursor::Pointer)
                    .role("button")
                    .label("切换推理强度")
                    .on_press(move |s: &mut S| act_toggle(s, ModelPickerAction::ToggleEffort)),
            );
        }
        menu = menu.child(effort_wrap);
    }

    let ui_leave = ui_mut.clone();
    let escape = move |s: &mut S| {
        let st = ui_mut(s);
        if st.effort.dragging || st.effort.preview_ratio.is_some() {
            st.effort.cancel_drag(reduced_motion);
        } else {
            on_action(s, ModelPickerAction::Close);
        }
    };
    let escape_layer = escape.clone();

    el().key("model-picker-popover")
        .w_full()
        .role("dialog")
        .focus_return("model-picker-trigger")
        .label("模型与推理强度")
        .on_hover_change(move |s: &mut S, over, _tx| {
            if !over {
                ui_leave(s).set_hover(None, None, reduced_motion);
            }
        })
        .on_escape(move |s: &mut S, _tx| escape(s))
        .key_layer(move |s: &mut S, ev, _tx| {
            if ev.key != Key::Escape {
                return false;
            }
            escape_layer(s);
            true
        })
        .child(glass_card(RADIUS_MODAL, tokens.dark, tokens, menu).w_full())
}

pub(super) fn selected_model_row(
    catalog: Option<&RedactedModelCatalog>,
    selection: Option<&ModelSelection>,
) -> Option<(usize, f32)> {
    let current = selected_model(catalog, selection)?;
    let (rows, _) = flatten_model_rows(catalog);
    rows.into_iter()
        .enumerate()
        .find(|(_, r)| r.provider_id == current.provider.provider_id && r.model_id == current.model.model_id)
        .map(|(index, row)| (index, row.y))
}
