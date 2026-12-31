//! Clean text copied from a mouse selection in the agent pane.
//!
//! The screen rows arrive as drawn: quote bars, side frames, right padding,
//! and paragraphs cut at the pane width. This module turns them into plain
//! text: a shared quote bar or side frame is removed, trailing spaces are
//! trimmed, and lines the width alone cut are joined back together.

/// One selected screen row: its text and whether it filled the pane width.
pub struct RawLine {
    /// Row text as drawn (untrimmed).
    pub text: String,
    /// True when the selection reached the row end and the last cell held ink.
    pub filled: bool,
}

/// Characters that can form a quote bar or side frame.
fn is_bar(c: char) -> bool {
    matches!(c, '▎' | '▌' | '│' | '┃' | '>' | '|')
}

/// Leading quote bar: spaces holding at least one bar char, closed by one
/// space (e.g. `"  ▎ "`). Space-only prefixes and bars without the closing
/// space are not bars. The indent after the bar is not part of the result.
fn left_bar(s: &str) -> Option<&str> {
    let mut seen_bar = false;
    for (i, c) in s.char_indices() {
        if c == ' ' {
            if seen_bar {
                return Some(&s[..i + 1]);
            }
        } else if is_bar(c) {
            seen_bar = true;
        } else {
            return None;
        }
    }
    None
}

/// Trailing side frame: one space plus trailing bar chars (e.g. `" │"`).
/// Callers check this after trimming the line end, so padding is already gone
/// and only the frame's own separator space plus the bars remain.
fn right_bar(s: &str) -> Option<&str> {
    let mut start = s.len();
    let mut bars = 0;
    for (i, c) in s.char_indices().rev() {
        if is_bar(c) {
            bars += 1;
            start = i;
        } else {
            break;
        }
    }
    if bars == 0 || start == 0 || &s[start - 1..start] != " " {
        return None;
    }
    Some(&s[start - 1..])
}

/// The bar or frame shared by every non-blank line, or `None` unless at
/// least two non-blank lines carry exactly the same one.
fn common_bar(lines: &[RawLine], find: fn(&str) -> Option<&str>) -> Option<String> {
    let mut common: Option<&str> = None;
    let mut count = 0;
    for line in lines.iter().filter(|l| !l.text.trim().is_empty()) {
        let bar = find(&line.text)?;
        match common {
            None => common = Some(bar),
            Some(b) if b == bar => {}
            Some(_) => return None,
        }
        count += 1;
    }
    if count >= 2 {
        common.map(str::to_string)
    } else {
        None
    }
}

/// Strip the shared quote bar and side frame, trimming line ends in between.
/// A right strip that exposes padding (e.g. a boxed cell) clears `filled` so
/// the padded row is never joined to the next one.
fn strip_bars(lines: &mut [RawLine]) {
    if let Some(bar) = common_bar(lines, left_bar) {
        for line in lines.iter_mut() {
            if let Some(rest) = line.text.strip_prefix(bar.as_str()) {
                line.text = rest.to_string();
            }
        }
    }
    for line in lines.iter_mut() {
        line.text = line.text.trim_end().to_string();
    }
    if let Some(frame) = common_bar(lines, right_bar) {
        for line in lines.iter_mut() {
            if let Some(rest) = line.text.strip_suffix(frame.as_str()) {
                line.text = rest.to_string();
                if line.text.ends_with(' ') {
                    line.filled = false;
                }
            }
        }
    }
    for line in lines.iter_mut() {
        line.text = line.text.trim_end().to_string();
    }
}

/// True for a list item: `- `, `* `, or ASCII digits plus `. `.
fn is_list(s: &str) -> bool {
    let trimmed = s.trim_start();
    if trimmed.starts_with("- ") || trimmed.starts_with("* ") {
        return true;
    }
    let digits = trimmed.len()
        - trimmed
            .trim_start_matches(|c: char| c.is_ascii_digit())
            .len();
    digits > 0 && trimmed[digits..].starts_with(". ")
}

/// Number of leading spaces.
fn indent(s: &str) -> usize {
    s.chars().take_while(|&c| c == ' ').count()
}

