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
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    fn val(b: u8) -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some(u32::from(b - b'A')),
            b'a'..=b'z' => Some(u32::from(b - b'a' + 26)),
            b'0'..=b'9' => Some(u32::from(b - b'0' + 52)),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !clean.len().is_multiple_of(4) {
        return Err("Base64 长度无效".to_owned());
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.as_chunks::<4>().0 {
        let a = val(chunk[0]).ok_or_else(|| "Base64 字符无效".to_owned())?;
        let b = val(chunk[1]).ok_or_else(|| "Base64 字符无效".to_owned())?;
        let p2 = chunk[2] == b'=';
        let p3 = chunk[3] == b'=';
        let c = if p2 {
            0
        } else {
            val(chunk[2]).ok_or_else(|| "Base64 字符无效".to_owned())?
        };
        let d = if p3 {
            0
        } else {
            val(chunk[3]).ok_or_else(|| "Base64 字符无效".to_owned())?
        };
        let triple = (a << 18) | (b << 12) | (c << 6) | d;
        out.push(((triple >> 16) & 0xff) as u8);
        if !p2 {
            out.push(((triple >> 8) & 0xff) as u8);
        }
        if !p3 {
            out.push((triple & 0xff) as u8);
        }
    }
    Ok(out)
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
