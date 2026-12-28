pub mod activity_icons;
pub mod annotations;
pub mod composer;
pub mod conversation;
pub mod diagram_viewer;
pub mod dispatch;
pub mod effort_slider;
mod events;
pub mod file_panel;
pub mod header;
pub mod model_picker;
pub mod motion;
mod overlays;
pub(crate) mod primitives;
pub mod right_rail;
pub mod settings;
pub mod sidebar;

use std::sync::{Arc, OnceLock};
use std::time::Instant;

use protocol::{ModelSelection, RedactedModelCatalog};
use rune::{Cx, El, Pixels, TextEdit, Tx, col, el, row};
use rune_kit::{Kit, math};

use crate::bridge::Bridge;
use crate::state::AppStore;
use crate::state::prefs::{
    FILE_PANEL_WIDTH_MIN, MIN_CHAT_WIDTH, clamp_file_panel_width, clamp_sidebar_width,
};
use crate::theme::{HEADER_HEIGHT, TITLEBAR_HEIGHT, ThemeTokens, build_kit};

const APP_TITLE: &str = app_core::identity::APP_NAME;

use annotations::{AnnotationsUi, selection_toolbar_view};
use composer::{ComposerUi, composer_view};
use conversation::ConversationUi;
use diagram_viewer::{DiagramViewerUi, diagram_viewer_view};
use file_panel::file_panel_view;
use header::{HeaderUi, header_actions_menu, header_view};
use model_picker::{ModelPickerUi, model_picker_popover};
use right_rail::{RightRailUi, right_rail_view};
use settings::confirm_dialog_view;
use settings::{SettingsUi, settings_modal_view};
use sidebar::{
    SidebarUi, sidebar_context_menu, sidebar_resize_handle, sidebar_view, titlebar_sidebar_toggle,
};

pub const DEFAULT_WIN_WIDTH: f32 = 1280.0;
pub const DEFAULT_WIN_HEIGHT: f32 = 820.0;
pub const MIN_WIN_WIDTH: f32 = 820.0;
pub const MIN_WIN_HEIGHT: f32 = 540.0;

pub struct RenameDialogState {
    pub session_id: String,
    pub input: TextEdit,
    pub pending: bool,
    pub error: Option<String>,
}

pub struct DeleteDialogState {
    pub session_id: String,
    pub title: String,
    pub pending: bool,
    pub error: Option<String>,
}

pub struct RemoveWorkspaceDialogState {
    pub workspace: protocol::Workspace,
    pub pending: bool,
    pub error: Option<String>,
}

pub struct ImageLightboxState {
    pub key: crate::bridge::ImageDecodeKey,
    pub name: String,
    pub dimensions: Option<(u32, u32)>,
    pub pixels: Option<Pixels>,
}

struct SearchLanding {
    selection_request: u64,
    session_id: String,
    entry_id: String,
    query: String,
    branch_requested: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ThemeCacheKey {
    dark: bool,
    accent: crate::theme::AccentId,
    font_size_bits: u32,
    reduced_transparency: bool,
}

pub struct CachedTheme {
    pub tokens: ThemeTokens,
    pub kit: Kit,
    pub syntax_theme: rune_kit::syntax::SyntaxTheme,
    pub markdown_style: rune_kit::markdown::MarkdownStyle,
}

static WINDOW_MINIMIZED_PROBE: OnceLock<Arc<dyn Fn() -> bool + Send + Sync>> = OnceLock::new();

pub fn set_window_minimized_probe(probe: impl Fn() -> bool + Send + Sync + 'static) {
    let _ = WINDOW_MINIMIZED_PROBE.set(Arc::new(probe));
}

pub fn image_content_hash(data_url: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325 ^ (data_url.len() as u64);
    for &b in data_url.as_bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "flat independent UI/persisted flags; nesting adds indirection"
)]
pub struct DesktopApp {
    pub store: AppStore,
    pub bridge: Option<Bridge>,
    pub math: math::Client,
    pub math_resting: bool,
    pub window_minimized: bool,
    pub images_deferred_while_minimized: bool,
    pub sidebar: SidebarUi,
    pub header: HeaderUi,
    pub composer: ComposerUi,
    pub conversation: ConversationUi,
    pub annotations: AnnotationsUi,
    pub diagram_viewer: DiagramViewerUi,
    pub model_picker: ModelPickerUi,
    pub right_rail: RightRailUi,
    pub file_panel: file_panel::FilePanelUi,
    pub settings: SettingsUi,
    pub rename_dialog: Option<RenameDialogState>,
    pub delete_dialog: Option<DeleteDialogState>,
    pub remove_workspace_dialog: Option<RemoveWorkspaceDialogState>,
    pub image_lightbox: Option<ImageLightboxState>,
    pub dialog_enter: motion::EnterAnim,
    pub toast_enter: motion::EnterAnim,
    pub last_toast_id: u64,
    pub last_draft_key: Option<String>,
    pub last_session_id: Option<String>,
    pub last_scroll_to_latest_seq: u64,
    pub pending_copy: Option<String>,
    pub pending_open_urls: Vec<String>,
    search_landing: Option<SearchLanding>,
    search_due: Option<f64>,
    pub images: dispatch::ImageCacheUi,
    pub next_relative_time_at: f64,
    pub reduced_motion: std::cell::Cell<bool>,
    reduced_transparency: std::cell::Cell<bool>,
    pub viewport_size: std::cell::Cell<(f32, f32)>,
    pub system_dark: bool,
    pub started_at: Instant,
    pub last_clock: Option<f64>,
    pub ready_reported: bool,
    pub startup_error: Option<String>,
    pub pending_scene_picker_open: bool,
    pub pending_scene_settings_open: bool,
    pub pending_scene_dark: Option<bool>,
    pub pending_scene_rail_open: Option<bool>,
    pub last_selection_rect: std::cell::Cell<Option<[f32; 4]>>,
    pub shutdown_done: bool,
    cached_theme: std::cell::RefCell<Option<(ThemeCacheKey, CachedTheme)>>,
}

