pub(crate) mod attachments;
mod bridge;
mod instance;
#[cfg(test)]
mod tests;

use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use app_core::identity::APP_NAME;
use interprocess::local_socket::traits::tokio::Listener as _;
use serde::Deserialize;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::webview::{NewWindowResponse, PageLoadEvent};
use tauri::window::Color;
use tauri::{
    DragDropEvent, Manager, RunEvent, Theme, WebviewEvent, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    WindowEvent,
};

use self::attachments::AttachmentPaths;
use self::bridge::Bridge;
use crate::{logging, startup};

const MAIN: &str = "main";
const TRAY: &str = "tray";
const CDP_ENV: &str = "SINGULARITY_CDP_PORT";
const E2E_BACKGROUND_ENV: &str = "SINGULARITY_E2E_BACKGROUND";
const BLOCKED_OPEN_EXTENSIONS: &[&str] = &[
    "exe",
    "com",
    "bat",
    "cmd",
    "ps1",
    "ps2",
    "psm1",
    "psd1",
    "vbs",
    "vbe",
    "js",
    "jse",
    "wsf",
    "wsh",
    "wsc",
    "sct",
    "msc",
    "msi",
    "msp",
    "msu",
    "appx",
    "msix",
    "lnk",
    "url",
    "scf",
    "chm",
    "jar",
    "iso",
    "vhd",
    "vhdx",
    "appref-ms",
    "settingcontent-ms",
    "library-ms",
    "search-ms",
    "scr",
    "hta",
    "reg",
    "pif",
    "cpl",
];

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum WindowTheme {
    Light,
    Dark,
}

impl WindowTheme {
    fn native(self) -> Theme {
        match self {
            Self::Light => Theme::Light,
            Self::Dark => Theme::Dark,
        }
    }

    fn background(self) -> Color {
        match self {
            Self::Light => Color(249, 249, 249, 255),
            Self::Dark => Color(17, 17, 19, 255),
        }
    }
}

/// Run the Windows workbench with an in-process application server.
#[expect(
    clippy::print_stderr,
    reason = "desktop fatal startup failure reports to stderr"
)]
pub fn run() {
    if let Err(error) = launch() {
        tracing::error!(%error, "desktop startup failed");
        eprintln!("{APP_NAME}: {error}");
        let _ = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title(format!("{APP_NAME} 启动失败"))
            .set_description(error.to_string())
            .show();
        std::process::exit(1);
    }
}

fn launch() -> Result<(), Box<dyn std::error::Error>> {
    let home = startup::data_directory()?;
    let Some((_lock, listener)) = tauri::async_runtime::block_on(instance::acquire(&home))? else {
        return Ok(());
    };
    logging::init(&home);
    tracing::info!(home = %home.display(), "desktop starting");
    let store = startup::open_store(&home)?;
    let is_dark = match store.read_prefs() {
        Ok(prefs) => {
            prefs.as_ref().and_then(|prefs| prefs.get("theme")).and_then(serde_json::Value::as_str)
                == Some("dark")
        }
        Err(error) => {
            tracing::warn!(%error, "failed to read startup theme");
            false
        }
    };
    let theme = if is_dark {
        WindowTheme::Dark
    } else {
        WindowTheme::Light
    };
    let cdp = std::env::var(CDP_ENV)
        .ok()
        .map(|value| {
            value
                .parse::<std::num::NonZeroU16>()
                .map_err(|_| format!("{CDP_ENV} must be a valid TCP port"))
        })
        .transpose()?;
    let background = std::env::var_os(E2E_BACKGROUND_ENV).is_some_and(|value| value == "1");
    let (server, events) = tauri::async_runtime::block_on(async { startup::start(&home, store, true) });
    let app = tauri::Builder::default()
        .manage(Bridge::new(server, cdp.is_some(), background))
        .manage(AttachmentPaths::default())
        .invoke_handler(tauri::generate_handler![
            bridge::desktop_connect,
            bridge::desktop_rpc,
            bridge::desktop_set_theme,
            bridge::desktop_flushed,
            bridge::desktop_reload,
            bridge::desktop_show,
            bridge::desktop_quit,
            desktop_open_path,
            desktop_reveal_path,
            attachments::desktop_pick_directory,
            attachments::desktop_pick_files,
            attachments::desktop_read_attachment,
        ])
        .on_page_load(|webview, payload| {
            if payload.event() == PageLoadEvent::Started {
                webview.state::<Bridge>().disconnect();
            }
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                if let Err(error) = window.hide() {
                    tracing::warn!(%error, "could not hide desktop window");
                }
            }
        })
        .on_webview_event(|webview, event| {
            if let WebviewEvent::DragDrop(DragDropEvent::Drop { paths, .. }) = event {
                webview.state::<AttachmentPaths>().allow(paths);
            }
        })
        .setup(move |app| {
            let mut builder = WebviewWindowBuilder::new(app, MAIN, WebviewUrl::App("index.html".into()))
                .title(APP_NAME)
                .inner_size(1440., 960.)
                .min_inner_size(720., 480.)
                .visible(false)
                .theme(Some(theme.native()))
                .background_color(theme.background())
                .data_directory(home.join("webview"))
                .use_https_scheme(true)
                .browser_accelerator_keys(false)
                .on_navigation(|url| {
                    url.scheme() == "https" && url.host_str() == Some("tauri.localhost")
                        && url.port().is_none() && url.query().is_none()
                        && matches!(url.path(), "/" | "/index.html")
                })
                .on_new_window(|url, _| {
                    if matches!(url.scheme(), "http" | "https")
                        && url.host_str() != Some("tauri.localhost")
                        && let Err(error) = open::that_detached(url.as_str())
                    {
                        tracing::warn!(%error, "could not open external link");
                    }
                    NewWindowResponse::Deny
                });
            if background {
                builder = builder.skip_taskbar(true).focused(false);
            }
            if let Some(port) = cdp {
                builder = builder.additional_browser_args(&format!(
                    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --remote-debugging-address=127.0.0.1 --remote-debugging-port={port}"
                ));
            }
            let window = builder.build()?;
            tray(app)?;
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move { handle.state::<Bridge>().forward(events).await });
            tauri::async_runtime::spawn(async move {
                loop {
                    match listener.accept().await {
                        Ok(_) if window.state::<Bridge>().shown.load(Ordering::Acquire) => {
                            if let Err(error) = show(&window) {
                                tracing::warn!(%error, "could not activate desktop window");
                            }
                        }
                        Ok(_) => {}
                        Err(error) => {
                            tracing::warn!(%error, "desktop activation listener stopped");
                            break;
                        }
                    }
                }
            });
            Ok(())
        })
        .build(tauri::generate_context!())?;
    app.run_return(|app, event| {
        if let RunEvent::ExitRequested { api, .. } = event
            && !app.state::<Bridge>().stopped.load(Ordering::Acquire)
        {
            api.prevent_exit();
            bridge::quit(app);
        }
    });
    Ok(())
}

