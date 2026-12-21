use super::{find_quote_char_range, plain_markdown_map};

#[test]
fn plain_markdown_map_and_quote_range_span_emphasis_and_code() {
    let src = "Use **fast** `cargo check` for verification.";
    let (plain, map) = plain_markdown_map(src);
    assert!(plain.contains("fast cargo check"), "unexpected plain text: {plain}");
    assert_eq!(plain.chars().count(), map.len());
    let (start, end) = find_quote_char_range(src, "fast cargo check").expect("quote range");
    let slice: String = src.chars().skip(start).take(end - start).collect();
    assert_eq!(slice, "fast** `cargo check");
    assert!(plain.contains(&plain_markdown_map(&slice).0));
}
