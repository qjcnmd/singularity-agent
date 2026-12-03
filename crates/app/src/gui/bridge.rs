use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use protocol::{DirectoryPickResult, RpcError, RpcRequest, RpcResponse, StreamEnvelope, StreamEvent};
use serde_json::{
    Value,
    value::{RawValue, to_raw_value},
};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow, ipc::Channel};
use tokio::sync::{RwLock, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::{MAIN, TRAY, WindowTheme, show};
use crate::desktop::{AppServer, rpc};

pub(super) struct Bridge {
    server: Arc<AppServer>,
    stream: Mutex<Option<(u64, Channel<StreamEnvelope>)>>,
    pub(super) shown: AtomicBool,
    debug: bool,
    reloading: AtomicBool,
    quitting: AtomicBool,
    stopped: AtomicBool,
    flush_counter: AtomicU32,
    flush_reply: Mutex<Option<(u32, oneshot::Sender<()>)>>,
    requests: RwLock<()>,
    shutdown: CancellationToken,
}

impl Bridge {
    pub(super) fn new(server: Arc<AppServer>, debug: bool) -> Self {
        Self {
            server,
            stream: Mutex::default(),
            shown: AtomicBool::new(false),
            debug,
            reloading: AtomicBool::new(false),
            quitting: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            flush_counter: AtomicU32::new(0),
            flush_reply: Mutex::default(),
            requests: RwLock::default(),
            shutdown: CancellationToken::new(),
        }
    }

    pub(super) async fn forward(&self, mut events: mpsc::Receiver<StreamEnvelope>) {
        while let Some(frame) = events.recv().await {
            let target = {
                let guard = self.stream.lock().expect("stream channel lock poisoned");
                guard
                    .as_ref()
                    .filter(|(revision, _)| frame.revision > *revision)
                    .map(|(_, channel)| channel.clone())
            };
            if let Some(channel) = target
                && let Err(error) = channel.send(frame)
            {
                tracing::debug!(%error, "desktop stream delivery failed");
            }
        }
    }

    pub(super) fn disconnect(&self) {
        self.stream.lock().expect("stream channel lock poisoned").take();
    }

    async fn flush(&self, window: &WebviewWindow) {
        let id = self.flush_counter.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        *self.flush_reply.lock().expect("flush acknowledgement lock poisoned") = Some((id, sender));
        if window.emit_to(MAIN, "desktop-flush-persistence", id).is_ok() {
            let _ = tokio::time::timeout(Duration::from_millis(1500), receiver).await;
        }
        self.flush_reply.lock().expect("flush acknowledgement lock poisoned").take();
    }
}

#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "tauri::command extractors are passed by value"
)]
pub(super) fn desktop_connect(state: State<'_, Bridge>, channel: Channel<StreamEnvelope>) -> StreamEnvelope {
    let mut stream = state.stream.lock().expect("stream channel lock poisoned");
    let revision = state.server.revision();
    *stream = Some((revision, channel));
    StreamEnvelope { revision, event: StreamEvent::Ready }
}

#[tauri::command]
pub(super) async fn desktop_rpc(
    state: State<'_, Bridge>,
    window: WebviewWindow,
    request: Value,
) -> Result<RpcResponse<Box<RawValue>>, String> {
    let request = match serde_json::from_value(request) {
        Ok(request) => request,
        Err(error) => return Ok(RpcResponse::Error { error: RpcError::new(error) }),
    };
    if state.shutdown.is_cancelled() {
        return Err("工作台正在退出。".into());
    }
    let response = if matches!(request, RpcRequest::DirectoryPick(_)) {
        let path = rfd::AsyncFileDialog::new()
            .set_parent(&window)
            .set_title("选择工作区文件夹")
            .pick_folder()
            .await
            .map(|file| file.path().to_string_lossy().into_owned());
        to_raw_value(&DirectoryPickResult { path }).map_err(RpcError::new)
    } else {
        let _accepted = state.requests.read().await;
        if state.shutdown.is_cancelled() {
            return Err("工作台正在退出。".into());
        }
        rpc::handle(&state.server, request, &state.shutdown).await
    };
    Ok(match response {
        Ok(result) => RpcResponse::Success { result },
        Err(error) => RpcResponse::Error { error },
    })
}

#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "tauri::command extractors are passed by value"
)]
pub(super) fn desktop_set_theme(window: WebviewWindow, theme: WindowTheme) -> Result<(), String> {
    window.set_theme(Some(theme.native())).map_err(|error| error.to_string())?;
    window.set_background_color(Some(theme.background())).map_err(|error| error.to_string())
}

#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "tauri::command extractors are passed by value"
)]
pub(super) fn desktop_show(window: WebviewWindow, state: State<'_, Bridge>) -> Result<(), String> {
    if state.shown.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    show(&window).map_err(|error| error.to_string())
}

#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "tauri::command extractors are passed by value"
)]
pub(super) fn desktop_flushed(state: State<'_, Bridge>, id: u32) {
    let mut reply = state.flush_reply.lock().expect("flush acknowledgement lock poisoned");
    if reply.as_ref().is_some_and(|(pending, _)| *pending == id)
        && let Some((_, sender)) = reply.take()
    {
        let _ = sender.send(());
    }
}

#[tauri::command]
pub(super) async fn desktop_reload(window: WebviewWindow) -> Result<(), String> {
    reload(&window).await.map_err(|error| error.to_string())
}

pub(super) async fn reload(window: &WebviewWindow) -> tauri::Result<()> {
    let state = window.state::<Bridge>();
    if state.quitting.load(Ordering::Acquire) || state.reloading.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    state.flush(window).await;
    let result = if state.quitting.load(Ordering::Acquire) {
        Ok(())
    } else {
        window.reload()
    };
    state.reloading.store(false, Ordering::Release);
    result
}

#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "tauri::command extractors are passed by value"
)]
pub(super) fn desktop_quit(app: AppHandle, state: State<'_, Bridge>) -> Result<(), String> {
    if !state.debug {
        return Err("该命令仅在启用 CDP 时可用。".into());
    }
    quit(&app);
    Ok(())
}

pub(super) fn quit(app: &AppHandle) {
    if app.state::<Bridge>().quitting.swap(true, Ordering::AcqRel) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<Bridge>();
        if let Some(window) = app.get_webview_window(MAIN) {
            // A concurrent reload owns the flush reply until it finishes.
            if !state.reloading.load(Ordering::Acquire) {
                state.flush(&window).await;
            } else {
                while state.reloading.load(Ordering::Acquire) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        }
        state.shutdown.cancel();
        let _requests = state.requests.write().await;
        state.server.shutdown().await;
        state.stopped.store(true, Ordering::Release);
        tracing::info!("desktop stopped");
        let app_exit = app.clone();
        if app
            .run_on_main_thread(move || {
                let _ = app_exit.remove_tray_by_id(TRAY);
                if let Some(window) = app_exit.get_webview_window(MAIN) {
                    let _ = window.destroy();
                }
                app_exit.exit(0);
            })
            .is_err()
        {
            app.exit(0);
        }
    });
}

pub(super) fn is_stopped(app: &AppHandle) -> bool {
    app.state::<Bridge>().stopped.load(Ordering::Acquire)
}
