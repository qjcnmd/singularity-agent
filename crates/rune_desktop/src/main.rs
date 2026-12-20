mod effort_slider;

use std::sync::Arc;
use std::time::Instant;

use effort_slider::{EFFORT_TIERS, effort_slider};
use rune::tok::motion;
use rune::{
    AppSpec, BackdropBlur, Color, Cx, El, ScrollSpec, Shadow, TextEdit, TextStyle, Tx, Waker, col,
    el, row, text, text_input,
};
use rune_kit::{Kit, Markdown, MarkdownStyle, math};

const FIXTURE_MD: &str = include_str!("fixture.md");
const SIDEBAR_WIDTH: f32 = 256.0;
const WIN_WIDTH: f32 = 1280.0;
const WIN_HEIGHT: f32 = 820.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scene {
    Idle,
    Rich,
    Picker,
}

struct BackendHandle {
    _rt: tokio::runtime::Runtime,
    _server: Arc<tokio::sync::Mutex<app::EmbeddedServer>>,
}

struct AppState {
    scene: Scene,
    dark: bool,
    effort_idx: usize,
    math: math::Client,
    composer: TextEdit,
    selected_text: Option<String>,
    annotations: Vec<String>,
    backend_summary: String,
    _backend: Option<BackendHandle>,
    started_at: Instant,
    ready_reported: bool,
}

impl AppState {
    fn new(scene: Scene) -> Self {
        let mut backend_summary = "PoC 独立模式".to_string();
        let backend = if std::env::var_os("SINGULARITY_HOME").is_some() {
            match tokio::runtime::Runtime::new() {
                Ok(rt) => {
                    let _enter = rt.enter();
                    match app::EmbeddedServer::start(true) {
                    Ok(server) => match rt.block_on(server.bootstrap()) {
                        Ok(boot) => {
                            let sessions: usize = boot.sessions_by_workspace.values().map(Vec::len).sum();
                            backend_summary = format!(
                                "AppServer 在线 · {} 项目 / {} 会话",
                                boot.workspaces.len(),
                                sessions
                            );
                            Some(BackendHandle {
                                _rt: rt,
                                _server: Arc::new(tokio::sync::Mutex::new(server)),
                            })
                        }
                        Err(err) => {
                            backend_summary = format!("bootstrap 失败: {}", err.message);
                            None
                        }
                    },
                    Err(err) => {
                        backend_summary = format!("backend 启动失败: {err}");
                        None
                    }
                    }
                },
                Err(err) => {
                    backend_summary = format!("runtime 失败: {err}");
                    None
                }
            }
        } else {
            None
        };

        Self {
            scene,
            dark: false,
            effort_idx: 3, // "high"
            math: math::Client::default(),
            composer: TextEdit::new(""),
            selected_text: None,
            annotations: Vec::new(),
            backend_summary,
            _backend: backend,
            started_at: Instant::now(),
            ready_reported: false,
        }
    }

    fn init_from_env() -> Self {
        let scene = match std::env::var("SINGULARITY_SCENE").as_deref() {
            Ok("idle") => Scene::Idle,
            Ok("picker") => Scene::Picker,
            _ => Scene::Rich,
        };
        Self::new(scene)
    }
}

fn hex(s: &str) -> Color {
    rune::color::hex(s).unwrap_or(Color::BLACK)
}

struct PaletteTokens {
    canvas: Color,
    sidebar: Color,
    fill_subtle: Color,
    fill: Color,
    ink: Color,
    ink_soft: Color,
    ink_faint: Color,
    line: Color,
    accent: Color,
    glass_bg: Color,
}

fn tokens(dark: bool) -> PaletteTokens {
    if dark {
        PaletteTokens {
            canvas: hex("#18181b"),
            sidebar: hex("#111113"),
            fill_subtle: hex("#1f1f23"),
            fill: hex("#27272d"),
            ink: hex("#f1f1f4"),
            ink_soft: hex("#a1a1aa"),
            ink_faint: hex("#7c7c87"),
            line: Color::WHITE.alpha(0.085),
            accent: hex("#0088ff"),
            glass_bg: hex("#1c1e28").alpha(0.76),
        }
    } else {
        PaletteTokens {
            canvas: hex("#ffffff"),
            sidebar: hex("#f9f9f9"),
            fill_subtle: hex("#f7f7f8"),
            fill: hex("#ededf0"),
            ink: hex("#0d0d0d"),
            ink_soft: hex("#4c4e56"),
            ink_faint: hex("#6e7078"),
            line: Color::BLACK.alpha(0.075),
            accent: hex("#0088ff"),
            glass_bg: Color::WHITE.alpha(0.73),
        }
    }
}

