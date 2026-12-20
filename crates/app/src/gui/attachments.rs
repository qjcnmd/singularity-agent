use std::collections::VecDeque;
use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use protocol::ImageUpload;
use tauri::{State, WebviewWindow};

const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;
pub(super) const MAX_ALLOWED_ATTACHMENTS: usize = 128;

#[derive(Default)]
pub(super) struct AttachmentPaths(Mutex<VecDeque<PathBuf>>);

impl AttachmentPaths {
    pub(super) fn allow(&self, paths: &[PathBuf]) {
        let mut current = self.0.lock().expect("attachment paths lock poisoned");
        for path in paths {
            if let Some(pos) = current.iter().position(|existing| existing == path) {
                current.remove(pos);
            }
            if current.len() >= MAX_ALLOWED_ATTACHMENTS {
                current.pop_front();
            }
            current.push_back(path.clone());
        }
    }

    pub(super) fn take(&self, path: &Path) -> bool {
        let mut current = self.0.lock().expect("attachment paths lock poisoned");
        if let Some(pos) = current.iter().position(|existing| existing == path) {
            current.remove(pos);
            true
        } else {
            false
        }
    }
}

#[tauri::command]
pub(super) async fn desktop_pick_directory(window: WebviewWindow) -> Option<String> {
    rfd::AsyncFileDialog::new()
        .set_parent(&window)
        .set_title("选择工作区文件夹")
        .pick_folder()
        .await
        .map(|file| file.path().to_string_lossy().into_owned())
}

#[tauri::command]
pub(super) async fn desktop_pick_files(
    window: WebviewWindow,
    paths: State<'_, AttachmentPaths>,
) -> Result<Vec<PathBuf>, String> {
    let picked = rfd::AsyncFileDialog::new().set_parent(&window).pick_files().await;
    let picked: Vec<_> = picked.into_iter().flatten().map(|file| file.path().to_path_buf()).collect();
    if !picked.is_empty() {
        paths.allow(&picked);
    }
    Ok(picked)
}

#[tauri::command]
pub(super) async fn desktop_read_attachment(
    paths: State<'_, AttachmentPaths>,
    path: PathBuf,
) -> Result<Option<ImageUpload>, String> {
    if !paths.take(&path) {
        return Err("请从系统选择或拖入附件。".into());
    }
    tauri::async_runtime::spawn_blocking(move || read_image(&path))
        .await
        .map_err(|error| error.to_string())?
}

pub(crate) fn read_image(path: &Path) -> Result<Option<ImageUpload>, String> {
    let Some(extension) = path.extension().and_then(std::ffi::OsStr::to_str) else {
        return Ok(None);
    };
    let Some(mime) = agent::image_mime_for_extension(extension) else {
        return Ok(None);
    };
    let file = File::open(path).map_err(|error| error.to_string())?;
    let meta = file.metadata().map_err(|error| error.to_string())?;
    if !meta.is_file() {
        return Ok(None);
    }
    let cap = usize::try_from(meta.len().min(MAX_IMAGE_BYTES)).unwrap_or(0).saturating_add(1);
    let mut bytes = Vec::with_capacity(cap);
    file.take(MAX_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return Err("图片文件大小超过 20 MB 上限。".into());
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    Ok(Some(ImageUpload {
        name,
        data_url: format!("data:{mime};base64,{}", STANDARD.encode(bytes)),
    }))
}
