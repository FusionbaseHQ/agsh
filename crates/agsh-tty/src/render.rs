//! Build the terminal byte sequence that repaints the edit line.
//!
//! Uses a linenoise-style multi-row refresh: move to the top of the previously
//! rendered region, clear it, repaint, then place the cursor. Terminal
//! positions use cells, while completion offsets use scalar indices.

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Row of the last printed cell, and the (row, col) of the cursor, for content
/// of `total_visible` cells with the cursor at `cursor_visible` cells, wrapped
/// at `cols` columns.
pub fn position(total_visible: usize, cursor_visible: usize, cols: usize) -> (usize, usize, usize) {
    let cols = cols.max(1);
    let end_row = total_visible.saturating_sub(1) / cols;
    let cursor_row = cursor_visible / cols;
    let cursor_col = cursor_visible % cols;
    (end_row, cursor_row, cursor_col)
}

/// Produce the escape sequence to repaint the line and return the cursor's new
/// row (relative to the first prompt row) for the next refresh.
///
/// - `content`: the fully colored string to print (prompt + buffer + ghost).
/// - `total_visible`: visible cell count of `content`.
/// - `cursor_visible`: visible cells before the cursor (prompt + buffer prefix).
/// - `cols`: terminal width.
/// - `prev_cursor_row`: the cursor row left by the previous refresh.
pub fn refresh_seq(
    content: &str,
    total_visible: usize,
    cursor_visible: usize,
    cols: usize,
    prev_cursor_row: usize,
) -> (String, usize) {
    let (end_row, cursor_row, cursor_col) = position(total_visible, cursor_visible, cols);
    let mut out = String::new();

    // 1. Move to the top of the previously rendered region.
    if prev_cursor_row > 0 {
        out.push_str(&format!("\x1b[{prev_cursor_row}A"));
    }
    // 2. Column 0, clear to end of screen.
    out.push_str("\r\x1b[0J");
    // 3. Repaint.
    out.push_str(content);
    // 4. Move from the end of the content back to the cursor row/col.
    let up = end_row.saturating_sub(cursor_row);
    if up > 0 {
        out.push_str(&format!("\x1b[{up}A"));
    }
    out.push('\r');
    if cursor_col > 0 {
        out.push_str(&format!("\x1b[{cursor_col}C"));
    }
    (out, cursor_row)
}

/// Scroll-safe repaint of the input line plus an optional dropdown below it.
///
/// Clears relative to the cursor's row *within the previously rendered block*
/// (move to the block's bottom, erase each line upward), then repaints and
/// repositions from the new block's bottom. Because every move is relative to
/// the cursor — which scrolls together with the content — this stays correct
/// even when printing the menu scrolls the terminal (the bug that made stacked
/// prompts appear near the screen bottom).
///
/// Returns the emitted bytes, the number of rows the new block occupies, and the
/// cursor's row within it (both fed back on the next call).
#[allow(clippy::too_many_arguments)]
pub fn render_block(
    content: &str,
    total_visible: usize,
    cursor_visible: usize,
    menu_lines: &[String],
    cols: usize,
    old_rows: usize,
    old_cursor_rpos: usize,
) -> (String, usize, usize) {
    let cols = cols.max(1);
    let input_rows = total_visible.saturating_sub(1) / cols + 1;
    let cursor_row = cursor_visible / cols;
    let cursor_col = cursor_visible % cols;
    // At an exact wrap, terminals leave the cursor on the previous cell
    // until another glyph is printed. Materialize the editable next row.
    let pending_wrap = cursor_row >= input_rows;
    let new_rows = input_rows + usize::from(pending_wrap) + menu_lines.len();

    let mut out = String::new();
    // 1. From the old cursor position, drop to the bottom of the old block, then
    //    erase each row from bottom to top, ending at the block's top, column 0.
    if old_rows > 0 {
        let down = old_rows.saturating_sub(1).saturating_sub(old_cursor_rpos);
        if down > 0 {
            out.push_str(&format!("\x1b[{down}B"));
        }
        out.push_str("\r\x1b[2K");
        for _ in 0..old_rows.saturating_sub(1) {
            out.push_str("\x1b[1A\r\x1b[2K");
        }
    } else {
        out.push_str("\r\x1b[2K");
    }
    // 2. Repaint the input line and the menu rows below it.
    out.push_str(content);
    if pending_wrap && !content.ends_with("\r\n") {
        out.push_str("\r\n");
    }
    for line in menu_lines {
        out.push_str("\r\n");
        let plain = plain_text(line);
        if plain.width() >= cols {
            out.push_str(clip_cells(&plain, cols.saturating_sub(1)));
        } else {
            out.push_str(line);
        }
    }
    // 3. From the bottom of the new block, move up to the input cursor row.
    let bottom = new_rows.saturating_sub(1);
    let up = bottom.saturating_sub(cursor_row);
    if up > 0 {
        out.push_str(&format!("\x1b[{up}A"));
    }
    out.push('\r');
    if cursor_col > 0 {
        out.push_str(&format!("\x1b[{cursor_col}C"));
    }
    (out, new_rows, cursor_row)
}