fn singularity_kit(dark: bool, t: &PaletteTokens) -> Kit {
    let mut k = Kit::neutral(dark);
    k.c.page = t.canvas;
    k.c.bg_base = t.canvas;
    k.c.bg_deep = t.sidebar;
    k.c.layer_01 = t.fill_subtle;
    k.c.layer_02 = t.fill;
    k.c.text_base = t.ink;
    k.c.text_muted = t.ink_soft;
    k.c.text_faint = t.ink_faint;
    k.c.text_accent = t.accent;
    k.c.border_muted = t.line;
    k.c.border_base = t.line;
    k.c.border_strong = if dark {
        Color::WHITE.alpha(0.14)
    } else {
        Color::BLACK.alpha(0.12)
    };
    k
}

fn sidebar_view(s: &AppState, t: &PaletteTokens) -> El {
    let brand = row()
        .w_full()
        .h(48.0)
        .px(16.0)
        .center_y()
        .child(text("Singularity").font(TextStyle::new(15.0, 600.0)).color(t.ink))
        .child(el().grow(1.0))
        .child(
            el().size(24.0, 24.0)
                .radius(6.0)
                .border(1.0, t.line)
                .center()
                .child(text("[]").font(TextStyle::new(10.0, 500.0)).color(t.ink_faint)),
        );

    let new_task = row()
        .w_full()
        .h(32.0)
        .px(12.0)
        .gap(8.0)
        .radius(8.0)
        .center_y()
        .child(text("+").font(TextStyle::new(15.0, 500.0)).color(t.ink_soft))
        .child(text("新建任务").font(TextStyle::new(13.5, 450.0)).color(t.ink));

    let search = row()
        .w_full()
        .h(32.0)
        .px(12.0)
        .gap(8.0)
        .radius(9.0)
        .fill(t.fill)
        .center_y()
        .child(text("搜索任务").font(TextStyle::new(13.0, 400.0)).color(t.ink_faint));

    let ws_header = row()
        .w_full()
        .px(12.0)
        .h(26.0)
        .center_y()
        .child(text("项目").font(TextStyle::new(12.0, 500.0)).color(t.ink_faint))
        .child(el().grow(1.0))
        .child(text("+").font(TextStyle::new(15.0, 400.0)).color(t.ink_faint));

    let ws_row = row()
        .w_full()
        .h(32.0)
        .px(12.0)
        .radius(9.0)
        .fill(t.fill)
        .center_y()
        .child(text("workspace").font(TextStyle::new(13.5, 500.0)).color(t.ink))
        .child(el().grow(1.0))
        .child(text("+").font(TextStyle::new(14.0, 450.0)).color(t.ink_soft));

    let session_row = row()
        .key("session-item")
        .w_full()
        .h(32.0)
        .px(12.0)
        .radius(9.0)
        .fill(t.canvas)
        .border(0.75, t.line)
        .shadow(3.0, 1.0, Color::BLACK.alpha(0.05))
        .center_y()
        .child(text("请对比 WebV").font(TextStyle::new(13.0, 450.0)).color(t.ink))
        .child(el().grow(1.0))
        .child(text("刚刚").font(TextStyle::new(11.5, 400.0)).color(t.ink_faint));

    let backend_badge = text(s.backend_summary.clone())
        .font(TextStyle::new(11.0, 400.0))
        .color(t.ink_faint);

    let footer = row()
        .w_full()
        .h(44.0)
        .px(14.0)
        .center_y()
        .child(text("设置").font(TextStyle::new(13.0, 450.0)).color(t.ink_soft))
        .child(el().grow(1.0))
        .child(
            el().key("theme-toggle")
                .size(28.0, 28.0)
                .radius(8.0)
                .focusable(true)
                .role("button")
                .label("切换主题")
                .center()
                .on_press(|s: &mut AppState| s.dark = !s.dark)
                .child(
                    text(if s.dark { "日" } else { "夜" })
                        .font(TextStyle::new(12.5, 500.0))
                        .color(t.ink_soft),
                ),
        );

    col()
        .w(SIDEBAR_WIDTH)
        .h_full()
        .fill(t.sidebar)
        .border_sides([0.0, 1.0, 0.0, 0.0], t.line)
        .child(brand)
        .child(
            col()
                .w_full()
                .px(10.0)
                .gap(8.0)
                .child(new_task)
                .child(search)
                .child(el().h(6.0))
                .child(ws_header)
                .child(ws_row)
                .children((s.scene != Scene::Idle).then_some(session_row)),
        )
        .child(el().grow(1.0))
        .child(col().w_full().px(14.0).pb(4.0).child(backend_badge))
        .child(footer)
}

