use std::sync::Arc;

use super::DiffLineKind;
use super::diff::cached_highlight_diff;
use crate::theme::{AccentId, ThemeTokens, build_kit};

#[test]
fn diff_highlight_cache_reuses_arc_and_colors_github_heading() {
    let tokens = ThemeTokens::new(false, AccentId::Blue);
    let kit = build_kit(false, &tokens);
    let sample = "+1 -1\n@@ -1,3 +1,3 @@\n # Title\n-old\n+new\n";
    let first = cached_highlight_diff("readme.md", sample, None, false, &kit).expect("parsed");
    let second = cached_highlight_diff("readme.md", sample, None, false, &kit).expect("cached");
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(first.hunks.len(), 1);
    assert_eq!(first.hunks[0].len(), 3);
    assert_eq!(first.hunks[0][0].kind, DiffLineKind::Context);
    assert_eq!(first.hunks[0][1].kind, DiffLineKind::Deleted);
    assert_eq!(first.hunks[0][2].kind, DiffLineKind::Added);
}
