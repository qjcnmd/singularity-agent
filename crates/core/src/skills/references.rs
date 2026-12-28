/// Standalone slash tokens outside code spans and fences, borrowed with their leading slash.
pub fn slash_tokens(text: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    if !text.contains('/') {
        return tokens;
    }
    let mut fence = None;
    for line in text.lines() {
        if let Some((marker, count)) = fence {
            if is_closing_fence(line, marker, count) {
                fence = None;
            }
        } else if let Some(opening) = opening_fence(line) {
            fence = Some(opening);
        } else if line.contains('/') {
            scan_line(line, &mut tokens);
        }
    }
    tokens
}

fn opening_fence(line: &str) -> Option<(u8, usize)> {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = trimmed.bytes().take_while(|&b| b == first).count();
    if count < 3 {
        return None;
    }
    if first == b'`' && trimmed[count..].contains('`') {
        return None;
    }
    Some((first, count))
}

fn is_closing_fence(line: &str, marker: u8, min_count: usize) -> bool {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let count = trimmed.bytes().take_while(|&b| b == marker).count();
    count >= min_count && trimmed[count..].trim().is_empty()
}

fn backtick_runs(line: &str) -> impl Iterator<Item = (usize, usize)> + Clone {
    let mut pos = 0;
    std::iter::from_fn(move || {
        let start = pos + line[pos..].find('`')?;
        let count = line[start..].bytes().take_while(|b| *b == b'`').count();
        pos = start + count;
        Some((start, count))
    })
}

fn scan_line<'a>(line: &'a str, tokens: &mut Vec<&'a str>) {
    let mut start = 0;
    let mut runs = backtick_runs(line);
    while let Some((open, count)) = runs.next() {
        let mut remaining = runs.clone();
        if let Some((close, _)) = remaining.find(|&(_, length)| length == count) {
            collect_words(line, start, open, tokens);
            start = close + count;
            runs = remaining;
        }
    }
    collect_words(line, start, line.len(), tokens);
}

fn collect_words<'a>(line: &'a str, start: usize, end: usize, tokens: &mut Vec<&'a str>) {
    let segment = &line[start..end];
    let mut words = segment.split_whitespace();
    // An inline code span does not count as whitespace on either side.
    if start > 0 && !segment.starts_with(char::is_whitespace) {
        words.next();
    }
    if end < line.len() && !segment.ends_with(char::is_whitespace) {
        words.next_back();
    }
    tokens
        .extend(words.filter(|word| word.strip_prefix('/').is_some_and(|name| !name.contains(['/', '\\']))));
}
