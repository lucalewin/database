use std::ops::Range;

pub(crate) fn statement_or_selection(
    sql: &str,
    selection: Range<usize>,
    cursor: usize,
) -> Result<Option<Range<usize>>, &'static str> {
    if selection.is_empty() {
        return statement_at(sql, cursor);
    }
    let text = sql
        .get(selection.clone())
        .ok_or("Could not read the selected SQL.")?;
    if text.trim().is_empty() {
        return Err("The selected SQL is empty.");
    }
    Ok(Some(selection))
}

/// Locate a single PostgreSQL statement without splitting quoted bodies or comments.
/// If the cursor is after the last statement, use that statement. Whitespace
/// before another statement belongs to the following statement.
pub(crate) fn statement_at(sql: &str, cursor: usize) -> Result<Option<Range<usize>>, &'static str> {
    let cursor = cursor.min(sql.len());
    if !sql.is_char_boundary(cursor) {
        return Err("The cursor is not at a valid text boundary.");
    }
    let bytes = sql.as_bytes();
    let mut ranges = Vec::new();
    let mut start = 0;
    let mut index = 0;
    let mut depth = 0usize;
    let mut has_code = false;
    let mut previous_word_begin = false;
    let mut failure = None;

    while index < bytes.len() {
        match bytes[index] {
            b' ' | b'\t' | b'\r' | b'\n' | b'\x0b' | b'\x0c' => index += 1,
            b'-' if bytes.get(index + 1) == Some(&b'-') => {
                index += 2;
                while index < bytes.len() && !matches!(bytes[index], b'\n' | b'\r') {
                    index += 1;
                }
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index += 2;
                let mut nesting = 1usize;
                while index < bytes.len() && nesting > 0 {
                    if bytes[index..].starts_with(b"/*") {
                        nesting += 1;
                        index += 2;
                    } else if bytes[index..].starts_with(b"*/") {
                        nesting -= 1;
                        index += 2;
                    } else {
                        index += 1;
                    }
                }
                if nesting != 0 {
                    failure = Some((start, "Unclosed block comment."));
                    break;
                }
            }
            b'\'' | b'"' => {
                let quote = bytes[index];
                let escaped = quote == b'\''
                    && index > 0
                    && matches!(bytes[index - 1], b'e' | b'E')
                    && (index < 2 || !identifier_byte(bytes[index - 2]));
                index += 1;
                let mut closed = false;
                while index < bytes.len() {
                    if bytes[index] == b'\\' && quote == b'\'' {
                        if escaped {
                            index = (index + 2).min(bytes.len());
                            continue;
                        }
                        if matches!(bytes.get(index + 1), Some(b'\'' | b'\\')) {
                            failure = Some((
                                start,
                                "Ambiguous backslash in a string. Use an E'…' string or select the SQL to run.",
                            ));
                            break;
                        }
                    }
                    if bytes[index] == quote {
                        if bytes.get(index + 1) == Some(&quote) {
                            index += 2;
                            continue;
                        }
                        index += 1;
                        closed = true;
                        break;
                    }
                    index += 1;
                }
                if failure.is_some() {
                    break;
                }
                if !closed {
                    failure = Some((start, "Unclosed quoted string or identifier."));
                    break;
                }
                has_code = true;
                previous_word_begin = false;
            }
            b'$' if index == 0 || !identifier_byte(bytes[index - 1]) => {
                if let Some(tag_end) = dollar_tag_end(bytes, index) {
                    let tag = &bytes[index..tag_end];
                    let content = tag_end;
                    if let Some(relative) = bytes[content..]
                        .windows(tag.len())
                        .position(|window| window == tag)
                    {
                        index = content + relative + tag.len();
                        has_code = true;
                        previous_word_begin = false;
                    } else {
                        failure = Some((start, "Unclosed dollar-quoted string."));
                        break;
                    }
                } else {
                    has_code = true;
                    previous_word_begin = false;
                    index += 1;
                }
            }
            b'(' => {
                depth += 1;
                has_code = true;
                previous_word_begin = false;
                index += 1;
            }
            b')' => {
                depth = depth.saturating_sub(1);
                has_code = true;
                previous_word_begin = false;
                index += 1;
            }
            b';' if depth == 0 => {
                index += 1;
                if has_code {
                    ranges.push(start..index);
                }
                start = index;
                has_code = false;
                previous_word_begin = false;
            }
            byte if byte.is_ascii_alphabetic() || byte == b'_' || byte >= 128 => {
                let word_start = index;
                index += 1;
                while index < bytes.len() && identifier_byte(bytes[index]) {
                    index += 1;
                }
                let word = &bytes[word_start..index];
                if previous_word_begin && word.eq_ignore_ascii_case(b"atomic") {
                    failure = Some((
                        start,
                        "A BEGIN ATOMIC body may contain multiple statements. Select the complete SQL or use Run all.",
                    ));
                    break;
                }
                previous_word_begin = word.eq_ignore_ascii_case(b"begin");
                has_code = true;
            }
            _ => {
                has_code = true;
                previous_word_begin = false;
                index += 1;
            }
        }
    }
    if failure.is_none() && depth > 0 {
        failure = Some((
            start,
            "Unclosed parenthesis. Select the SQL to run or complete the statement.",
        ));
    }
    if failure.is_none() && has_code {
        ranges.push(start..sql.len());
    }
    if let Some((failure_start, message)) = failure
        && cursor >= failure_start
    {
        return Err(message);
    }
    Ok(ranges
        .iter()
        .find(|range| cursor >= range.start && cursor < range.end)
        .or_else(|| ranges.last().filter(|range| cursor >= range.end))
        .cloned())
}

