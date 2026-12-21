#[cfg(test)]
mod tests;

use std::fs::File;
use std::io::Read as _;
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use protocol::ImageUpload;

const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;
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