fn header_view(s: &AppState, t: &PaletteTokens) -> El {
    let title = if s.scene == Scene::Idle {
        "新建任务"
    } else {
        "请对比 WebV"
    };
    let pill = el()
        .h(26.0)
        .px(10.0)
        .radius(13.0)
        .fill(t.fill_subtle)
        .border(0.75, t.line)
        .center()
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(
                    el().size(48.0, 5.0)
                        .radius(2.5)
                        .fill(t.fill)
                        .clip_rounded(2.5)
                        .child(el().size(6.0, 5.0).radius(2.5).fill(t.accent)),
                )
                .child(text("1%").font(TextStyle::new(11.5, 500.0)).color(t.ink_soft)),
        );

    row()
        .w_full()
        .h(48.0)
        .px(24.0)
        .center_y()
        .child(text(title).font(TextStyle::new(14.0, 600.0)).color(t.ink))
        .child(el().w(8.0))
        .child(text("workspace").font(TextStyle::new(13.0, 400.0)).color(t.ink_faint))
        .child(el().grow(1.0))
        .child(pill)
}

fn composer_view(s: &AppState, t: &PaletteTokens) -> El {
    let effort_label = EFFORT_TIERS[s.effort_idx.min(EFFORT_TIERS.len() - 1)];
    let picker_trigger = el()
        .key("model-picker-trigger")
        .h(26.0)
        .px(10.0)
        .radius(13.0)
        .fill(if s.scene == Scene::Picker { t.fill } else { Color::TRANSPARENT })
        .focusable(true)
        .role("button")
        .label("切换模型与推理强度")
        .center()
        .on_press(|s: &mut AppState| {
            s.scene = if s.scene == Scene::Picker {
                Scene::Rich
            } else {
                Scene::Picker
            };
        })
        .child(
            row()
                .gap(5.0)
                .center_y()
                .child(text("bench-model").font(TextStyle::new(12.5, 450.0)).color(t.ink))
                .child(text(effort_label).font(TextStyle::new(12.5, 400.0)).color(t.ink_faint)),
        );

    let send_btn = el()
        .key("send-button")
        .size(28.0, 28.0)
        .radius(14.0)
        .fill(t.fill)
        .center()
        .child(text("^").font(TextStyle::new(13.0, 600.0)).color(t.ink_soft));

    let editor = text_input(&s.composer, TextStyle::new(14.0, 400.0).lh(20.0))
        .key("composer-input")
        .w_full()
        .h(36.0)
        .label("任务说明")
        .placeholder("输入任务或 / 调用技能", t.ink_faint)
        .color(t.ink)
        .return_inserts_newline(true)
        .on_edit(|s: &mut AppState| &mut s.composer);

    let card = col()
        .key("composer-card")
        .w(680.0)
        .px(16.0)
        .py(12.0)
        .gap(8.0)
        .radius(22.0)
        .continuous_corners()
        .fill(t.canvas)
        .border(1.0, t.accent.alpha(0.32))
        .shadow(14.0, 4.0, Color::BLACK.alpha(0.05))
        .child(editor)
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    el().size(26.0, 26.0)
                        .radius(13.0)
                        .center()
                        .child(text("+").font(TextStyle::new(16.0, 400.0)).color(t.ink_soft)),
                )
                .child(el().grow(1.0))
                .child(picker_trigger)
                .child(el().w(6.0))
                .child(send_btn),
        );

    row().w_full().py(14.0).center().child(card)
}

