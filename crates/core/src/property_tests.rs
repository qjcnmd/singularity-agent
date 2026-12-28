use std::fs;
use std::path::{Path, PathBuf};

use proptest::prelude::*;

use crate::skills::SkillCatalog;
use crate::{
    WorkspaceKey, estimate_tokens_of, take_prefix_for_tokens, take_suffix_for_tokens, workspace_key,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("singularity-core-prop-{tag}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_skill(dir: &Path, name: &str, description: &str) {
    let skill_dir = dir.join(name);
    fs::create_dir_all(&skill_dir).expect("create skill dir");
    fs::write(
        skill_dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {description}\n---\nBody for {name}\n"),
    )
    .expect("write SKILL.md");
}

fn mixed_text_strategy() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![
            Just('a'),
            Just('Z'),
            Just('0'),
            Just(' '),
            Just('\n'),
            Just('中'),
            Just('文'),
            Just('🚀'),
        ],
        0..96,
    )
    .prop_map(|chars| chars.into_iter().collect())
}

fn path_segments_strategy() -> impl Strategy<Value = Vec<String>> {
    prop::collection::vec("[a-zA-Z0-9_-]{1,8}", 1..6)
}

#[test]
fn skill_catalog_discover_isolates_temp_home_and_preserves_precedence() {
    let root = TempDir::new("skills-isolation");
    let ws = root.path().join("workspace");
    let home = root.path().join("isolated-home");
    fs::create_dir_all(ws.join(".git")).expect("create .git marker");
    fs::create_dir_all(&home).expect("create isolated home");

    let task = ws.join("task");
    fs::create_dir(&task).expect("create nested task");
    for (dir, rule) in [(&home, "global"), (&ws, "project"), (&task, "local")] {
        fs::write(dir.join("AGENTS.md"), rule).expect("write instructions");
    }
    let rules = crate::load_agent_instructions(&task, &home).expect("load nested instructions");
    assert_eq!(
        rules.iter().map(|rule| (rule.content.as_str(), rule.global)).collect::<Vec<_>>(),
        [("global", true), ("project", false), ("local", false)]
    );
    let nested_home = crate::load_agent_instructions_selected(&task, &ws, false, true)
        .expect("the global directory is excluded even when nested in the project");
    assert_eq!(nested_home, rules[2..]);

    // The first 4 KiB end in "---", but the metadata key continues on the same line.
    let header = "---\nname: home-only\ndescription: From isolated home\n#";
    let padding = "x".repeat(4096 - header.len() - "\n---".len());
    let home_only = home.join("skills/home-only");
    fs::create_dir_all(&home_only).expect("create home skill");
    fs::write(
        home_only.join("SKILL.md"),
        format!("{header}{padding}\n---extra: true\ndisable-model-invocation: true\n---\nBody </skill>"),
    )
    .expect("write home skill");
    write_skill(&home.join("skills"), "shared-skill", "Home copy");
    write_skill(&ws.join(".agents").join("skills"), "agents-only", "Project only");
    write_skill(&ws.join(".agents").join("skills"), "shared-skill", "Project agents copy");
    write_skill(&ws.join(crate::identity::DATA_DIR_NAME).join("skills"), "shared-skill", "Project primary");

    let catalog = SkillCatalog::discover(&task, &home);
    assert!(catalog.diagnostics.is_empty(), "unexpected diagnostics: {:?}", catalog.diagnostics);

    let canonical_ws = WorkspaceKey::from_path(&fs::canonicalize(&ws).expect("canonical ws"));
    let canonical_home = WorkspaceKey::from_path(&fs::canonicalize(&home).expect("canonical home"));
    let ws_prefix = workspace_key(&fs::canonicalize(&ws).expect("canonical ws"));
    let home_prefix = workspace_key(&fs::canonicalize(&home).expect("canonical home"));
    assert_ne!(canonical_ws, canonical_home);

    let names: Vec<&str> = catalog.skills.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["agents-only", "home-only", "shared-skill"]);
    let prompt = catalog.prompt_with_budget(2000);
    assert!(prompt.contains("agents-only") && !prompt.contains("home-only"));
    let body = catalog.skills[1].load_instructions().expect("load explicit home skill");
    assert!(body.ends_with("Body <\\/skill>\n</skill>"));
    assert!(!body.contains("disable-model-invocation"));

    let shared = catalog.skills.iter().find(|s| s.name == "shared-skill").expect("shared-skill");
    assert_eq!(shared.description, "Project primary");

    for skill in &catalog.skills {
        let canonical = fs::canonicalize(&skill.path).expect("canonical skill path");
        let key = workspace_key(&canonical);
        assert!(
            key.starts_with(&ws_prefix) || key.starts_with(&home_prefix),
            "skill leaked from outside isolated workspace/home: {}",
            skill.path.display()
        );
    }
}