fn identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$') || byte >= 128
}

fn dollar_tag_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut end = start + 1;
    if bytes.get(end) == Some(&b'$') {
        return Some(end + 1);
    }
    let first = *bytes.get(end)?;
    if !(first.is_ascii_alphabetic() || first == b'_' || first >= 128) {
        return None;
    }
    end += 1;
    while bytes
        .get(end)
        .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_' || *byte >= 128)
    {
        end += 1;
    }
    (bytes.get(end) == Some(&b'$')).then_some(end + 1)
}

#[cfg(test)]
mod tests {
    use crate::ui::workspace::scratchpad::statement::{statement_at, statement_or_selection};

    #[test]
    fn explicit_selection_takes_precedence_over_the_caret() {
        let sql = "select 1; select 2;";
        assert_eq!(
            &sql[statement_or_selection(sql, 10..18, 0).unwrap().unwrap()],
            "select 2"
        );
        assert!(statement_or_selection(sql, 9..10, 0).is_err());
        assert_eq!(
            &sql[statement_or_selection(sql, 0..0, 3).unwrap().unwrap()],
            "select 1;"
        );
    }

    fn selected<'a>(sql: &'a str, cursor: usize) -> &'a str {
        &sql[statement_at(sql, cursor).unwrap().unwrap()]
    }

    #[test]
    fn chooses_statement_at_cursor_and_handles_whitespace_and_unicode() {
        let sql = "select 'ö';\n\n select 2;\n";
        assert_eq!(selected(sql, 0), "select 'ö';");
        assert_eq!(
            selected(sql, sql.find("select 2").unwrap()),
            "\n\n select 2;"
        );
        assert_eq!(selected(sql, sql.len()), "\n\n select 2;");
        assert!(
            statement_at("-- hello\n /* only comment */", 0)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn ignores_delimiters_in_strings_comments_and_dollar_bodies() {
        let sql = "-- ;\nselect E'a\\\';b', \"semi;name\", $$body;$$, $tag$inside;$tag$ /* ; /* nested ; */ */; select 2";
        assert!(selected(sql, 5).contains("$tag$inside;$tag$"));
        assert_eq!(
            selected(sql, sql.find("select 2").unwrap()).trim(),
            "select 2"
        );
    }

    #[test]
    fn line_comments_end_at_carriage_returns_as_well_as_line_feeds() {
        let sql = "select 1 -- comment\r; select 2;";
        assert_eq!(selected(sql, 0), "select 1 -- comment\r;");
        assert_eq!(
            selected(sql, sql.find("select 2").unwrap()).trim(),
            "select 2;"
        );
    }

    #[test]
    fn incomplete_or_ambiguous_sql_does_not_run_as_a_partial_statement() {
        assert!(statement_at("select 'unterminated; delete from t", 12).is_err());
        assert!(statement_at("select 1; select $$unfinished;", 15).is_err());
        assert_eq!(selected("select 1; select $$unfinished;", 2), "select 1;");
        assert!(statement_at("select 'a\\'; delete from t;", 10).is_err());
        assert!(
            statement_at(
                "CREATE FUNCTION f() RETURNS int LANGUAGE SQL BEGIN ATOMIC SELECT 1; END;",
                20
            )
            .is_err()
        );
    }

    #[test]
    fn semicolons_inside_parentheses_do_not_split_a_statement() {
        let sql = "CREATE RULE r AS ON INSERT TO t DO ALSO (NOTIFY x; NOTIFY y); SELECT 1;";
        assert_eq!(
            selected(sql, sql.find("NOTIFY y").unwrap()),
            &sql[..sql.find(" SELECT 1").unwrap()]
        );
    }
}