/// Like [`refresh_seq`] but renders `menu_lines` below the input line (a
/// completion dropdown), then returns the cursor to the input position. The next
/// refresh clears the menu because it moves up to the input cursor row and emits
/// erase-to-end-of-screen.
pub fn refresh_with_menu(
    input_content: &str,
    input_total_visible: usize,
    cursor_visible: usize,
    menu_lines: &[String],
    cols: usize,
    prev_cursor_row: usize,
) -> (String, usize) {
    if menu_lines.is_empty() {
        return refresh_seq(
            input_content,
            input_total_visible,
            cursor_visible,
            cols,
            prev_cursor_row,
        );
    }
    let cols = cols.max(1);
    let input_last_row = input_total_visible.saturating_sub(1) / cols;
    let cursor_row = cursor_visible / cols;
    let cursor_col = cursor_visible % cols;

    let mut out = String::new();
    if prev_cursor_row > 0 {
        out.push_str(&format!("\x1b[{prev_cursor_row}A"));
    }
    out.push_str("\r\x1b[0J");
    out.push_str(input_content);
    for line in menu_lines {
        out.push_str("\r\n\x1b[K");
        out.push_str(line);
    }
    // Cursor is now at the last menu row; return to the input cursor.
    let rows_below = input_last_row + menu_lines.len();
    let up = rows_below.saturating_sub(cursor_row);
    if up > 0 {
        out.push_str(&format!("\x1b[{up}A"));
    }
    out.push('\r');
    if cursor_col > 0 {
        out.push_str(&format!("\x1b[{cursor_col}C"));
    }
    (out, cursor_row)
}

/// Width excluding terminal control sequences.
pub fn visible_width(s: &str) -> usize {
    plain_text(s).width()
}

pub fn clip_cells(s: &str, cells: usize) -> &str {
    let mut width = 0;
    for (offset, cluster) in s.grapheme_indices(true) {
        width += cluster.width();
        if width > cells {
            return &s[..offset];
        }
    }
    s
}

/// A two-cell glyph at the final column moves intact to the next row.
pub fn advance_cells(text: &str, mut pos: usize, cols: usize) -> usize {
    let cols = cols.max(1);
    let mut pending = pos > 0 && pos.is_multiple_of(cols);
    for cluster in text.graphemes(true) {
        if cluster == "\n" || cluster == "\r\n" {
            if !pending {
                pos += cols - pos % cols;
            }
            pending = false;
        } else {
            let width = cluster.width().min(cols);
            if pos % cols + width > cols {
                pos += cols - pos % cols;
            }
            pos += width;
            pending = pos > 0 && pos.is_multiple_of(cols);
        }
    }
    pos
}

pub fn plain_text(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.contains('\x1b') {
        return std::borrow::Cow::Borrowed(s);
    }
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.peek() {
                // CSI: ESC [ ... final-byte.
                Some('[') => {
                    chars.next();
                    for n in chars.by_ref() {
                        if n.is_ascii_alphabetic() || n == '~' {
                            break;
                        }
                    }
                }
                // OSC: ESC ] ... terminated by BEL or ST (ESC \).
                Some(']') => {
                    chars.next();
                    while let Some(n) = chars.next() {
                        if n == '\u{7}' {
                            break;
                        }
                        if n == '\u{1b}' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        out.push(c);
    }
    std::borrow::Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_single_row() {
        // prompt(2) + "echo"(4) = 6 cells, cursor at end, 80 cols.
        let (end, row, col) = position(6, 6, 80);
        assert_eq!((end, row, col), (0, 0, 6));
    }

    #[test]
    fn position_wraps() {
        // 25 cells, cols=10 => rows 0,1,2; last cell on row 2.
        let (end, row, col) = position(25, 13, 10);
        assert_eq!(end, 2);
        assert_eq!(row, 1); // cursor at cell 13 -> row 1
        assert_eq!(col, 3);
    }

    #[test]
    fn refresh_moves_up_from_prev_row() {
        let (seq, new_row) = refresh_seq("PROMPT", 6, 6, 80, 2);
        assert!(seq.starts_with("\x1b[2A")); // move up 2 from previous cursor row
        assert!(seq.contains("\x1b[0J"));
        assert!(seq.contains("PROMPT"));
        assert_eq!(new_row, 0);
    }

    #[test]
    fn cell_width_and_wrap_respect_graphemes_and_newlines() {
        assert_eq!(visible_width("\x1b[31me\u{301}\x1b[0m界👨‍💻"), 5);
        assert_eq!(advance_cells("a界b", 0, 2), 5);
        assert_eq!(advance_cells("ab\n\nx", 0, 2), 5);
        assert_eq!(advance_cells("x\n界", 0, 8), 10);
        assert_eq!(clip_cells("a👨‍💻z", 2), "a");
        assert_eq!(clip_cells("a👨‍💻z", 3), "a👨‍💻");
    }

    #[test]
    fn visible_width_ignores_ansi() {
        assert_eq!(visible_width("\x1b[31mred\x1b[0m"), 3);
        assert_eq!(visible_width("abc"), 3);
    }

    #[test]
    fn visible_width_ignores_osc() {
        // BEL-terminated (shell-integration prompt marks) and ST-terminated.
        assert_eq!(visible_width("> \x1b]133;B\x07"), 2);
        assert_eq!(visible_width("\x1b]2;title\x1b\\ok"), 2);
    }

    #[test]
    fn render_block_clears_old_block_relative_to_cursor() {
        // Previous block: 3 rows, cursor on row 0 (top). New block: input only.
        let (seq, rows, rpos) = render_block("P> hi", 5, 5, &[], 80, 3, 0);
        // Must drop to the old block's bottom (down 2) then erase upward.
        assert!(seq.contains("\x1b[2B"), "seq: {seq:?}");
        assert!(seq.contains("\x1b[2K"));
        assert!(seq.contains("\x1b[1A"));
        assert!(seq.contains("P> hi"));
        assert_eq!(rows, 1);
        assert_eq!(rpos, 0);
    }

    #[test]
    fn render_block_counts_menu_rows() {
        let menu = vec!["a".to_string(), "b".to_string()];
        let (_seq, rows, rpos) = render_block("P> ", 3, 3, &menu, 80, 0, 0);
        assert_eq!(rows, 3); // 1 input row + 2 menu rows
        assert_eq!(rpos, 0); // cursor stays on the input row
    }
}
