#![cfg_attr(
    all(not(debug_assertions), not(feature = "tooling"), windows),
    windows_subsystem = "windows"
)]

use app_core::identity::APP_NAME;
use desktop::state::prefs::ThemeMode;
use desktop::ui::{
    DEFAULT_WIN_HEIGHT, DEFAULT_WIN_WIDTH, DesktopApp, MIN_WIN_HEIGHT, MIN_WIN_WIDTH, on_key, poll,
    root_view, setup,
};
use rune::{App, AppSpec, PrewarmEffects, Tx};

const SANS_STACK: &str = "Segoe UI Variable, Segoe UI, Noto Sans SC, Microsoft YaHei UI, sans-serif";
const MONO_STACK: &str = "Cascadia Mono, Cascadia Code, Consolas, Menlo, monospace";

#[cfg(any(debug_assertions, feature = "tooling"))]
fn init_app() -> DesktopApp {
    let mut app = DesktopApp::new();
    match std::env::var("SINGULARITY_SCENE").as_deref() {
        Ok("picker") => app.pending_scene_picker_open = true,
        Ok("settings") => app.pending_scene_settings_open = true,
        Ok("dark") => app.pending_scene_dark = Some(true),
        Ok("rail") => app.pending_scene_rail_open = Some(true),
        _ => {}
    }
    app
}

#[cfg(not(any(debug_assertions, feature = "tooling")))]
fn init_app() -> DesktopApp {
    DesktopApp::new()
}

fn on_close(app: &mut DesktopApp, _tx: &mut Tx) {
    app.shutdown();
}

fn on_quit(app: &mut DesktopApp, _tx: &mut Tx) {
    app.shutdown();
}

fn main() {
    desktop::state::init_local_utc_offset();
    #[cfg(windows)]
    rune::set_app_icon_resource(1);
    #[cfg(not(windows))]
    let _ = rune::set_app_icon(include_bytes!("../resources/icon.png"));

    App::new(AppSpec {
        min_size: Some((MIN_WIN_WIDTH, MIN_WIN_HEIGHT)),
        families: (SANS_STACK, MONO_STACK),
        scenes: &[
            ("idle", |_| {}),
            ("dark", |s: &mut DesktopApp| {
                s.pending_scene_dark = Some(true);
                s.store.prefs.theme = ThemeMode::Dark;
            }),
            ("picker", |s: &mut DesktopApp| {
                s.pending_scene_picker_open = true;
                s.model_picker.set_open(true);
                s.composer.model_picker_open = true;
            }),
            ("picker-dark", |s: &mut DesktopApp| {
                s.pending_scene_dark = Some(true);
                s.store.prefs.theme = ThemeMode::Dark;
                s.pending_scene_picker_open = true;
                s.model_picker.set_open(true);
                s.composer.model_picker_open = true;
            }),
            ("rail", |s: &mut DesktopApp| {
                s.pending_scene_rail_open = Some(true);
                s.store.prefs.background_open = true;
            }),
            ("settings", |s: &mut DesktopApp| {
                s.pending_scene_settings_open = true;
                s.store.settings_modal.open = true;
            }),
        ],
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        ..AppSpec::new(APP_NAME, (DEFAULT_WIN_WIDTH, DEFAULT_WIN_HEIGHT), init_app, root_view)
    })
    .prewarm_effects(PrewarmEffects::BACKDROP_BLUR | PrewarmEffects::ISOLATION)
    .on_close(on_close)
    .on_quit(on_quit)
    .run();
}
