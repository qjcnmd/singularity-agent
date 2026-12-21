use std::rc::Rc;

use super::DiffLineKind;
use super::diff::cached_highlight_diff;
use crate::theme::{AccentId, ThemeTokens, build_kit, build_syntax_theme};

#[test]
fn diff_highlight_cache_reuses_arc_and_colors_github_heading() {
    let tokens = ThemeTokens::new(false, AccentId::Blue);
    let kit = build_kit(false, &tokens);
    let syn_theme = build_syntax_theme(&kit, false);
    let sample = "+1 -1\n@@ -1,3 +1,3 @@\n # Title\n-old\n+new\n";
    let first = cached_highlight_diff("readme.md", sample, None, false, &syn_theme).expect("parsed");
    let second = cached_highlight_diff("readme.md", sample, None, false, &syn_theme).expect("cached");
    assert!(Rc::ptr_eq(&first, &second));
    assert_eq!(first.hunks.len(), 1);
    assert_eq!(first.hunks[0].len(), 3);
    assert_eq!(first.hunks[0][0].kind, DiffLineKind::Context);
    assert_eq!(first.hunks[0][1].kind, DiffLineKind::Deleted);
    assert_eq!(first.hunks[0][2].kind, DiffLineKind::Added);
}

#[test]
fn diff_highlight_multi_hunk_preserves_lines_across_shared_sessions() {
    let tokens = ThemeTokens::new(true, AccentId::Blue);
    let kit = build_kit(true, &tokens);
    let syn_theme = build_syntax_theme(&kit, true);
    let sample = concat!(
        "+2 -1\n",
        "@@ -1,3 +1,3 @@\n",
        " fn a() {\n",
        "-    let old_val = 1;\n",
        "+    let new_val = 2;\n",
        " }\n",
        "@@ -20,2 +20,3 @@\n",
        " fn b() {\n",
        "+    println!(\"hi\");\n",
        " }\n",
    );
    let parsed = cached_highlight_diff("src/lib.rs", sample, None, true, &syn_theme).expect("parsed");
    assert_eq!(parsed.hunks.len(), 2);
    assert_eq!(parsed.hunks[0].len(), 4);
    assert_eq!(parsed.hunks[1].len(), 3);
    assert_eq!(parsed.hunks[1][1].kind, DiffLineKind::Added);
}