fn model_picker_popover(s: &AppState, t: &PaletteTokens) -> El {
    let selected_row = row()
        .w_full()
        .h(32.0)
        .px(10.0)
        .radius(9.0)
        .linear_gradient(
            105.0_f32.to_radians(),
            [
                (0.0, hex("#dcebff").alpha(0.75)),
                (0.65, hex("#f3f6fb").alpha(0.65)),
                (1.0, hex("#ffefd2").alpha(0.78)),
            ],
        )
        .center_y()
        .child(text("bench-model").font(TextStyle::new(13.0, 500.0)).color(t.ink))
        .child(el().grow(1.0))
        .child(text("v").font(TextStyle::new(12.0, 600.0)).color(t.ink_soft));

    let slider = effort_slider(s.effort_idx, s.dark, |s: &mut AppState, idx| {
        s.effort_idx = idx;
    });

    col()
        .key("model-picker-popover")
        .w(244.0)
        .padding(8.0)
        .gap(10.0)
        .radius(16.0)
        .continuous_corners()
        .clip_rounded(16.0)
        .backdrop_blur(BackdropBlur::new(18.0).saturate(1.85))
        .fill(t.glass_bg)
        .border(0.75, if s.dark { Color::WHITE.alpha(0.16) } else { Color::BLACK.alpha(0.09) })
        .box_shadow(Shadow::core_animation(0.0, 14.0, 36.0, Color::BLACK.alpha(0.16)))
        .box_shadow(Shadow::core_animation(0.0, 2.0, 8.0, Color::BLACK.alpha(0.06)))
        .motion(motion::SNAPPY)
        .child(selected_row)
        .child(col().w_full().px(3.0).pb(2.0).child(slider))
}

fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let t = tokens(s.dark);
    let kit = singularity_kit(s.dark, &t);
    let selection_rects = cx.selection_rects();

    let body: El = if s.scene == Scene::Idle {
        col()
            .w_full()
            .grow(1.0)
            .center()
            .gap(8.0)
            .child(text("Singularity 原生 Rune 工作台").font(TextStyle::new(18.0, 600.0)).color(t.ink))
            .child(
                text(s.backend_summary.clone())
                    .font(TextStyle::new(13.0, 400.0))
                    .color(t.ink_faint),
            )
    } else {
        let mut md_style = MarkdownStyle::from_kit(&kit);
        let _ = &mut md_style;
        let doc = Markdown::new(FIXTURE_MD)
            .style(md_style)
            .selectable(true)
            .build(&kit);

        let annotation_pills = (!s.annotations.is_empty()).then(|| {
            row()
                .w_full()
                .gap(8.0)
                .children(s.annotations.iter().enumerate().map(|(i, quote)| {
                    el().px(10.0)
                        .py(4.0)
                        .radius(8.0)
                        .fill(t.accent.alpha(0.10))
                        .border(0.75, t.accent.alpha(0.28))
                        .child(
                            text(format!("批注 #{}: {}", i + 1, quote.chars().take(24).collect::<String>()))
                                .font(TextStyle::new(12.0, 500.0))
                                .color(t.accent),
                        )
                }))
        });

        let content = col()
            .key("conversation-doc")
            .w(740.0)
            .py(12.0)
            .gap(12.0)
            .selection_group(true)
            .on_selection_change(|s: &mut AppState, change, _| {
                s.selected_text = change.selection().map(|sel| sel.text().to_owned());
            })
            .children(annotation_pills)
            .child(doc);

        col()
            .key("conversation-scroll")
            .w_full()
            .grow(1.0)
            .scroll(ScrollSpec { stick_bottom: false })
            .child(row().w_full().center().px(28.0).child(content))
    };

    let main_col = col()
        .w_full()
        .grow(1.0)
        .h_full()
        .fill(t.canvas)
        .child(header_view(s, &t))
        .child(body)
        .child(composer_view(s, &t));

    let mut root = el()
        .key("root")
        .w_full()
        .h_full()
        .fill(t.canvas)
        .child(row().w_full().h_full().child(sidebar_view(s, &t)).child(main_col));

    // Floating annotation toolbar anchored to active cross-block selection rect.
    if let (Some(first), Some(_)) = (selection_rects.first(), s.selected_text.as_ref()) {
        let tx = first[0].clamp(SIDEBAR_WIDTH + 16.0, WIN_WIDTH - 120.0);
        let ty = (first[1] - 34.0).max(56.0);
        let toolbar = el()
            .key("annotation-toolbar")
            .absolute(tx, ty)
            .h(28.0)
            .px(12.0)
            .radius(14.0)
            .fill(t.ink)
            .keeps_text_selection()
            .focusable(true)
            .role("button")
            .label("批注")
            .center()
            .shadow(8.0, 2.0, Color::BLACK.alpha(0.22))
            .on_press(|s: &mut AppState| {
                if let Some(q) = s.selected_text.clone() {
                    s.annotations.push(q);
                }
            })
            .child(text("批注").font(TextStyle::new(12.0, 500.0)).color(t.canvas));
        root = root.child(toolbar);
    }

    if s.scene == Scene::Picker {
        // Positioned directly above `bench-model high` pill matching webview2-model-picker.png.
        let pop_x = WIN_WIDTH - 170.0 - 244.0 + 30.0;
        let pop_y = WIN_HEIGHT - 100.0 - 118.0;
        root = root.child(el().absolute(pop_x, pop_y).child(model_picker_popover(s, &t)));
    }

    root
}

