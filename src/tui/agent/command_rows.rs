//! Rebuilds the command the shell is editing from the terminal rows it spans.
//!
//! A command longer than the terminal width is wrapped by the shell over
//! several screen rows, and the terminal marks each row that continues into
//! the next. The caller collects those rows; joining them gives the whole
//! command back, not only the row the cursor is on.

/// Joins one logical line, given as its rows in screen order (every row but the
/// last wraps into the next), into a single string. Wrapped rows keep their trailing
/// spaces because those spaces are part of the command. The last row loses
/// its trailing padding, but never the text before the cursor.
///
/// `cursor` is `(row index, byte offset within that row)`. The returned
/// cursor is the byte offset in the joined string. Both are clamped, so a
/// cursor past the end of a row lands at the end of that row.
pub fn join_wrapped_rows(rows: &[String], cursor: (usize, usize)) -> (String, usize) {
    let Some(last) = rows.len().checked_sub(1) else {
        return (String::new(), 0);
    };
    let (cursor_row, cursor_col) = (cursor.0.min(last), cursor.1);

    let mut joined = String::new();
    let mut cursor_at = 0usize;
    for (idx, text) in rows.iter().enumerate() {
        let piece = if idx == last {
            trimmed_last_row(text, (idx == cursor_row).then_some(cursor_col))
        } else {
            text.as_str()
        };
        if idx == cursor_row {
            cursor_at = joined.len() + clamp_to_boundary(piece, cursor_col);
        }
        joined.push_str(piece);
    }
    (joined, cursor_at)
}

/// Trailing spaces of the last row are padding, not command text, so they go.
/// When the cursor sits on this row, the text up to the cursor stays even if
/// it ends in spaces.
fn trimmed_last_row(text: &str, cursor_col: Option<usize>) -> &str {
    let trimmed = text.trim_end();
    let keep = cursor_col.map_or(0, |col| col.min(text.len()));
    if keep > trimmed.len() {
        &text[..clamp_to_boundary(text, keep)]
    } else {
        trimmed
    }
}

/// The largest char boundary of `text` that is not past `at`.
fn clamp_to_boundary(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

#[cfg(test)]
mod tests {
    use super::join_wrapped_rows;

    fn row(text: &str) -> String {
        text.to_string()
    }

    #[test]
    fn join_concatenates_wrapped_rows_without_a_separator() {
        let rows = [row("echo aaaa"), row("bbbb")];
        let (text, _) = join_wrapped_rows(&rows, (1, 0));
        assert_eq!(text, "echo aaaabbbb");
    }

    #[test]
    fn join_keeps_trailing_spaces_of_wrapped_rows() {
        let rows = [row("echo a  "), row("b")];
        let (text, _) = join_wrapped_rows(&rows, (1, 1));
        assert_eq!(text, "echo a  b");
    }

    #[test]
    fn join_trims_trailing_padding_of_the_last_row() {
        let rows = [row("ls -la      ")];
        let (text, cursor) = join_wrapped_rows(&rows, (0, 6));
        assert_eq!(text, "ls -la");
        assert_eq!(cursor, 6);
    }

    #[test]
    fn join_keeps_spaces_before_the_cursor_on_the_last_row() {
        let rows = [row("ls ")];
        let (text, cursor) = join_wrapped_rows(&rows, (0, 3));
        assert_eq!(text, "ls ");
        assert_eq!(cursor, 3);
    }

    #[test]
    fn cursor_on_first_row_maps_to_its_offset() {
        let rows = [row("cat ab"), row("cd")];
        let (_, cursor) = join_wrapped_rows(&rows, (0, 5));
        assert_eq!(cursor, 5);
    }

    #[test]
    fn cursor_on_second_row_adds_the_length_of_earlier_rows() {
        let rows = [row("cat ab"), row("cd")];
        let (_, cursor) = join_wrapped_rows(&rows, (1, 1));
        assert_eq!(cursor, 7);
    }

    #[test]
    fn cursor_past_a_row_end_is_clamped() {
        let rows = [row("abc")];
        let (_, cursor) = join_wrapped_rows(&rows, (5, 99));
        assert_eq!(cursor, 3);
    }

    #[test]
    fn empty_rows_give_empty_text_and_zero_cursor() {
        assert_eq!(join_wrapped_rows(&[], (0, 0)), (String::new(), 0));
    }
}