impl Default for DesktopApp {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopApp {
    fn file_panel_open(&self) -> bool {
        !self.store.backend.file_tabs.tabs.is_empty() && !self.store.backend.file_panel_hidden
    }

    fn sidebar_limit(&self) -> f32 {
        self.viewport_size.get().0 - MIN_CHAT_WIDTH - FILE_PANEL_WIDTH_MIN
    }

    fn sidebar_displaced(&self) -> bool {
        self.file_panel.is_visible(self.file_panel_open())
            && clamp_sidebar_width(self.store.backend.prefs.sidebar_width) > self.sidebar_limit()
    }

    fn sidebar_width(&self) -> f32 {
        if self.sidebar_displaced()
            || (self.store.backend.prefs.sidebar_collapsed && !self.sidebar.is_animating())
        {
            0.0
        } else {
            clamp_sidebar_width(self.store.backend.prefs.sidebar_width)
        }
    }

    fn stage_width(&self) -> f32 {
        self.viewport_size.get().0 - self.sidebar_width()
    }

    fn file_panel_width(&self) -> f32 {
        clamp_file_panel_width(self.store.backend.prefs.file_panel_width, self.stage_width())
    }

    pub fn new() -> Self {
        let system_dark = false;
        Self {
            store: AppStore::new(system_dark, DEFAULT_WIN_WIDTH),
            bridge: None,
            math: math::Client::default(),
            math_resting: false,
            window_minimized: false,
            images_deferred_while_minimized: false,
            sidebar: SidebarUi::default(),
            header: HeaderUi::default(),
            composer: ComposerUi::default(),
            conversation: ConversationUi::default(),
            annotations: AnnotationsUi::default(),
            diagram_viewer: DiagramViewerUi::default(),
            model_picker: ModelPickerUi::default(),
            right_rail: RightRailUi::default(),
            file_panel: file_panel::FilePanelUi::default(),
            settings: SettingsUi::default(),
            rename_dialog: None,
            delete_dialog: None,
            remove_workspace_dialog: None,
            image_lightbox: None,
            dialog_enter: motion::EnterAnim::settled(motion::DUR_SPRING),
            toast_enter: motion::EnterAnim::settled(motion::DUR_FADE),
            last_toast_id: 0,
            last_draft_key: None,
            last_session_id: None,
            last_scroll_to_latest_seq: 0,
            pending_copy: None,
            pending_open_urls: Vec::new(),
            search_landing: None,
            search_due: None,
            images: dispatch::ImageCacheUi::default(),
            next_relative_time_at: 0.0,
            reduced_motion: std::cell::Cell::new(false),
            reduced_transparency: std::cell::Cell::new(false),
            viewport_size: std::cell::Cell::new((DEFAULT_WIN_WIDTH, DEFAULT_WIN_HEIGHT)),
            system_dark,
            started_at: Instant::now(),
            last_clock: None,
            ready_reported: false,
            startup_error: None,
            pending_scene_picker_open: false,
            pending_scene_settings_open: false,
            pending_scene_dark: None,
            pending_scene_rail_open: None,
            last_selection_rect: std::cell::Cell::new(None),
            shutdown_done: false,
            cached_theme: std::cell::RefCell::new(None),
        }
    }

