use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

const MAX_SKILL_BODY_BYTES: usize = 50 * 1024;
const MAX_SKILL_FILE_READ_BYTES: usize = 128 * 1024;
const MAX_CATALOG_DESCRIPTION_CHARS: usize = 120;
const MIN_CATALOG_TOKENS_CAP: u64 = 512;
const MAX_CATALOG_TOKENS_CAP: u64 = 2000;

pub fn skill_catalog_budget_tokens(context_window: Option<u64>) -> u64 {
    context_window.map_or(MAX_CATALOG_TOKENS_CAP, |window| {
        (window / 100).clamp(MIN_CATALOG_TOKENS_CAP, MAX_CATALOG_TOKENS_CAP)
    })
}

pub fn parse_injected_skill_meta(text: &str) -> Option<(&str, Option<&str>)> {
    let rest = text.trim_start().strip_prefix("<skill>\n")?;
    let mut lines = rest.lines();
    let name = lines.next()?.trim_end_matches('\r').strip_prefix("Name: ")?.trim();
    if name.is_empty() {
        return None;
    }
    let path = lines
        .next()
        .and_then(|line| line.trim_end_matches('\r').strip_prefix("Path: "))
        .map(str::trim)
        .filter(|value| !value.is_empty());
    Some((name, path))
}

pub fn parse_injected_skill_name(text: &str) -> Option<&str> {
    parse_injected_skill_meta(text).map(|(name, _)| name)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    pub user_invocable: bool,
    pub disable_model_invocation: bool,
}

impl Skill {
    pub fn load_instructions(&self) -> Result<String, String> {
        let display_path = crate::display_path(&self.path);
        let directory = self
            .path
            .parent()
            .ok_or_else(|| format!("无法加载技能 /{}（{display_path}）：缺少父目录", self.name))?;
        let file = fs::File::open(&self.path)
            .map_err(|error| format!("无法加载技能 /{}（{display_path}）：{error}", self.name))?;
        let (raw, read_capped) = read_skill_file_prefix(file)
            .map_err(|error| format!("无法加载技能 /{}（{display_path}）：{error}", self.name))?;
        let body = strip_frontmatter(&raw);
        let (body_slice, body_capped) = truncate_utf8_bytes(body, MAX_SKILL_BODY_BYTES);
        let mut content = body_slice.replace("</skill>", "<\\/skill>");
        if read_capped || body_capped {
            let _ = write!(
                content,
                "\n\n[Skill instructions truncated at {}KB; use read on {display_path} with offset/limit if remaining sections are needed.]",
                MAX_SKILL_BODY_BYTES / 1024
            );
        }
        Ok(format!(
            "<skill>\nName: {}\nPath: {display_path}\nBase directory: {}\nFull skill instructions loaded below. Resolve relative resources from the base directory using absolute tool paths.\n\n{content}\n</skill>",
            self.name,
            crate::display_path(directory),
        ))
    }
}

fn read_skill_file_prefix(file: fs::File) -> Result<(String, bool), String> {
    let mut raw_bytes = Vec::new();
    file.take((MAX_SKILL_FILE_READ_BYTES + 1) as u64)
        .read_to_end(&mut raw_bytes)
        .map_err(|error| error.to_string())?;
    let read_capped = raw_bytes.len() > MAX_SKILL_FILE_READ_BYTES;
    if read_capped {
        raw_bytes.truncate(MAX_SKILL_FILE_READ_BYTES);
    }
    let raw = decode_utf8_prefix(raw_bytes, read_capped).map_err(|error| error.to_string())?;
    Ok((raw, read_capped))
}

/// Reads only enough chunks (starting at 4 KiB) to parse YAML frontmatter during discovery,
/// avoiding loading up to 128 KiB of skill body prose for every discovered skill.
fn read_skill_frontmatter_prefix(mut file: fs::File) -> Result<String, String> {
    const CHUNK_BYTES: usize = 4096;
    let mut raw_bytes = Vec::with_capacity(CHUNK_BYTES);
    let mut chunk = [0u8; CHUNK_BYTES];
    let mut read_capped = false;
    loop {
        let remaining = (MAX_SKILL_FILE_READ_BYTES + 1).saturating_sub(raw_bytes.len());
        if remaining == 0 {
            read_capped = true;
            break;
        }
        let to_read = remaining.min(CHUNK_BYTES);
        let n = file.read(&mut chunk[..to_read]).map_err(|error| error.to_string())?;
        if n == 0 {
            break;
        }
        raw_bytes.extend_from_slice(&chunk[..n]);
        if raw_bytes.len() > MAX_SKILL_FILE_READ_BYTES {
            raw_bytes.truncate(MAX_SKILL_FILE_READ_BYTES);
            read_capped = true;
            break;
        }
        // Check if we already have either a complete frontmatter block or a non-frontmatter start.
        let valid_end = match std::str::from_utf8(&raw_bytes) {
            Ok(_) => raw_bytes.len(),
            Err(error) if error.error_len().is_none() => error.valid_up_to(),
            Err(error) => return Err(error.to_string()),
        };
        if let Ok(prefix) = std::str::from_utf8(&raw_bytes[..valid_end]) {
            match parse_frontmatter(prefix) {
                Frontmatter::Parsed { .. } => return Ok(prefix.to_owned()),
                Frontmatter::Missing if prefix.contains('\n') => return Ok(prefix.to_owned()),
                Frontmatter::Missing | Frontmatter::Unclosed => {}
            }
        }
    }
    decode_utf8_prefix(raw_bytes, read_capped).map_err(|error| error.to_string())
}

