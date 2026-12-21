use std::path::{Path, PathBuf};

use protocol::ImageUpload;

pub fn open_local_path(cwd: &str, path: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        app::open_local_path(cwd, path)
    }
    #[cfg(not(windows))]
    {
        let _ = (cwd, path);
        Err("当前平台不支持打开本地路径。".to_owned())
    }
}

pub fn reveal_local_path(cwd: &str, path: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        app::reveal_local_path(cwd, path)
    }
    #[cfg(not(windows))]
    {
        let _ = (cwd, path);
        Err("当前平台不支持在文件管理器中定位路径。".to_owned())
    }
}

pub fn read_attachment_image(path: &Path) -> Result<Option<ImageUpload>, String> {
    #[cfg(windows)]
    {
        app::read_attachment_image(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err("当前平台不支持读取本地附件图片。".to_owned())
    }
}

pub(super) fn pick_directory_blocking() -> Option<String> {
    #[cfg(windows)]
    {
        rfd::FileDialog::new()
            .set_title("选择工作区文件夹")
            .pick_folder()
            .map(|path| path.to_string_lossy().into_owned())
    }
    #[cfg(not(windows))]
    {
        None
    }
}

pub fn encode_base64(input: &[u8]) -> String {
    app::encode_base64(input)
}

pub fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    app::decode_base64(input)
}

pub fn decode_data_url(data_url: &str) -> Result<(String, Vec<u8>), String> {
    let rest = data_url.strip_prefix("data:").ok_or_else(|| "无效的 data URL".to_owned())?;
    let (mime, payload) = rest.split_once(";base64,").ok_or_else(|| "不支持非 base64 data URL".to_owned())?;
    if mime.is_empty() {
        return Err("无效的 data URL".to_owned());
    }
    let bytes = decode_base64(payload)?;
    Ok((mime.to_owned(), bytes))
}

pub fn decode_data_url_bytes(data_url: &str) -> Result<Vec<u8>, String> {
    decode_data_url(data_url).map(|(_, bytes)| bytes)
}

pub(super) fn pick_files_blocking() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        rfd::FileDialog::new().pick_files().unwrap_or_default()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}