    pub fn is_dark(&self) -> bool {
        self.store.backend.prefs.theme.is_dark(self.system_dark)
    }

    pub fn cached_theme(&self) -> std::cell::Ref<'_, CachedTheme> {
        let key = ThemeCacheKey {
            dark: self.is_dark(),
            reduced_transparency: self.reduced_transparency.get(),
            accent: self.store.backend.prefs.accent_color,
            font_size_bits: self.store.backend.prefs.message_font_size.to_bits(),
        };
        let needs_rebuild = self.cached_theme.borrow().as_ref().is_none_or(|(k, _)| *k != key);
        if needs_rebuild {
            let mut tokens =
                ThemeTokens::with_font_size(key.dark, key.accent, self.store.backend.prefs.message_font_size);
            if key.reduced_transparency {
                tokens.glass_bg = tokens.glass_bg.alpha(1.0);
            }
            let kit = build_kit(key.dark, &tokens);
            let syntax_theme = crate::theme::build_syntax_theme(&kit, key.dark);
            let markdown_style = crate::theme::build_markdown_style(&kit, &tokens);
            *self.cached_theme.borrow_mut() = Some((
                key,
                CachedTheme {
                    tokens,
                    kit,
                    syntax_theme,
                    markdown_style,
                },
            ));
        }
        std::cell::Ref::map(self.cached_theme.borrow(), |opt| &opt.as_ref().expect("theme cached").1)
    }

    pub fn tokens(&self) -> ThemeTokens {
        self.cached_theme().tokens.clone()
    }

    pub fn model_catalog(&self) -> Option<&RedactedModelCatalog> {
        self.store.backend.sync.bootstrap.as_ref().map(|b| &b.model_catalog)
    }

    pub fn current_selection(&self) -> Option<ModelSelection> {
        self.store.model_selection()
    }

    pub fn close_lightbox(&mut self) {
        self.image_lightbox = None;
        self.images.clear_lightbox();
    }

    pub fn is_window_minimized(&self) -> bool {
        self.window_minimized || WINDOW_MINIMIZED_PROBE.get().is_some_and(|probe| probe())
    }

    pub fn may_have_math(&self) -> bool {
        self.store.timeline_summary().has_math
            || self.store.backend.open_documents.iter().any(|((_, path), doc)| {
                matches!(crate::state::workspace::path_extension(path).as_str(), "md" | "markdown")
                    && rune_kit::math::may_have_math(&doc.content)
            })
    }

    pub fn sync_math_awake(&mut self) {
        if self.math_resting && self.may_have_math() {
            self.math.hold();
            self.math_resting = false;
        }
    }

    pub fn shutdown(&mut self) {
        if self.shutdown_done {
            return;
        }
        self.shutdown_done = true;
        if let Some(bridge) = self.bridge.take() {
            self.store.flush_all_persistence(&bridge);
            bridge.shutdown();
        }
    }
}

pub use events::{on_key, on_memory_warning, on_rest, on_window_event, poll, setup};
use overlays::{image_lightbox_view, rename_session_dialog, status_banner_and_toasts};