fn show(window: &WebviewWindow) -> tauri::Result<()> {
    if window.state::<Bridge>().background {
        return Ok(());
    }
    window.unminimize()?;
    window.show()?;
    window.set_focus()
}

fn tray(app: &tauri::App) -> tauri::Result<()> {
    let show_item = MenuItem::with_id(app, "show", format!("打开 {APP_NAME}"), true, None::<&str>)?;
    let reload = MenuItem::with_id(app, "reload", "刷新工作台", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show_item, &reload, &quit])?;
    let mut tray = TrayIconBuilder::with_id(TRAY)
        .tooltip(APP_NAME)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "quit" => bridge::quit(app),
            "show" => activate(app),
            "reload" => {
                if let Some(window) = app.get_webview_window(MAIN) {
                    tauri::async_runtime::spawn(async move {
                        if let Err(error) = bridge::reload(&window).await {
                            tracing::warn!(%error, "could not reload desktop window");
                        }
                    });
                }
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                activate(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

fn activate(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN)
        && window.state::<Bridge>().shown.load(Ordering::Acquire)
        && let Err(error) = show(&window)
    {
        tracing::warn!(%error, "could not activate desktop window");
    }
}

fn resolve_existing_windows_path(cwd: &str, path: &str) -> Result<String, String> {
    let resolved = crate::desktop::file_view::resolve_safe_path(cwd, path)?;
    let canonical = std::fs::canonicalize(&resolved).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => format!("文件不存在：{}", app_core::display_path(&resolved)),
        _ => format!("{}: {error}", app_core::display_path(&resolved)),
    })?;
    crate::desktop::file_view::reject_unsafe_windows_path(&canonical)?;
    Ok(app_core::display_path(&canonical).replace('/', "\\"))
}

fn is_blocked_open_extension(ext: &str) -> bool {
    is_blocked_open_extension_with_pathext(ext, std::env::var_os("PATHEXT").as_deref())
}

fn is_blocked_open_extension_with_pathext(ext: &str, pathext: Option<&std::ffi::OsStr>) -> bool {
    let ext = ext.split(':').next().unwrap_or(ext);
    if BLOCKED_OPEN_EXTENSIONS.iter().any(|blocked| ext.eq_ignore_ascii_case(blocked)) {
        return true;
    }
    pathext.is_some_and(|pathext| {
        pathext.to_string_lossy().split(';').any(|entry| {
            let normalized = entry.trim().trim_start_matches('.');
            !normalized.is_empty() && ext.eq_ignore_ascii_case(normalized)
        })
    })
}

fn windows_explorer_path() -> PathBuf {
    std::env::var_os("SystemRoot").filter(|root| !root.is_empty()).map_or_else(
        || PathBuf::from(r"C:\Windows\explorer.exe"),
        |root| PathBuf::from(root).join("explorer.exe"),
    )
}

pub(crate) fn open_path_blocking(cwd: &str, path: &str) -> Result<(), String> {
    let target = resolve_existing_windows_path(cwd, path)?;
    let target_path = Path::new(&target);
    if !target_path.is_dir()
        && let Some(ext) = target_path.extension().and_then(std::ffi::OsStr::to_str)
        && is_blocked_open_extension(ext)
    {
        return Err(format!(
            "出于安全原因，禁止直接执行 .{ext} 文件；请改用内置文件预览或在资源管理器中定位：{target}"
        ));
    }
    open::that_detached(&target).map_err(|error| format!("无法打开 {target}：{error}"))
}

pub(crate) fn reveal_path_blocking(cwd: &str, path: &str) -> Result<(), String> {
    let target = resolve_existing_windows_path(cwd, path)?;
    if target.contains('"') {
        return Err(format!("路径包含不支持的引号：{target}"));
    }
    std::process::Command::new(windows_explorer_path())
        .raw_arg(format!("/select,\"{target}\""))
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("无法在资源管理器中定位 {target}：{error}"))
}

#[tauri::command]
async fn desktop_open_path(cwd: String, path: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || open_path_blocking(&cwd, &path))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn desktop_reveal_path(cwd: String, path: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || reveal_path_blocking(&cwd, &path))
        .await
        .map_err(|error| error.to_string())?
}
