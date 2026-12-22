//! Pure helpers for `@username` mentions in the composer.

/// Characters allowed inside a mention name.
pub fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '.')
}

/// If the text before the cursor ends in an active `@mention` being typed,
/// returns the query typed after the `@` (possibly empty).
pub fn query_before_cursor(input: &str, cursor: usize) -> Option<&str> {
    let cursor = cursor.min(input.len());
    let before = &input[..cursor];
    let token_start = before
        .rfind(char::is_whitespace)
        .map(|i| i + before[i..].chars().next().map(char::len_utf8).unwrap_or(1))
        .unwrap_or(0);
    let token = &before[token_start..];
    let query = token.strip_prefix('@')?;
    if query.contains('@') || !query.chars().all(is_name_char) {
        return None;
    }
    Some(query)
}

/// Case-insensitive prefix match of the query against known usernames.
pub fn matches<'a>(query: &str, names: &'a [String]) -> Vec<&'a String> {
    let q = query.to_lowercase();
    names
        .iter()
        .filter(|n| n.to_lowercase().starts_with(&q))
        .collect()
}

/// Replaces the `@query` at the cursor with `@name ` and returns true on success.
pub fn complete(input: &mut String, cursor: &mut usize, name: &str) -> bool {
    let cursor_pos = (*cursor).min(input.len());
    let Some(query) = query_before_cursor(input, cursor_pos) else {
        return false;
    };
    let at = cursor_pos - query.len() - 1; // index of '@'
    let replacement = format!("@{name} ");
    input.replace_range(at..cursor_pos, &replacement);
    *cursor = at + replacement.len();
    true
}

/// Splits message text into `(text, is_mention)` segments for highlighting.
pub fn segments(text: &str) -> Vec<(&str, bool)> {
    let mut out = Vec::new();
    let mut rest = text;
    let mut plain_start = 0usize;
    while let Some(pos) = rest.find('@') {
        let absolute = text.len() - rest.len() + pos;
        let boundary = absolute == 0
            || text[..absolute]
                .chars()
                .next_back()
                .map(char::is_whitespace)
                .unwrap_or(false);
        let after = &text[absolute + 1..];
        let name_len = after
            .chars()
            .take_while(|c| is_name_char(*c))
            .map(char::len_utf8)
            .sum::<usize>();
        if boundary && name_len > 0 {
            if plain_start < absolute {
                out.push((&text[plain_start..absolute], false));
            }
            out.push((&text[absolute..absolute + 1 + name_len], true));
            plain_start = absolute + 1 + name_len;
            rest = &text[plain_start..];
        } else {
            rest = &rest[pos + 1..];
        }
    }
    if plain_start < text.len() {
        out.push((&text[plain_start..], false));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> Vec<String> {
        vec![
            "Alice".into(),
            "Bob".into(),
            "lix".into(),
            "Lixdroid".into(),
        ]
    }

    #[test]
    fn query_only_inside_last_token() {
        assert_eq!(query_before_cursor("@li", 3), Some("li"));
        assert_eq!(query_before_cursor("hello @li", 9), Some("li"));
        assert_eq!(query_before_cursor("mail me@li", 10), None);
        assert_eq!(query_before_cursor("hello @li world", 15), None);
        assert_eq!(query_before_cursor("hello", 5), None);
        // Cursor in the middle: only text before it counts.
        assert_eq!(query_before_cursor("@li xx", 3), Some("li"));
    }

    #[test]
    fn prefix_matching_is_case_insensitive() {
        let n = names();
        assert_eq!(matches("li", &n), vec!["lix", "Lixdroid"]);
        assert_eq!(matches("BO", &n), vec!["Bob"]);
        assert!(matches("zz", &n).is_empty());
        assert_eq!(matches("", &n).len(), 4);
    }

    #[test]
    fn completion_replaces_query_and_moves_cursor() {
        let mut input = "hi @li".to_string();
        let mut cursor = input.len();
        assert!(complete(&mut input, &mut cursor, "lix"));
        assert_eq!(input, "hi @lix ");
        assert_eq!(cursor, input.len());

        let mut input = "@bo rest".to_string();
        let mut cursor = 3;
        assert!(complete(&mut input, &mut cursor, "Bob"));
        assert_eq!(input, "@Bob  rest");
        assert_eq!(cursor, 5);
    }

    #[test]
    fn segments_highlight_mentions_only() {
        let segs = segments("hey @lix, mail a@b.com @Bob");
        assert_eq!(
            segs,
            vec![
                ("hey ", false),
                ("@lix", true),
                (", mail a@b.com ", false),
                ("@Bob", true),
            ]
        );
        assert_eq!(segments("no mentions"), vec![("no mentions", false)]);
        assert!(segments("").is_empty());
    }
}