pub fn root_view(app: &DesktopApp, cx: &mut Cx<DesktopApp>) -> El {
    let reduced_motion = cx.system_reduced_motion();
    app.reduced_motion.set(reduced_motion);
    app.reduced_transparency.set(cx.system_reduced_transparency());
    let theme = app.cached_theme();
    let tokens = &theme.tokens;
    cx.caption_color(tokens.ink_soft);
    let kit = &theme.kit;
    let win_size = cx.window_size();
    app.viewport_size.set(win_size);
    let selection_rects = cx.selection_rects();
    let file_panel_visible = app.file_panel_open();
    let sidebar_open = app.sidebar_width() > 0.0;
    if app.annotations.editor.is_none() {
        app.last_selection_rect.set(selection_rects.first().copied());
    }

    let header_el = header_view(&app.store, tokens, kit, &app.header, dispatch::handle_header);
    let conv_el = conversation::desktop_view(app, &theme, cx.system_screen_reader());
    let bottom_dock_el = if let Some(session) = app.store.backend.sync.session.as_ref()
        && let Some(req) = session.runtime.pending_question.as_ref()
    {
        let sid = session.summary.thread_id.as_str();
        let origin = crate::state::origin_control(Some(sid), &req.item_id);
        let submitting = app.store.is_pending(&crate::state::PendingAction::AnswerQuestion {
            session_id: sid.to_owned(),
            item_id: req.item_id.clone(),
        });
        let stopping = app.store.is_aborting_session(Some(sid));
        let step_p = if app.conversation.question_step_enter.is_active() {
            app.conversation.question_step_enter.progress()
        } else {
            1.0
        };
        let dock = conversation::question::question_dock_view(
            req,
            app.store.ui.question_drafts.get(sid),
            &app.conversation.question_custom_edit,
            submitting,
            stopping,
            app.store.pending.action_errors.get(&origin).map(String::as_str),
            step_p,
            app.conversation.question_step_dir,
            tokens,
            std::rc::Rc::new(|s: &mut DesktopApp, ev| {
                dispatch::handle_conversation(s, conversation::ConversationAction::Question(ev));
            }),
            std::rc::Rc::new(|s: &mut DesktopApp| &mut s.conversation.question_custom_edit),
            std::rc::Rc::new(|s: &mut DesktopApp| {
                dispatch::handle_composer(s, composer::ComposerAction::Abort);
            }),
        );
        if app.conversation.question_enter.is_active() {
            motion::apply_slide_y_enter(dock, app.conversation.question_enter.progress(), 8.0)
        } else {
            dock
        }
    } else {
        composer_view(
            &app.store,
            tokens,
            &app.composer,
            app.model_picker.open,
            win_size,
            dispatch::handle_composer,
            |s: &mut DesktopApp| &mut s.composer.input,
        )
    };

    let bottom_dock_el = bottom_dock_el.on_layout_tx(|app: &mut DesktopApp, [_, top, _, _], tx| {
        if app.right_rail.dock_top == top {
            tx.live_only();
        } else {
            app.right_rail.dock_top = top;
        }
    });
    let is_empty_task = app.store.active_session_id().is_none() && app.store.backend.sync.session.is_none();
    let mut center_col = col()
        .key("center-column")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(tokens.canvas)
        .child(header_el);

    if is_empty_task {
        center_col = center_col.child(el().grow(1.0)).child(bottom_dock_el).child(el().grow(1.25));
    } else {
        center_col = center_col.child(conv_el).child(bottom_dock_el);
    }

    let main_stage = if sidebar_open {
        el().key("main-stage")
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .corners([14.0, 0.0, 0.0, 0.0])
            .continuous_corners()
            .clip_corners([14.0, 0.0, 0.0, 0.0])
            .fill(tokens.canvas)
            .border_sides([1.0, 0.0, 0.0, 1.0], tokens.line)
            .child(center_col)
    } else {
        el().key("main-stage")
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .fill(tokens.canvas)
            .border_sides([1.0, 0.0, 0.0, 0.0], tokens.line)
            .child(center_col)
    };

    let trailing_chrome = cx.chrome_insets().trailing;
    let titlebar = row()
        .key("window-titlebar")
        .w_full()
        .h(TITLEBAR_HEIGHT)
        .pl(12.0)
        .gap(8.0)
        .fill(tokens.sidebar)
        .center_y()
        .window_drag()
        .child(titlebar_sidebar_toggle(
            sidebar_open && !app.store.backend.prefs.sidebar_collapsed,
            tokens,
            dispatch::handle_sidebar,
        ))
        .child(el().grow(1.0).h_full())
        .child(el().w(trailing_chrome.max(138.0)).h_full().shrink_by(0.0));

    let mut workspace = row().key("workspace-body").w_full().grow(1.0).min_h(0.0);
    if sidebar_open {
        workspace = workspace
            .child(sidebar_view(
                &app.store,
                tokens,
                kit,
                &app.sidebar,
                dispatch::handle_sidebar,
                |s: &mut DesktopApp| &mut s.sidebar.search,
            ))
            .child(sidebar_resize_handle(&app.store, tokens, &app.sidebar, dispatch::handle_sidebar));
    }
    workspace = workspace.child(main_stage);
    let mut panel_space = 0.0;
    if app.file_panel.is_visible(file_panel_visible) {
        let panel_width = app.file_panel_width();
        panel_space = panel_width * app.file_panel.slide_factor(file_panel_visible).clamp(0.0, 1.0);
        let panel = file_panel_view(
            &app.store,
            &theme,
            reduced_motion,
            &app.file_panel,
            panel_width,
            dispatch::handle_file_panel,
        );
        workspace = workspace.child(
            el().key("file-panel-slot")
                .w(panel_space)
                .shrink_by(0.0)
                .h_full()
                .clip_soft(0.0)
                .child(panel.absolute(0.0, 0.0)),
        );
    }
    let shell = col()
        .key("main-shell")
        .w_full()
        .h_full()
        .fill(tokens.sidebar)
        .child(titlebar)
        .child(workspace);
    let mut root = el().key("workspace-layer").w_full().h_full().child(shell);
    if app.right_rail.is_visible() {
        let (opacity, dx, dy, scale) = app.right_rail.panel_motion();
        let rail_max_w =
            crate::theme::INSPECTOR_WIDTH.min((app.stage_width() - panel_space - 32.0).max(200.0));
        let rail_max_h = (app.right_rail.dock_top - TITLEBAR_HEIGHT - HEADER_HEIGHT - 12.0).max(80.0);
        let rail = right_rail_view(
            &app.store,
            tokens,
            (!reduced_motion).then_some(app.conversation.anim_time_sec),
            &app.right_rail,
            rail_max_w,
            rail_max_h,
            dispatch::handle_right_rail,
        )
        .origin(1.0, 0.0)
        .scale(scale)
        .opacity(opacity);
        root = root.child(
            el().key("right-rail-anchor")
                .pin(
                    None,
                    Some(TITLEBAR_HEIGHT + HEADER_HEIGHT + 4.0 + dy),
                    Some(panel_space + 16.0 - dx),
                    None,
                )
                .child(rail),
        );
    }

    if app.composer.is_capsule_visible()
        && app.store.active_session_id().is_none()
        && let Some((kind, span, pop)) =
            composer::capsule_popover_view(&app.store, tokens, &app.composer, dispatch::handle_composer)
        && let Some(r) = app.composer.capsule_rect(kind)
    {
        let (alpha, dy, scale) = app.composer.capsule_motion();
        let left = (r[0] + (r[2] - span) * 0.5).clamp(8.0, (win_size.0 - span - 8.0).max(8.0));
        let bottom = (win_size.1 - r[1] + 8.0).max(8.0);
        if app.composer.open_capsule.is_some() {
            let bd = el()
                .key("capsule-popover-backdrop")
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .on_press(|s: &mut DesktopApp, tx: &mut Tx| {
                    let hit = tx.press_point().and_then(|pt| {
                        s.composer.capsule_rects.iter().find_map(|(k, r)| {
                            let inside = composer::capsule_visible(&s.store, *k)
                                && pt.window_x >= r[0]
                                && pt.window_x <= r[0] + r[2]
                                && pt.window_y >= r[1]
                                && pt.window_y <= r[1] + r[3];
                            inside.then_some(*k)
                        })
                    });
                    if let Some(target) = hit {
                        dispatch::handle_composer(s, composer::ComposerAction::ToggleCapsulePopover(target));
                    } else {
                        dispatch::handle_composer(s, composer::ComposerAction::CloseCapsulePopover);
                    }
                });
            root = root.child(bd);
        }
        root = root.child(
            el().key(format!("capsule-popover-anchor-{kind:?}"))
                .w(span)
                .center()
                .pin(Some(left), None, None, Some(bottom))
                .origin(0.5, 1.0)
                .transform_matrix([scale, 0.0, 0.0, scale, 0.0, dy])
                .opacity(alpha)
                .opacity_motion(rune::Spring::NONE)
                .child(pop),
        );
    }

    if app.model_picker.is_visible() {
        let sky = app.store.backend.prefs.model_picker_style.resolve_sky(app.is_dark());
        let catalog = app.model_catalog();
        let sel = app.current_selection();
        let (opacity, dy, scale) = app.model_picker.popover_motion();
        let popover = model_picker_popover(
            catalog,
            sel.as_ref(),
            sky,
            tokens,
            &app.model_picker,
            None,
            reduced_motion,
            |s: &mut DesktopApp| &mut s.model_picker,
            dispatch::handle_model_picker,
        )
        .origin(1.0, 1.0)
        .scale(scale)
        .opacity(opacity);
        if app.model_picker.open {
            let backdrop = el()
                .key("model-picker-backdrop")
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .on_press(|s: &mut DesktopApp| {
                    s.model_picker.set_open(false, s.reduced_motion.get());
                });
            root = root.child(backdrop);
        }
        let width = crate::theme::MODEL_PICKER_WIDTH;
        let (left, bottom) = if let Some(trig) = app.composer.model_trigger_rect {
            let l = (trig[0] + trig[2] - width).clamp(8.0, (win_size.0 - width - 8.0).max(8.0));
            let b = (win_size.1 - trig[1] + 8.0).max(8.0);
            (l, b)
        } else {
            let main_w = (app.stage_width() - panel_space).max(400.0);
            let composer_w = (main_w - 48.0).min(crate::theme::CONVERSATION_MAX_WIDTH);
            let right = ((main_w - composer_w) * 0.5 + 14.0).max(8.0);
            let b = if is_empty_task {
                (win_size.1 * 0.42).max(112.0)
            } else {
                106.0
            };
            ((win_size.0 - panel_space - right - width).max(8.0), b)
        };
        root = root.child(
            el().key("model-picker-anchor")
                .w(width)
                .pin(Some(left), None, None, Some((bottom - dy).max(0.0)))
                .child(popover),
        );
    }

    if let Some(toolbar) = selection_toolbar_view(
        tokens,
        &app.annotations,
        win_size,
        &selection_rects,
        dispatch::handle_annotations,
        |s: &mut DesktopApp| &mut s.annotations.comment,
    ) {
        root = root.child(toolbar);
    }

    if let Some(ctx_menu) = sidebar_context_menu(tokens, &app.sidebar, win_size, dispatch::handle_sidebar) {
        root = root.child(ctx_menu);
    }
    if let Some(h_menu) = header_actions_menu(
        &app.store,
        tokens,
        &app.header,
        (win_size.0 - panel_space, win_size.1),
        dispatch::handle_header,
    ) {
        root = root.child(h_menu);
    }

    if let Some(lightbox) =
        diagram_viewer_view(&theme, &app.diagram_viewer, win_size, dispatch::handle_diagram)
    {
        root = root.child(lightbox);
    }

    // Rune suppresses backdrop blur when Windows transparency effects are off.
    let workspace_layer = if app.store.ui.settings_modal_open {
        root.blur(8.0)
    } else {
        root
    };
    let mut root = el().key("root").w_full().h_full().fill(tokens.sidebar).child(workspace_layer);
    if app.store.ui.settings_modal_open {
        let modal = settings_modal_view(
            &app.store,
            &theme,
            &app.settings,
            win_size,
            dispatch::handle_settings,
            |s: &mut DesktopApp| &mut s.settings,
        );
        root = root.child(modal);
    }

    if let Some(lb) = app.image_lightbox.as_ref() {
        root = root.child(image_lightbox_view(lb, app.dialog_enter.progress(), win_size, tokens));
    }

    if let Some(dlg) = app.rename_dialog.as_ref() {
        root = root.child(rename_session_dialog(dlg, app.dialog_enter.progress(), win_size, tokens));
    }
    if let Some(dlg) = app.delete_dialog.as_ref() {
        let msg = format!("删除“{}”？已保存的任务记录将一并删除。", dlg.title);
        root = root.child(confirm_dialog_view(
            "删除任务",
            &msg,
            "删除",
            true,
            dlg.pending,
            dlg.error.as_deref(),
            app.dialog_enter.progress(),
            win_size,
            tokens,
            |s: &mut DesktopApp| s.delete_dialog = None,
            dispatch::submit_delete_session,
        ));
    }
    if let Some(dlg) = app.remove_workspace_dialog.as_ref() {
        let msg = format!(
            "从列表中移除项目“{}”？磁盘文件不会被删除。",
            crate::state::copy::workspace_name(&dlg.workspace)
        );
        root = root.child(confirm_dialog_view(
            "移除项目",
            &msg,
            "移除",
            true,
            dlg.pending,
            dlg.error.as_deref(),
            app.dialog_enter.progress(),
            win_size,
            tokens,
            |s: &mut DesktopApp| s.remove_workspace_dialog = None,
            dispatch::submit_remove_workspace,
        ));
    }

    for overlay in status_banner_and_toasts(app, tokens) {
        root = root.child(overlay);
    }

    root
}