/// Clean selected rows into copied text. A filled row (it reached the pane
/// edge with ink in the last cell) joins to the next row unless the next row
/// is blank, starts a list, or is indented deeper than the row before it.
pub fn clean(mut lines: Vec<RawLine>) -> String {
    if lines.is_empty() {
        return String::new();
    }
    if lines.len() == 1 {
        return lines[0].text.trim_end().to_string();
    }
    strip_bars(&mut lines);
    let mut out = String::new();
    let mut prev_filled = false;
    let mut prev_indent = 0;
    let mut first = true;
    for line in &lines {
        if first {
            out.push_str(&line.text);
            first = false;
        } else if prev_filled
            && !line.text.is_empty()
            && !is_list(&line.text)
            && indent(&line.text) <= prev_indent
        {
            out.push(' ');
            out.push_str(line.text.trim_start());
        } else {
            out.push('\n');
            out.push_str(&line.text);
        }
        prev_filled = line.filled;
        prev_indent = indent(&line.text);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(text: &str, filled: bool) -> RawLine {
        RawLine {
            text: text.to_string(),
            filled,
        }
    }

    fn cleaned(rows: &[(&str, bool)]) -> String {
        clean(rows.iter().map(|(t, f)| raw(t, *f)).collect())
    }

    #[test]
    fn bar_removed_when_on_all_lines() {
        assert_eq!(
            cleaned(&[("  ▎ hello", false), ("  ▎ world", false)]),
            "hello\nworld"
        );
    }

    #[test]
    fn bar_removed_despite_blank_row() {
        assert_eq!(
            cleaned(&[("  ▎ hello", false), ("", false), ("  ▎ world", false)]),
            "hello\n\nworld"
        );
    }

    #[test]
    fn bar_kept_when_one_line_lacks_it() {
        assert_eq!(
            cleaned(&[("  ▎ hello", false), ("world", false)]),
            "  ▎ hello\nworld"
        );
    }

    #[test]
    fn bar_kept_when_bars_differ() {
        assert_eq!(
            cleaned(&[("  ▎ hello", false), ("  │ world", false)]),
            "  ▎ hello\n  │ world"
        );
    }

    #[test]
    fn spaces_only_prefix_is_kept() {
        assert_eq!(
            cleaned(&[("  hello", false), ("  world", false)]),
            "  hello\n  world"
        );
    }

    #[test]
    fn shared_right_frame_is_removed() {
        assert_eq!(
            cleaned(&[("│ hi   │", true), ("│ bye  │", true)]),
            "hi\nbye"
        );
    }

    #[test]
    fn shared_right_frame_keeps_inner_bar() {
        assert_eq!(
            cleaned(&[("│ x │ y  │", true), ("│ z │ w  │", true)]),
            "x │ y\nz │ w"
        );
    }

    #[test]
    fn unshared_right_frame_is_kept() {
        assert_eq!(
            cleaned(&[("hi │", false), ("bye ││", false)]),
            "hi │\nbye ││"
        );
    }

    #[test]
    fn trailing_spaces_are_removed() {
        assert_eq!(
            cleaned(&[("hello   ", false), ("world  ", false)]),
            "hello\nworld"
        );
    }

    #[test]
    fn width_cut_lines_join_with_one_space() {
        assert_eq!(
            cleaned(&[("hello wo", true), ("rld", false)]),
            "hello wo rld"
        );
    }

    #[test]
    fn width_cut_lines_join_across_three_rows() {
        assert_eq!(
            cleaned(&[("hello wo", true), ("rld keeps", true), ("going", false)]),
            "hello wo rld keeps going"
        );
    }

    #[test]
    fn width_cut_lines_join_through_quote_bar() {
        assert_eq!(
            cleaned(&[("  ▎ hello wo", true), ("  ▎ rld", false)]),
            "hello wo rld"
        );
    }

    #[test]
    fn blank_line_stops_the_join() {
        assert_eq!(
            cleaned(&[("hello wo", true), ("", false), ("rld", false)]),
            "hello wo\n\nrld"
        );
    }

    #[test]
    fn short_line_stops_the_join() {
        assert_eq!(cleaned(&[("hi", false), ("there", false)]), "hi\nthere");
    }

    #[test]
    fn indent_after_bar_is_kept() {
        assert_eq!(
            cleaned(&[("  ▎   code", false), ("  ▎   more", false)]),
            "  code\n  more"
        );
    }

    #[test]
    fn deeper_indent_stops_the_join() {
        assert_eq!(
            cleaned(&[("hello wo", true), ("    code();", false)]),
            "hello wo\n    code();"
        );
    }

    #[test]
    fn dash_list_stops_the_join() {
        assert_eq!(
            cleaned(&[("hello wo", true), ("- item", false)]),
            "hello wo\n- item"
        );
    }

    #[test]
    fn star_list_stops_the_join() {
        assert_eq!(
            cleaned(&[("hello wo", true), ("* item", false)]),
            "hello wo\n* item"
        );
    }

    #[test]
    fn numbered_lists_stop_the_join() {
        assert_eq!(
            cleaned(&[("hello wo", true), ("1. item", false)]),
            "hello wo\n1. item"
        );
        assert_eq!(
            cleaned(&[("hello wo", true), ("12. item", false)]),
            "hello wo\n12. item"
        );
    }

    #[test]
    fn code_block_with_indent_and_list_keeps_lines() {
        assert_eq!(
            cleaned(&[
                ("  ▎ fn main() {", false),
                ("  ▎     foo();", false),
                ("  ▎     - note", false),
                ("  ▎ }", false),
            ]),
            "fn main() {\n    foo();\n    - note\n}"
        );
    }

    #[test]
    fn single_line_is_trimmed_only() {
        assert_eq!(cleaned(&[("> hi   ", false)]), "> hi");
    }

    #[test]
    fn single_blank_line_is_empty() {
        assert_eq!(cleaned(&[("   ", false)]), "");
    }

    #[test]
    fn no_lines_is_empty() {
        assert_eq!(cleaned(&[]), "");
    }

    #[test]
    fn selection_text_with_wide_char_bar_and_wrap() {
        use crate::tui::agent::screen::{ScreenSnapshot, VtCell};
        use ratatui::style::Color;

        fn cell(ch: &str) -> Option<VtCell> {
            Some(VtCell {
                ch: ch.to_string(),
                fg: Color::Reset,
                bg: Color::Reset,
                bold: false,
                underline: false,
                inverse: false,
                wide_continuation: false,
            })
        }

        // Width 6: `  ▎ 日` fills the top row (wide char + continuation) and
        // the wrapped row repeats the bar, so the bar strips and rows join.
        let mut top: Vec<Option<VtCell>> =
            [" ", " ", "▎", " ", "日"].iter().map(|c| cell(c)).collect();
        top.push(Some(VtCell {
            ch: String::new(),
            fg: Color::Reset,
            bg: Color::Reset,
            bold: false,
            underline: false,
            inverse: false,
            wide_continuation: true,
        }));
        let bottom: Vec<Option<VtCell>> = [" ", " ", "▎", " ", "r", "l"]
            .iter()
            .map(|c| cell(c))
            .collect();
        let snap = ScreenSnapshot {
            cells: vec![top, bottom],
            cursor_row: 0,
            cursor_col: 0,
            scrolled: false,
        };
        assert_eq!(snap.selection_text((0, 0), (1, 5)), "日 rl");
    }
}
