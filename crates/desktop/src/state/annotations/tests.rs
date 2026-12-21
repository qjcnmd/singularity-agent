use super::*;

#[test]
fn capture_resolve_and_format_cjk_annotations() {
    let text = "前缀说明：这里是一段需要批注的中文正文。末尾补充。";
    let start = "前缀说明：".chars().count();
    let end = start + "这里是一段需要批注的中文正文".chars().count();
    let captured = capture_text_annotation("m1", text, start, end).expect("captured");
    assert_eq!(captured.quote, "这里是一段需要批注的中文正文");
    assert_eq!(captured.prefix, "前缀说明：");
    assert_eq!(captured.suffix, "。末尾补充。");

    let exact = resolve_annotation_char_range(
        text,
        &captured.quote,
        Some(captured.start_offset),
        Some(captured.end_offset),
        &captured.prefix,
        &captured.suffix,
    );
    assert_eq!(exact, Some((start, end)));

    let shifted_text = format!("新增开头！{text}");
    let relocated = resolve_annotation_char_range(
        &shifted_text,
        &captured.quote,
        Some(captured.start_offset),
        Some(captured.end_offset),
        &captured.prefix,
        &captured.suffix,
    );
    assert_eq!(relocated, Some((start + 5, end + 5)));

    let mut ann = captured;
    ann.comment = "补充性能口径".into();
    assert!(format_annotations(&[ann.clone()]).contains("补充性能口径"));
    assert_eq!(active_message_annotations(&[ann.clone()]).len(), 1);
    ann.resolved = true;
    assert!(format_annotations(&[ann.clone()]).contains("[已解决]"));
    assert!(active_message_annotations(&[ann]).is_empty());
}