#[test]
fn workspace_key_normalizes_verbatim_and_unc_paths() {
    #[cfg(windows)]
    {
        assert_eq!(
            WorkspaceKey::from_path(Path::new(r"\\?\C:\Users\Dev\Repo")),
            WorkspaceKey::from_path(Path::new("c:/users/dev/./repo/")),
        );
        assert_eq!(
            WorkspaceKey::from_path(Path::new(r"\\?\UNC\FileServer\Share\Project\")),
            WorkspaceKey::from_path(Path::new("//fileserver/share/project")),
        );
    }
    #[cfg(not(windows))]
    {
        assert_eq!(
            WorkspaceKey::from_path(Path::new("/tmp/./repo/sub/")),
            WorkspaceKey::from_path(Path::new("/tmp/repo/sub")),
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn workspace_key_normalization_is_idempotent_and_dot_invariant(segments in path_segments_strategy()) {
        #[cfg(windows)]
        let base = format!("C:/{}", segments.join("/"));
        #[cfg(not(windows))]
        let base = format!("/{}", segments.join("/"));

        let with_dots = format!("{base}/./");
        let base_key = WorkspaceKey::from_path(Path::new(&base));
        let dotted_key = WorkspaceKey::from_path(Path::new(&with_dots));
        prop_assert_eq!(&base_key, &dotted_key);

        let roundtrip = WorkspaceKey::from_path(Path::new(&workspace_key(Path::new(&base))));
        prop_assert_eq!(base_key, roundtrip);

        #[cfg(windows)]
        {
            let backslash = format!("c:\\{}", segments.join("\\")).to_uppercase();
            prop_assert_eq!(dotted_key, WorkspaceKey::from_path(Path::new(&backslash)));
        }
    }

    #[test]
    fn take_prefix_and_suffix_respect_and_maximize_token_budget(
        text in mixed_text_strategy(),
        max_tokens in 0u64..=64,
    ) {
        let prefix = take_prefix_for_tokens(&text, max_tokens);
        prop_assert!(text.starts_with(prefix));
        prop_assert!(estimate_tokens_of(prefix) <= max_tokens);
        if prefix.len() < text.len() {
            let next_char = text[prefix.len()..].chars().next().expect("remaining char");
            let extended = &text[..prefix.len() + next_char.len_utf8()];
            prop_assert!(estimate_tokens_of(extended) > max_tokens);
        }

        let suffix = take_suffix_for_tokens(&text, max_tokens);
        prop_assert!(text.ends_with(suffix));
        prop_assert!(estimate_tokens_of(suffix) <= max_tokens);
        if suffix.len() < text.len() {
            let start = text.len() - suffix.len();
            let prev_char = text[..start].chars().next_back().expect("preceding char");
            let extended = &text[start - prev_char.len_utf8()..];
            prop_assert!(estimate_tokens_of(extended) > max_tokens);
        }

        if estimate_tokens_of(&text) <= max_tokens {
            prop_assert_eq!(prefix, text.as_str());
            prop_assert_eq!(suffix, text.as_str());
        }
        prop_assert_eq!(take_prefix_for_tokens(&text, u64::MAX), text.as_str());
        prop_assert_eq!(take_suffix_for_tokens(&text, u64::MAX), text.as_str());
    }
}