fn setup(s: &mut AppState, wake: Waker) {
    s.math.set_waker(wake);
}

fn poll(s: &mut AppState, _: f64, _: &mut Tx) -> bool {
    if !s.ready_reported {
        s.ready_reported = true;
        eprintln!("[rune-ready] {} ms", s.started_at.elapsed().as_millis());
    }
    s.math.changed()
}

fn main() {
    rune::run(AppSpec {
        scenes: &[
            ("idle", |s: &mut AppState| s.scene = Scene::Idle),
            ("rich", |s: &mut AppState| s.scene = Scene::Rich),
            ("picker", |s: &mut AppState| s.scene = Scene::Picker),
        ],
        setup: Some(setup),
        poll: Some(poll),
        ..AppSpec::new("Singularity (Rune PoC)", (WIN_WIDTH, WIN_HEIGHT), AppState::init_from_env, view)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    #[test]
    fn effort_slider_switches_tier_on_press() {
        let mut rt = Runtime::new(
            AppState::new(Scene::Picker),
            view,
            (WIN_WIDTH, WIN_HEIGHT),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let (x, y) = rt.find("effort-tier-1").expect("tier-1 exists");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.effort_idx, 1);
    }

    #[test]
    fn composer_accepts_cjk_utf8_text() {
        let mut rt = Runtime::new(
            AppState::new(Scene::Rich),
            view,
            (WIN_WIDTH, WIN_HEIGHT),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let (x, y) = rt.find("composer-input").expect("composer exists");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.state.composer.insert_text_at(0, "中文输入法测试：批注与公式");
        rt.frame(1.0 / 60.0);
        assert!(rt.state.composer.text.contains("中文输入法测试"));
    }

    #[test]
    fn markdown_selection_toolbar_keeps_selection_and_creates_annotation() {
        let mut rt = Runtime::new(
            AppState::new(Scene::Rich),
            view,
            (WIN_WIDTH, WIN_HEIGHT),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let doc = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("conversation-doc"))
            .expect("conversation-doc exists");
        let start_x = doc.rect[0] + 16.0;
        let start_y = doc.rect[1] + 24.0;
        let end_x = doc.rect[0] + 280.0;
        let end_y = doc.rect[1] + 90.0;
        rt.pointer_move(start_x, start_y);
        rt.pointer_down(start_x, start_y);
        rt.frame(1.0 / 60.0);
        for step in 1..=6 {
            let t = step as f32 / 6.0;
            rt.pointer_move(start_x + (end_x - start_x) * t, start_y + (end_y - start_y) * t);
            rt.frame(1.0 / 60.0);
        }
        rt.pointer_up(end_x, end_y);
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        assert!(
            rt.state.selected_text.as_deref().is_some_and(|t| !t.is_empty()),
            "cross-block drag inside Markdown should populate selected_text"
        );
        let (bx, by) = rt.find("annotation-toolbar").expect("annotation toolbar visible");
        rt.pointer_down(bx, by);
        rt.pointer_up(bx, by);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.annotations.len(), 1);
        assert!(rt.state.selected_text.is_some(), "keeps_text_selection preserves selection");
    }
}
