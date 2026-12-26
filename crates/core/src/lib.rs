mod config_epoch;
pub mod http;
pub mod identity;
mod project_instructions;
#[cfg(test)]
mod property_tests;
pub mod skills;
mod user_home;
mod workspace;

pub use config_epoch::ConfigEpoch;
pub use project_instructions::{
    InstructionFile, PROJECT_INSTRUCTIONS_FILE_NAME, load_agent_instructions,
    load_agent_instructions_selected,
};
pub use user_home::resolve_home;
pub use workspace::{WorkspaceKey, canonicalize_workspace, workspace_key};

pub(crate) const PROJECT_ROOT_MARKER: &str = ".git";

pub fn strip_utf8_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

pub fn strip_utf8_bom_bytes(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)
}

const ASCII_TOKEN_SIXTHS: u64 = 2;
const NON_ASCII_TOKEN_SIXTHS: u64 = 9;
const TOKEN_SIXTHS_DENOM: u64 = 6;

pub fn estimate_tokens_of(text: &str) -> u64 {
    token_sixths(text.as_bytes()).div_ceil(TOKEN_SIXTHS_DENOM)
}

pub fn estimate_json_tokens<T: serde::Serialize + ?Sized>(value: &T) -> u64 {
    struct Sixths(u64);
    impl std::io::Write for Sixths {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += token_sixths(bytes);
            Ok(bytes.len())
        }
        fn write_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
            self.0 += token_sixths(bytes);
            Ok(())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut sixths = Sixths(0);
    serde_json::to_writer(&mut sixths, value).expect("token estimation values serialize");
    sixths.0.div_ceil(TOKEN_SIXTHS_DENOM)
}

pub fn take_prefix_for_tokens(text: &str, max_tokens: u64) -> &str {
    let limit = max_tokens.saturating_mul(TOKEN_SIXTHS_DENOM);
    if text.is_ascii() {
        let cut = usize::try_from(limit / ASCII_TOKEN_SIXTHS).unwrap_or(usize::MAX).min(text.len());
        return &text[..cut];
    }
    let (mut sixths, mut end) = (0u64, 0usize);
    for (idx, ch) in text.char_indices() {
        let cost = if ch.is_ascii() {
            ASCII_TOKEN_SIXTHS
        } else {
            NON_ASCII_TOKEN_SIXTHS
        };
        if sixths.saturating_add(cost) > limit {
            break;
        }
        sixths += cost;
        end = idx + ch.len_utf8();
    }
    &text[..end]
}

pub fn take_suffix_for_tokens(text: &str, max_tokens: u64) -> &str {
    let limit = max_tokens.saturating_mul(TOKEN_SIXTHS_DENOM);
    if text.is_ascii() {
        let take = usize::try_from(limit / ASCII_TOKEN_SIXTHS).unwrap_or(usize::MAX).min(text.len());
        return &text[text.len() - take..];
    }
    let (mut sixths, mut start) = (0u64, text.len());
    for (idx, ch) in text.char_indices().rev() {
        let cost = if ch.is_ascii() {
            ASCII_TOKEN_SIXTHS
        } else {
            NON_ASCII_TOKEN_SIXTHS
        };
        if sixths.saturating_add(cost) > limit {
            break;
        }
        sixths += cost;
        start = idx;
    }
    &text[start..]
}

fn token_sixths(bytes: &[u8]) -> u64 {
    if bytes.len() >= 16 && bytes.is_ascii() {
        return bytes.len() as u64 * ASCII_TOKEN_SIXTHS;
    }
    let (mut ascii, mut non_ascii) = (0u64, 0u64);
    let (chunks, remainder) = bytes.as_chunks::<128>();
    // Bounded u8 accumulators per 128-byte chunk let LLVM auto-vectorize byte classification.
    for chunk in chunks {
        let (mut a, mut n) = (0u8, 0u8);
        for &byte in chunk {
            a += u8::from(byte < 0x80);
            n += u8::from(byte >= 0xC0);
        }
        ascii += u64::from(a);
        non_ascii += u64::from(n);
    }
    for &byte in remainder {
        ascii += u64::from(byte < 0x80);
        non_ascii += u64::from(byte >= 0xC0);
    }
    ascii * ASCII_TOKEN_SIXTHS + non_ascii * NON_ASCII_TOKEN_SIXTHS
}

pub fn duration_millis(duration: std::time::Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

const ISO_FORMAT: &[time::format_description::FormatItem<'static>] =
    time::macros::format_description!("[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z");
const DATE_FORMAT: &[time::format_description::FormatItem<'static>] =
    time::macros::format_description!("[year]-[month]-[day]");

pub fn now_iso() -> String {
    time::OffsetDateTime::now_utc().format(ISO_FORMAT).expect("utc timestamp always formats")
}

pub fn today_utc() -> String {
    time::OffsetDateTime::now_utc().format(DATE_FORMAT).expect("utc date always formats")
}

pub fn iso_elapsed_secs(earlier: &str, later: &str) -> Option<i64> {
    let start = time::PrimitiveDateTime::parse(earlier, ISO_FORMAT).ok()?.assume_utc();
    let end = time::PrimitiveDateTime::parse(later, ISO_FORMAT).ok()?.assume_utc();
    Some((end - start).whole_seconds())
}

pub fn iso_to_system_time(timestamp: &str) -> Option<std::time::SystemTime> {
    let dt = time::PrimitiveDateTime::parse(timestamp, ISO_FORMAT).ok()?.assume_utc();
    Some(std::time::SystemTime::from(dt))
}

pub fn display_path(path: &std::path::Path) -> String {
    let raw = path.to_string_lossy();
    let text = if raw.contains('\\') {
        std::borrow::Cow::Owned(raw.replace('\\', "/"))
    } else {
        raw
    };
    if text.get(..8).is_some_and(|prefix| prefix.eq_ignore_ascii_case("//?/UNC/")) {
        format!("//{}", &text[8..])
    } else if let Some(rest) = text.strip_prefix("//?/") {
        rest.to_owned()
    } else {
        text.into_owned()
    }
}

pub fn write_json_atomic<T: serde::Serialize + ?Sized>(
    path: &std::path::Path,
    value: &T,
) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(std::io::Error::other)?;
    bytes.push(b'\n');
    write_bytes_atomic(path, &bytes)
}

pub fn write_bytes_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;

    let parent = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    #[cfg(unix)]
    let existing_permissions = std::fs::metadata(path).ok().map(|meta| meta.permissions());
    let temporary = parent.join(format!(".tmp-{}", uuid::Uuid::new_v4().simple()));
    let result = (|| -> std::io::Result<()> {
        let mut handle = std::fs::File::create_new(&temporary)?;
        #[cfg(unix)]
        if let Some(permissions) = existing_permissions {
            handle.set_permissions(permissions)?;
        }
        handle.write_all(bytes)?;
        handle.sync_all()?;
        Ok(())
    })()
    .and_then(|()| std::fs::rename(&temporary, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}