fn decode_utf8_prefix(mut bytes: Vec<u8>, truncated: bool) -> Result<String, std::str::Utf8Error> {
    match String::from_utf8(bytes) {
        Ok(text) => Ok(text),
        Err(error) => {
            let utf8_err = error.utf8_error();
            if truncated && utf8_err.error_len().is_none() {
                bytes = error.into_bytes();
                bytes.truncate(utf8_err.valid_up_to());
                String::from_utf8(bytes).map_err(|e| e.utf8_error())
            } else {
                Err(utf8_err)
            }
        }
    }
}

enum Frontmatter<'a> {
    Missing,
    Unclosed,
    Parsed { yaml: &'a str, body: &'a str },
}

fn parse_frontmatter(raw: &str) -> Frontmatter<'_> {
    let stripped = crate::strip_utf8_bom(raw);
    let mut lines = stripped.split_inclusive('\n');
    let Some(first_line) = lines.next() else {
        return Frontmatter::Missing;
    };
    if first_line.trim_end_matches(['\r', '\n']).trim() != "---" {
        return Frontmatter::Missing;
    }
    let yaml_start = first_line.len();
    let mut offset = yaml_start;
    for line in lines {
        let line_start = offset;
        offset += line.len();
        if line.trim_end_matches(['\r', '\n']).trim_end() == "---" {
            let yaml = &stripped[yaml_start..line_start];
            let body = stripped[offset..].trim_start_matches(['\r', '\n']);
            return Frontmatter::Parsed { yaml, body };
        }
    }
    Frontmatter::Unclosed
}

fn strip_frontmatter(raw: &str) -> &str {
    match parse_frontmatter(raw) {
        Frontmatter::Parsed { body, .. } => body,
        Frontmatter::Missing | Frontmatter::Unclosed => crate::strip_utf8_bom(raw),
    }
}

fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> (&str, bool) {
    if text.len() <= max_bytes {
        return (text, false);
    }
    let mut end = 0usize;
    let mut last_newline = None;
    for (idx, ch) in text.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
        if ch == '\n' {
            last_newline = Some(idx);
        }
    }
    let cut = match last_newline {
        Some(nl) if nl >= max_bytes.saturating_mul(3) / 4 => nl,
        _ => end,
    };
    (&text[..cut], true)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillCatalog {
    pub skills: Vec<Skill>,
    pub diagnostics: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Metadata {
    name: String,
    description: String,
    #[serde(default = "enabled")]
    user_invocable: bool,
    #[serde(default)]
    disable_model_invocation: bool,
}
fn enabled() -> bool {
    true
}

fn discover_skill(path: &Path, file: fs::File) -> Result<Skill, String> {
    let raw = read_skill_frontmatter_prefix(file)
        .map_err(|error| format!("{}: {error}", crate::display_path(path)))?;
    let yaml = match parse_frontmatter(&raw) {
        Frontmatter::Parsed { yaml, .. } => yaml,
        Frontmatter::Missing => {
            return Err(format!("{}: missing YAML frontmatter", crate::display_path(path)));
        }
        Frontmatter::Unclosed => {
            return Err(format!("{}: unclosed YAML frontmatter", crate::display_path(path)));
        }
    };
    let meta: Metadata =
        serde_saphyr::from_str(yaml).map_err(|e| format!("{}: {e}", crate::display_path(path)))?;
    if meta.name.is_empty()
        || meta.name.chars().any(|c| c.is_whitespace() || matches!(c, '/' | '\\' | '<' | '>'))
        || meta.description.trim().is_empty()
    {
        return Err(format!(
            "{}: name must be a single command name and description must be nonempty",
            crate::display_path(path)
        ));
    }
    Ok(Skill {
        name: meta.name,
        description: meta.description,
        path: path.to_path_buf(),
        user_invocable: meta.user_invocable,
        disable_model_invocation: meta.disable_model_invocation,
    })
}

impl SkillCatalog {
    pub fn discover(cwd: &Path, home: &Path) -> Self {
        let mut extra_diagnostics = Vec::new();
        let canonical = match crate::canonicalize_workspace(cwd) {
            Ok(canonical) => Some(canonical),
            Err(error) => {
                extra_diagnostics.push(error);
                None
            }
        };
        let effective_cwd = canonical.as_deref().unwrap_or(cwd);
        let root = match crate::workspace::project_root(effective_cwd) {
            Ok(root) => root,
            Err(error) => {
                extra_diagnostics.push(error);
                effective_cwd.to_path_buf()
            }
        };
        let mut roots = vec![
            root.join(crate::identity::DATA_DIR_NAME).join("skills"),
            root.join(".agents").join("skills"),
            home.join("skills"),
        ];
        #[expect(
            clippy::disallowed_methods,
            reason = "user-level ~/.agents/skills discovery intentionally checks the OS home directory"
        )]
        if let Some(os_home) = std::env::home_dir()
            && crate::WorkspaceKey::from_path(home)
                == crate::WorkspaceKey::from_path(&os_home.join(crate::identity::DATA_DIR_NAME))
        {
            roots.push(os_home.join(".agents").join("skills"));
        }
        let mut seen = std::collections::HashSet::new();
        roots.retain(|root| {
            let key = std::fs::canonicalize(root)
                .map_or_else(|_| crate::workspace_key(root), |path| crate::workspace_key(&path));
            seen.insert(key)
        });
        let mut catalog = Self::from_roots(&roots);
        catalog.diagnostics.extend(extra_diagnostics);
        catalog
    }

    fn from_roots(roots: &[PathBuf]) -> Self {
        let mut found = BTreeMap::new();
        let mut diagnostics = Vec::new();
        for root in roots {
            let entries = match fs::read_dir(root) {
                Ok(entries) => entries,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    diagnostics.push(format!("{}: {e}", crate::display_path(root)));
                    continue;
                }
            };
            let mut paths = Vec::new();
            for entry in entries {
                match entry {
                    Ok(entry) => {
                        let path = entry.path();
                        let is_dir = match entry.file_type() {
                            Ok(ft) if ft.is_dir() => Ok(true),
                            Ok(ft) if ft.is_symlink() => path.metadata().map(|m| m.is_dir()),
                            Ok(_) => Ok(false),
                            Err(_) => path.metadata().map(|m| m.is_dir()),
                        };
                        match is_dir {
                            Ok(true) => paths.push(path.join("SKILL.md")),
                            Ok(false) => {}
                            Err(e) => diagnostics.push(format!("{}: {e}", crate::display_path(&path))),
                        }
                    }
                    Err(e) => diagnostics.push(format!("{}: {e}", crate::display_path(root))),
                }
            }
            paths.sort();
            for path in paths {
                let file = match fs::File::open(&path) {
                    Ok(file) => file,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(error) => {
                        diagnostics.push(format!("{}: {error}", crate::display_path(&path)));
                        continue;
                    }
                };
                match discover_skill(&path, file) {
                    Ok(skill) => {
                        found.entry(skill.name.clone()).or_insert(skill);
                    }
                    Err(error) => diagnostics.push(error),
                }
            }
        }
        Self {
            skills: found.into_values().collect(),
            diagnostics,
        }
    }

    pub fn model_skills(&self) -> impl Iterator<Item = &Skill> {
        self.skills.iter().filter(|skill| !skill.disable_model_invocation)
    }

    pub fn prompt_with_budget(&self, budget_tokens: u64) -> String {
        let skills: Vec<&Skill> = self.model_skills().collect();
        if skills.is_empty() {
            return String::new();
        }
        let normalized: Vec<(&str, String)> = skills
            .iter()
            .map(|skill| (skill.name.as_str(), normalize_catalog_description(&skill.description)))
            .collect();
        for desc_cap in [MAX_CATALOG_DESCRIPTION_CHARS, 100, 60] {
            let rendered = render_skill_catalog(&normalized, desc_cap);
            if crate::estimate_tokens_of(&rendered) <= budget_tokens {
                return rendered;
            }
        }
        render_skill_catalog(&normalized, 0)
    }
}

fn normalize_catalog_description(description: &str) -> String {
    let mut out = String::with_capacity(description.len());
    for word in description.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    if out.contains("</available_skills>") {
        out.replace("</available_skills>", "<\\/available_skills>")
    } else {
        out
    }
}

fn push_truncated_chars(out: &mut String, text: &str, max_chars: usize) {
    let mut chars = text.char_indices();
    if let Some((cut, _)) = chars.nth(max_chars) {
        out.push_str(&text[..cut]);
        out.push('…');
    } else {
        out.push_str(text);
    }
}

fn render_skill_catalog(entries: &[(&str, String)], desc_cap: usize) -> String {
    let mut out = String::with_capacity(224 + entries.len() * (desc_cap.min(64) + 24));
    out.push_str(
        "<available_skills>\n\
         Available skills (metadata only). Call the skill tool with a skill's exact name to load its full instructions.",
    );
    for (name, description) in entries {
        out.push_str("\n- ");
        out.push_str(name);
        if desc_cap > 0 && !description.is_empty() {
            out.push_str(": ");
            push_truncated_chars(&mut out, description, desc_cap);
        }
    }
    out.push_str("\n</available_skills>");
    out
}
