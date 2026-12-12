//! The interactive raw-mode line editor: ties together key decoding, the line
//! buffer, syntax highlighting, history navigation, reverse search, inline
//! autosuggestions, and basic Tab completion.
//!
//! Multiline input is handled a physical line at a time: when Enter is pressed
//! on a syntactically incomplete command (per `agsh_core::is_incomplete`), the
//! line is committed and editing continues on a continuation prompt — matching
//! the cooked reader's behavior while adding rich editing on the current line.

use std::io::{self, Read, Write};

use agsh_core::is_incomplete;
use agsh_exec::{
    history_index_allows_syntax_highlight, HistoryMatch, HistoryQuery, HistoryScope, SearchMode,
    ShellState,
};
use agsh_style::{highlight_shell_without_resolution, Role};

use crate::buffer::LineBuffer;
use crate::complete::{
    dispatch, filter_rank, highlight_positions, plan, Candidate, CandidateKind, Completion, Plan,
};
use crate::highlight::highlight;
use crate::key::{decode, Decoded, Key, PASTE_END, PASTE_START};
use crate::raw::{term_size, RawGuard};
use crate::render::{advance_cells, clip_cells, plain_text, render_block, visible_width};

/// Maximum visible rows in the completion dropdown.
const MENU_ROWS: usize = 8;

/// An open completion dropdown: candidates for the context plus the selected row.
struct CompletionMenu {
    /// Char index where the completed word begins (replacement start).
    start: usize,
    candidates: Vec<Candidate>,
    selected: usize,
}

enum HistoryPick {
    Run(String),
    Edit(String),
    Cancel,
}

pub enum HistorySelection {
    Run(String),
    Edit(String),
}

/// Read one complete command using the raw-mode editor. Restores the terminal
/// on return (including on error/panic via the `RawGuard`'s `Drop`).
pub fn read_line_raw(prompt: &str, state: &ShellState) -> io::Result<Option<String>> {
    read_line_raw_with_initial(prompt, state, "")
}

pub fn read_line_raw_with_initial(
    prompt: &str,
    state: &ShellState,
    initial: &str,
) -> io::Result<Option<String>> {
    let _raw = RawGuard::new()?;
    let mut editor = Editor::new_with_initial(prompt.to_string(), state, initial);
    let result = editor.run();
    // Leave the cursor on a fresh line regardless of how we exited.
    let mut out = io::stdout();
    let _ = out.flush();
    result
}

pub fn pick_history(state: &ShellState) -> io::Result<Option<HistorySelection>> {
    let _raw = RawGuard::new()?;
    let mut editor = Editor::new(String::new(), state);
    let pick = editor.history_picker()?;
    editor.move_to_end()?;
    write_all(b"\r\n")?;
    Ok(match pick {
        HistoryPick::Run(command) => Some(HistorySelection::Run(command)),
        HistoryPick::Edit(command) => Some(HistorySelection::Edit(command)),
        HistoryPick::Cancel => None,
    })
}

struct Editor<'a> {
    state: &'a ShellState,
    prompt: String,
    buffer: LineBuffer,
    accumulated: String,
    /// Total rows the last render occupied (input + menu) and the cursor's row
    /// within that block — used for scroll-safe in-place repaints.
    rendered_rows: usize,
    cursor_rpos: usize,
    cols: usize,
    rows: usize,
    current_ghost: Option<String>,
    history: Option<Vec<String>>,
    hist_pos: Option<usize>,
    stash: String,
    reader: KeyReader,
    completion: Option<CompletionMenu>,
    pending: Option<std::sync::mpsc::Receiver<Completion>>,
    descending: bool,
}

impl<'a> Editor<'a> {
    fn new(prompt: String, state: &'a ShellState) -> Self {
        Self::new_with_initial(prompt, state, "")
    }

    fn new_with_initial(prompt: String, state: &'a ShellState, initial: &str) -> Self {
        let (rows, cols) = term_size();
        let mut buffer = LineBuffer::new();
        if !initial.is_empty() {
            buffer.insert_str(initial);
        }
        Self {
            state,
            prompt,
            buffer,
            accumulated: String::new(),
            rendered_rows: 0,
            cursor_rpos: 0,
            cols: cols as usize,
            rows: rows as usize,
            current_ghost: None,
            history: None,
            hist_pos: None,
            stash: String::new(),
            reader: KeyReader::new(),
            completion: None,
            pending: None,
            descending: false,
        }
    }

    fn next_editor_key(&mut self) -> io::Result<Key> {
        while let Some(request) = self.pending.as_ref() {
            // Prioritize queued input. Dropping this receiver on any keystroke
            // invalidates the response even if a later line looks identical.
            if !self.reader.buf.is_empty() || wait_readable_ms(0) {
                break;
            }
            match request.try_recv() {
                Ok(result) => {
                    self.pending = None;
                    self.install_completion(result);
                    self.render()?;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    if wait_readable_ms(4) {
                        break;
                    }
                }
            }
        }
        self.pending = None;
        self.reader.next_key()
    }

    fn run(&mut self) -> io::Result<Option<String>> {
        self.render()?;
        if self.state.cached_command_names().is_none() {
            let _ = dispatch(self.state.command_scan());
        }
        loop {
            let key = self.next_editor_key()?;
            // While the completion dropdown is open, it gets first crack at keys.
            if self.completion.is_some() && self.handle_completion_key(&key)? {
                continue;
            }
            match key {
                Key::Enter => {
                    if let Some(line) = self.on_enter()? {
                        return Ok(Some(line));
                    }
                }
                Key::Interrupt => {
                    self.move_to_end()?;
                    write_all(b"^C\r\n")?;
                    return Ok(Some(String::new()));
                }
                Key::Eof => {
                    if self.buffer.is_empty() && self.accumulated.is_empty() {
                        self.move_to_end()?;
                        write_all(b"\r\n")?;
                        return Ok(None);
                    }
                    self.buffer.delete();
                    self.render()?;
                }
                Key::Char(c) => {
                    self.buffer.insert_char(c);
                    self.render()?;
                }
                Key::Paste(text) => {
                    self.buffer
                        .insert_str(&text.replace("\r\n", "\n").replace('\r', "\n"));
                    self.render()?;
                }
                Key::Backspace => {
                    self.buffer.backspace();
                    self.render()?;
                }
                Key::Delete => {
                    self.buffer.delete();
                    self.render()?;
                }
                Key::Left => {
                    self.buffer.left();
                    self.render()?;
                }
                Key::Right => {
                    // At end of line, accept the autosuggestion; else move right.
                    if self.buffer.at_end() {
                        if let Some(ghost) = self.current_ghost.take() {
                            self.buffer.insert_str(&ghost);
                        }
                    } else {
                        self.buffer.right();
                    }
                    self.render()?;
                }
                Key::Up => {
                    self.history_prev();
                    self.render()?;
                }
                Key::Down => {
                    self.history_next();
                    self.render()?;
                }
                Key::Home | Key::LineStart => {
                    self.buffer.home();
                    self.render()?;
                }
                Key::End | Key::LineEnd => {
                    self.buffer.end();
                    self.render()?;
                }
                Key::WordLeft => {
                    self.buffer.word_left();
                    self.render()?;
                }
                Key::WordRight => {
                    self.buffer.word_right();
                    self.render()?;
                }
                Key::KillToEnd => {
                    self.buffer.kill_to_end();
                    self.render()?;
                }
                Key::KillToStart => {
                    self.buffer.kill_to_start();
                    self.render()?;
                }
                Key::KillWord => {
                    self.buffer.kill_word();
                    self.render()?;
                }
                Key::DeleteWord => {
                    self.buffer.delete_word();
                    self.render()?;
                }
                Key::Clear => {
                    write_all(b"\x1b[2J\x1b[H")?;
                    self.rendered_rows = 0;
                    self.cursor_rpos = 0;
                    self.render()?;
                }
                Key::ReverseSearch => match self.history_picker()? {
                    HistoryPick::Run(command) => {
                        self.move_to_end()?;
                        write_all(b"\r\n")?;
                        return Ok(Some(command));
                    }
                    HistoryPick::Edit(command) => {
                        self.buffer.set(&command);
                        self.render()?;
                    }
                    HistoryPick::Cancel => {
                        self.render()?;
                    }
                },
                Key::Tab => {
                    self.open_completion();
                    self.render()?;
                }
                Key::SearchMode | Key::AltDigit(_) | Key::BackTab | Key::Escape | Key::Unknown => {}
            }
        }
    }

    fn on_enter(&mut self) -> io::Result<Option<String>> {
        let line = self.buffer.text();
        self.move_to_end()?;
        write_all(b"\r\n")?;
        self.accumulated.push_str(&line);
        if is_incomplete(&self.accumulated) {
            self.accumulated.push('\n');
            self.buffer.clear();
            self.prompt = "> ".to_string();
            self.hist_pos = None;
            self.render()?;
            Ok(None)
        } else {
            Ok(Some(std::mem::take(&mut self.accumulated)))
        }
    }

    /// Build and emit the refresh sequence for the current state.
    fn render(&mut self) -> io::Result<()> {
        self.update_size();
        let buffer_text = self.buffer.text();
        // Inline autosuggestion: only at end of a non-empty line, and not while
        // the completion dropdown is showing. The ghost is the remainder of a
        // matching history command, truncated to a single line — multiline
        // history entries (e.g. heredocs) must not inject newlines into the
        // single-line render.
        let prompt_w = advance_cells(&plain_text(&self.prompt), 0, self.cols);
        // Keep the command intact but do not replay arbitrary pasted controls.
        let display: String = buffer_text
            .chars()
            .map(|c| if c.is_control() && c != '\n' { ' ' } else { c })
            .collect();
        let used = advance_cells(&display, prompt_w, self.cols);
        let ghost_full =
            if self.completion.is_none() && self.buffer.at_end() && !buffer_text.is_empty() {
                self.state
                    .history_suggest(&buffer_text)
                    .and_then(|full| single_line_ghost(&full, buffer_text.len()))
            } else {
                None
            };
        // Display-clip the ghost to the space left on the current visual line:
        // a pathological history entry (thousands of chars) must hint, not
        // flood the screen. Acceptance (→) still inserts the FULL suggestion —
        // but only while a hint is actually visible.
        let (ghost_display, ghost_accept) = match ghost_full {
            Some(full) => match clip_ghost(&full, used, self.cols) {
                Some(display) => (Some(display), Some(full)),
                None => (None, None),
            },
            None => (None, None),
        };

        let theme = self.state.theme();
        let highlighted = highlight(&display, &theme, &|cmd| self.state.is_command_name(cmd))
            .replace('\n', "\r\n");
        let mut content = String::with_capacity(self.prompt.len() + highlighted.len() + 16);
        content.push_str(&self.prompt);
        content.push_str(&highlighted);
        if let Some(g) = &ghost_display {
            content.push_str(&theme.paint(Role::Muted, g));
        }

        let total_visible = used + ghost_display.as_deref().map_or(0, visible_width);
        let cursor_visible = if self.buffer.at_end() {
            used
        } else {
            let prefix: String = display.chars().take(self.buffer.cursor()).collect();
            advance_cells(&prefix, prompt_w, self.cols)
        };

        let menu = if self.completion.is_some() {
            self.menu_lines()
        } else {
            Vec::new()
        };
        let (seq, rows, rpos) = render_block(
            &content,
            total_visible,
            cursor_visible,
            &menu,
            self.cols,
            self.rendered_rows,
            self.cursor_rpos,
        );
        self.rendered_rows = rows;
        self.cursor_rpos = rpos;
        self.current_ghost = ghost_accept;
        write_all(seq.as_bytes())
    }

    /// Move the terminal cursor below the whole rendered block (input + menu) so
    /// following output starts on a clean line. Resets the render state.
    fn move_to_end(&mut self) -> io::Result<()> {
        let down = self
            .rendered_rows
            .saturating_sub(1)
            .saturating_sub(self.cursor_rpos);
        let mut seq = String::new();
        if down > 0 {
            seq.push_str(&format!("\x1b[{down}B"));
        }
        seq.push('\r');
        self.rendered_rows = 0;
        self.cursor_rpos = 0;
        write_all(seq.as_bytes())
    }

    fn ensure_history(&mut self) {
        if self.history.is_none() {
            self.history = Some(self.state.history_recent(5000));
        }
    }

    fn history_prev(&mut self) {
        self.ensure_history();
        let hist = self.history.as_ref().expect("history loaded");
        if hist.is_empty() {
            return;
        }
        let next = match self.hist_pos {
            None => {
                self.stash = self.buffer.text();
                hist.len() - 1
            }
            Some(0) => 0,
            Some(p) => p - 1,
        };
        self.hist_pos = Some(next);
        let text = hist[next].clone();
        self.buffer.set(&text);
    }

    fn history_next(&mut self) {
        let Some(pos) = self.hist_pos else { return };
        let hist = self.history.as_ref().expect("history loaded");
        if pos + 1 >= hist.len() {
            // Past the newest entry: restore the in-progress line.
            self.hist_pos = None;
            let stash = self.stash.clone();
            self.buffer.set(&stash);
        } else {
            self.hist_pos = Some(pos + 1);
            let text = hist[pos + 1].clone();
            self.buffer.set(&text);
        }
    }

    /// Native history picker (Ctrl-R): fuzzy/prefix/fulltext/family modes,
    /// scoped search, metadata rows, Enter-to-run, and Tab-to-edit.
    fn history_picker(&mut self) -> io::Result<HistoryPick> {
        let mut query = self.buffer.text();
        let mut selected = 0usize;
        let mut scope = 0usize;
        let mut mode = SearchMode::Fuzzy;
        let snapshot = self.state.history_snapshot();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let mut rows = Vec::new();
        let mut dirty = true;
        let mut label = "global";
        loop {
            self.update_size();
            if dirty {
                let (scope_filter, scope_label) = history_scope(self.state, scope);
                label = scope_label;
                rows = snapshot.query(
                    &HistoryQuery {
                        text: query.clone(),
                        mode,
                        scope: scope_filter,
                        limit: usize::MAX,
                        dedupe: true,
                        ..HistoryQuery::default()
                    },
                    now,
                );
                dirty = false;
            }
            if selected >= rows.len() {
                selected = rows.len().saturating_sub(1);
            }
            self.render_history_picker(&query, label, mode, selected, &rows)?;

            let key = self.reader.next_key()?;
            if matches!(
                key,
                Key::ReverseSearch
                    | Key::SearchMode
                    | Key::Backspace
                    | Key::KillToStart
                    | Key::Char(_)
            ) {
                dirty = true;
            }
            match key {
                Key::Enter => {
                    if let Some(row) = rows.get(selected) {
                        return Ok(HistoryPick::Run(row.entry.command.clone()));
                    }
                    return Ok(HistoryPick::Cancel);
                }
                Key::Tab => {
                    if let Some(row) = rows.get(selected) {
                        return Ok(HistoryPick::Edit(row.entry.command.clone()));
                    }
                }
                Key::AltDigit(n) => {
                    let idx =
                        history_window_start(selected, rows.len(), self.history_visible_rows())
                            + n.saturating_sub(1) as usize;
                    if let Some(row) = rows.get(idx) {
                        return Ok(HistoryPick::Run(row.entry.command.clone()));
                    }
                }
                Key::Up => selected = selected.saturating_sub(1),
                Key::Down => {
                    if selected + 1 < rows.len() {
                        selected += 1;
                    }
                }
                Key::ReverseSearch => {
                    scope = (scope + 1) % HISTORY_SCOPES.len();
                    selected = 0;
                }
                Key::SearchMode => {
                    mode = next_history_mode(mode);
                    selected = 0;
                }
                Key::Backspace => {
                    query.pop();
                    selected = 0;
                }
                Key::KillToStart => {
                    query.clear();
                    selected = 0;
                }
                Key::Char(c) => {
                    query.push(c);
                    selected = 0;
                }
                Key::Interrupt | Key::Escape => return Ok(HistoryPick::Cancel),
                _ => {}
            }
        }
    }

    fn render_history_picker(
        &mut self,
        query: &str,
        scope_label: &str,
        mode: SearchMode,
        selected: usize,
        rows: &[HistoryMatch<&agsh_exec::HistoryEntry>],
    ) -> io::Result<()> {
        let theme = self.state.theme();
        let total_history_rows = self.state.history_len();
        let mode_label = history_mode_label(mode);
        let prefix = format!("history [{scope_label}/{mode_label}] ");
        let content = format!(
            "{}{}",
            theme.paint(Role::ModeKeyword, &prefix),
            theme.paint(Role::Match, query)
        );
        let total = visible_width(&content);
        let cursor = total;

        let mut menu = Vec::new();
        if rows.is_empty() {
            menu.push(theme.paint(Role::Muted, "  no matches"));
        } else {
            let visible_rows = self.history_visible_rows();
            let start = history_window_start(selected, rows.len(), visible_rows);
            let end = (start + visible_rows).min(rows.len());
            for (slot, row) in rows[start..end].iter().enumerate() {
                let entry = &row.entry;
                let index = format!("{}", slot + 1);
                let absolute = start + slot;
                let status = match entry.exit_code {
                    Some(0) => theme.paint(Role::Ok, "ok"),
                    Some(_) => theme.paint(Role::Error, "!!"),
                    None => theme.paint(Role::Muted, "--"),
                };
                let duration = theme.paint(Role::Muted, &history_duration(entry.duration_ms));
                let cwd = short_path(&entry.cwd);
                let branch = entry
                    .git_branch
                    .as_deref()
                    .map(|b| format!(" {b}"))
                    .unwrap_or_default();
                let display_command =
                    truncate_one_line(&entry.command, self.cols.saturating_sub(24).max(24));
                let command =
                    if history_index_allows_syntax_highlight(row.index, total_history_rows) {
                        highlight_shell_without_resolution(&display_command, &theme)
                    } else {
                        display_command
                    };
                let mut line = format!(" {index:>1}  {status} {duration:>7}  {}", command,);
                if !cwd.is_empty() || !branch.is_empty() {
                    line.push_str(&theme.paint(
                        Role::Muted,
                        &format!("  {}{}", truncate_one_line(&cwd, 28), branch),
                    ));
                }
                if absolute == selected {
                    menu.push(theme.paint(Role::Selected, &line));
                } else {
                    menu.push(line);
                }
            }
            if let Some(row) = rows.get(selected) {
                menu.push(theme.paint(
                    Role::Muted,
                    &format!(
                        " {}/{}  enter run  tab edit  ctrl-r scope  ctrl-s mode  cwd {}",
                        selected + 1,
                        rows.len(),
                        truncate_one_line(
                            &short_path(&row.entry.cwd),
                            self.cols.saturating_sub(64).max(12)
                        )
                    ),
                ));
            }
        }

        let (seq, rows_count, rpos) = render_block(
            &content,
            total,
            cursor,
            &menu,
            self.cols,
            self.rendered_rows,
            self.cursor_rpos,
        );
        self.rendered_rows = rows_count;
        self.cursor_rpos = rpos;
        write_all(seq.as_bytes())
    }

    fn update_size(&mut self) {
        let (rows, cols) = term_size();
        self.rows = rows as usize;
        self.cols = cols as usize;
    }

    fn history_visible_rows(&self) -> usize {
        MENU_ROWS.min(self.rows.saturating_sub(3).max(1)).max(1)
    }

    /// Open the completion dropdown for the word under the cursor. With one
    /// candidate it completes inline; with several it inserts the longest common
    /// prefix and shows the menu.
    fn open_completion(&mut self) {
        self.request_completion(false);
    }

    fn request_completion(&mut self, descending: bool) {
        self.descending = descending;
        let line = self.buffer.text();
        match plan(&line, self.buffer.cursor(), self.state) {
            Plan::Ready(result) => self.install_completion(result),
            Plan::Scan(task) => self.pending = dispatch(task),
            Plan::Commands(partial, task) => {
                // In-memory candidates are usable while PATH is slow. Wait
                // for the full list before inserting a unique match or prefix.
                self.completion = Some(CompletionMenu {
                    start: partial.start,
                    candidates: partial.candidates,
                    selected: 0,
                });
                self.pending = dispatch(task);
            }
        }
    }

    fn install_completion(&mut self, comp: Completion) {
        self.completion = None;
        if comp.candidates.is_empty() {
            return;
        }
        if self.descending {
            self.completion = Some(CompletionMenu {
                start: comp.start,
                candidates: comp.candidates,
                selected: 0,
            });
            return;
        }
        let word = self.buffer.text_range(comp.start, self.buffer.cursor());
        let filtered = filter_rank(&comp.candidates, &word);
        match filtered.as_slice() {
            [] => {}
            [only] => {
                let cand = comp.candidates[*only].clone();
                self.apply_candidate(comp.start, &cand);
            }
            many => {
                let values: Vec<String> = many
                    .iter()
                    .map(|i| comp.candidates[*i].value.clone())
                    .collect();
                let lcp = longest_common_prefix(&values);
                if lcp.chars().count() > word.chars().count() {
                    self.buffer
                        .replace_range(comp.start, self.buffer.cursor(), &lcp);
                }
                self.completion = Some(CompletionMenu {
                    start: comp.start,
                    candidates: comp.candidates,
                    selected: 0,
                });
            }
        }
    }

    /// Handle a key while the dropdown is open. Returns true if consumed (menu
    /// stays in control); false if the menu closed and the key should be
    /// processed normally.
    fn handle_completion_key(&mut self, key: &Key) -> io::Result<bool> {
        let visible_len = self.completion_visible().len();
        if let Some(menu) = &self.completion {
            let rows = self.completion_row_count();
            let start = completion_window_start(menu.selected, visible_len, rows);
            let window_len = visible_len.saturating_sub(start).min(rows);
            if let Some(selected) = completion_direct_index(key, start, window_len) {
                if let Some(menu) = &mut self.completion {
                    menu.selected = selected;
                }
                self.accept_completion();
                self.render()?;
                return Ok(true);
            }
        }
        match key {
            Key::Tab | Key::Down => {
                if let Some(menu) = &mut self.completion {
                    if visible_len > 0 {
                        menu.selected = (menu.selected + 1) % visible_len;
                    }
                }
                self.render()?;
                Ok(true)
            }
            Key::BackTab | Key::Up => {
                if let Some(menu) = &mut self.completion {
                    if visible_len > 0 {
                        menu.selected = (menu.selected + visible_len - 1) % visible_len;
                    }
                }
                self.render()?;
                Ok(true)
            }
            Key::Enter | Key::Right => {
                self.accept_completion();
                self.render()?;
                Ok(true)
            }
            Key::Escape | Key::Interrupt => {
                self.completion = None;
                self.render()?;
                Ok(true)
            }
            Key::Char(c) => {
                self.buffer.insert_char(*c);
                if c.is_whitespace() {
                    self.completion = None;
                } else {
                    self.refilter_completion();
                }
                self.render()?;
                Ok(true)
            }
            Key::Backspace => {
                let at_start = self
                    .completion
                    .as_ref()
                    .map(|m| self.buffer.cursor() <= m.start)
                    .unwrap_or(true);
                self.buffer.backspace();
                if at_start {
                    self.completion = None;
                } else {
                    self.refilter_completion();
                }
                self.render()?;
                Ok(true)
            }
            _ => {
                // Any other key closes the menu and is handled normally.
                self.completion = None;
                Ok(false)
            }
        }
    }

    fn completion_row_count(&self) -> usize {
        MENU_ROWS.min(self.rows.saturating_sub(2).max(1))
    }

    /// Candidate indices currently visible (filtered by the typed word).
    fn completion_visible(&self) -> Vec<usize> {
        match &self.completion {
            Some(menu) => {
                let word = self.buffer.text_range(menu.start, self.buffer.cursor());
                filter_rank(&menu.candidates, &word)
            }
            None => Vec::new(),
        }
    }

    fn refilter_completion(&mut self) {
        let len = self.completion_visible().len();
        if let Some(menu) = &mut self.completion {
            if len == 0 {
                menu.selected = 0;
            } else if menu.selected >= len {
                menu.selected = len - 1;
            }
        }
    }

    fn accept_completion(&mut self) {
        let visible = self.completion_visible();
        let (start, cand) = {
            let Some(menu) = &self.completion else { return };
            let Some(&idx) = visible.get(menu.selected) else {
                self.completion = None;
                return;
            };
            (menu.start, menu.candidates[idx].clone())
        };
        self.apply_candidate(start, &cand);
        self.completion = None;
        if cand.kind == CandidateKind::Dir {
            self.request_completion(true);
        }
    }

    fn apply_candidate(&mut self, start: usize, cand: &Candidate) {
        self.buffer
            .replace_range(start, self.buffer.cursor(), &cand.value);
        if cand.append_space {
            self.buffer.insert_char(' ');
        }
    }

    /// Build the dropdown rows: an accent bar marks the selected row; each row
    /// shows a type icon (when enabled), the value with matched characters
    /// highlighted and colored by kind, and a right-hand type tag.
    fn menu_lines(&self) -> Vec<String> {
        let theme = self.state.theme();
        let Some(menu) = &self.completion else {
            return Vec::new();
        };
        let visible = self.completion_visible();
        if visible.is_empty() {
            return vec![theme.paint(Role::Muted, "  (no matches)")];
        }
        let word = self.buffer.text_range(menu.start, self.buffer.cursor());
        let rows = self.completion_row_count();
        let total = visible.len();
        let start = completion_window_start(menu.selected, total, rows);
        let end = (start + rows).min(total);
        let max_val = visible[start..end]
            .iter()
            .map(|i| visible_width(&menu.candidates[*i].value))
            .max()
            .unwrap_or(0)
            .min(self.cols.saturating_sub(20).max(1));

        let mut lines = Vec::new();
        for (row, &i) in visible[start..end].iter().enumerate() {
            let cand = &menu.candidates[i];
            let selected = start + row == menu.selected;

            // Selection marker.
            let bar = if selected {
                theme.paint(Role::Accent, "\u{258c}") // ▌
            } else {
                " ".to_string()
            };
            let shortcut = theme.paint(Role::Muted, &format!("{}", row + 1));
            // Type icon (empty unless AGSH_ICONS).
            let icon = self.candidate_icon(cand);
            let icon_cell = if icon.is_empty() {
                String::new()
            } else {
                format!("{icon} ")
            };
            // Value with matched chars highlighted, colored by kind, padded.
            let value = paint_value(&theme, &cand.value, cand.kind.role(), &word, max_val);
            let tag = theme.paint(Role::Tag, cand.kind.tag());
            // Optional one-line description (truncated to fit the terminal).
            let desc = match &cand.description {
                Some(d) if !d.is_empty() => {
                    let budget = self.cols.saturating_sub(max_val + 22);
                    let shown = clip_cells(d, budget);
                    if shown.is_empty() {
                        String::new()
                    } else {
                        format!("  {}", theme.paint(Role::Muted, shown))
                    }
                }
                _ => String::new(),
            };
            lines.push(format!("{bar} {shortcut} {icon_cell}{value}  {tag}{desc}"));
        }
        if total > rows {
            lines.push(theme.paint(
                Role::Muted,
                &format!("  \u{2026} {}/{}", menu.selected + 1, total),
            ));
        }
        lines
    }

    /// The Nerd-Font icon for a candidate (empty when icons are disabled).
    fn candidate_icon(&self, cand: &Candidate) -> &'static str {
        let icons = self.state.theme().icons;
        match cand.kind {
            CandidateKind::Dir => icons.dir(),
            CandidateKind::File => icons.file(&cand.value),
            CandidateKind::Branch => icons.git_branch(),
            CandidateKind::History => icons.history(),
            _ => "",
        }
    }
}

const HISTORY_SCOPES: &[&str] = &["global", "directory", "workspace", "session", "failures"];

fn completion_window_start(selected: usize, total: usize, visible_rows: usize) -> usize {
    if total == 0 || visible_rows == 0 || total <= visible_rows {
        0
    } else if selected >= visible_rows {
        (selected + 1 - visible_rows).min(total - visible_rows)
    } else {
        0
    }
}

fn completion_direct_index(key: &Key, window_start: usize, window_len: usize) -> Option<usize> {
    let Key::AltDigit(n) = key else {
        return None;
    };
    let row = n.saturating_sub(1) as usize;
    (row < window_len).then_some(window_start + row)
}

fn history_scope(state: &ShellState, index: usize) -> (HistoryScope, &'static str) {
    match HISTORY_SCOPES[index % HISTORY_SCOPES.len()] {
        "directory" => (
            HistoryScope::Cwd(state.cwd().display().to_string()),
            "directory",
        ),
        "workspace" => state
            .prompt_git_context()
            .map(|g| {
                (
                    HistoryScope::Project(g.root.display().to_string()),
                    "workspace",
                )
            })
            .unwrap_or((
                HistoryScope::Cwd(state.cwd().display().to_string()),
                "directory",
            )),
        "session" => state
            .lookup("AGSH_SESSION")
            .map(|s| (HistoryScope::Session(s.to_string()), "session"))
            .unwrap_or((HistoryScope::Global, "global")),
        "failures" => (HistoryScope::Failures, "failures"),
        _ => (HistoryScope::Global, "global"),
    }
}

fn next_history_mode(mode: SearchMode) -> SearchMode {
    match mode {
        SearchMode::Fuzzy => SearchMode::Prefix,
        SearchMode::Prefix => SearchMode::FullText,
        SearchMode::FullText => SearchMode::Family,
        SearchMode::Family => SearchMode::Exact,
        SearchMode::Exact => SearchMode::Fuzzy,
    }
}

fn history_window_start(selected: usize, total: usize, visible_rows: usize) -> usize {
    if total == 0 || visible_rows == 0 || total <= visible_rows {
        0
    } else if selected >= visible_rows {
        (selected + 1 - visible_rows).min(total - visible_rows)
    } else {
        0
    }
}

fn history_mode_label(mode: SearchMode) -> &'static str {
    match mode {
        SearchMode::Fuzzy => "fuzzy",
        SearchMode::Prefix => "prefix",
        SearchMode::FullText => "fulltext",
        SearchMode::Exact => "exact",
        SearchMode::Family => "family",
    }
}

fn history_duration(ms: u64) -> String {
    if ms == 0 {
        "-".to_string()
    } else if ms < 1_000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1_000.0)
    } else {
        format!("{}m{}s", ms / 60_000, (ms % 60_000) / 1_000)
    }
}

fn short_path(path: &str) -> String {
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() => path
            .strip_prefix(&home)
            .map(|rest| format!("~{rest}"))
            .unwrap_or_else(|| path.to_string()),
        _ => path.to_string(),
    }
}

fn truncate_one_line(value: &str, max: usize) -> String {
    let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if visible_width(&value) <= max {
        value
    } else {
        let head = clip_cells(&value, max.saturating_sub(1));
        format!("{head}\u{2026}")
    }
}

/// Paint `value` in `base` role, highlighting characters that match `word`, and
/// pad to `width` visible columns. Consecutive same-style chars are grouped to
/// keep escape output small.
fn paint_value(
    theme: &agsh_style::Theme,
    value: &str,
    base: Role,
    word: &str,
    width: usize,
) -> String {
    let matches: std::collections::HashSet<usize> =
        highlight_positions(word, value).into_iter().collect();
    // Defensive: never let a control char (newline/tab/…) reach the menu row —
    // it would break the dropdown layout. Mapping char-for-char preserves the
    // highlight indices computed above.
    let chars: Vec<char> = clip_cells(value, width)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let is_match = matches.contains(&i);
        let mut j = i + 1;
        while j < chars.len() && matches.contains(&j) == is_match {
            j += 1;
        }
        let segment: String = chars[i..j].iter().collect();
        let role = if is_match { Role::Match } else { base };
        out.push_str(&theme.paint(role, &segment));
        i = j;
    }
    // Pad to the column width based on visible characters.
    let pad = width.saturating_sub(visible_width(&out));
    out.push_str(&" ".repeat(pad));
    out
}

fn longest_common_prefix(items: &[String]) -> String {
    if items.is_empty() {
        return String::new();
    }
    let first = &items[0];
    let mut len = first.chars().count();
    for item in &items[1..] {
        len = len.min(common_prefix_len(first, item));
    }
    first.chars().take(len).collect()
}

fn common_prefix_len(a: &str, b: &str) -> usize {
    a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count()
}

/// Reads keys from stdin, handling partial escape sequences and bracketed paste.
const MAX_PASTE: usize = 1024 * 1024;

#[derive(Default)]
struct KeyReader {
    buf: Vec<u8>,
    paste: Option<Vec<u8>>,
    overflow: bool,
}

impl KeyReader {
    fn new() -> Self {
        Self::default()
    }

    fn next_key(&mut self) -> io::Result<Key> {
        loop {
            if let Some(key) = self.try_extract() {
                return Ok(key);
            }
            // A lone ESC byte is ambiguous (the Escape key vs. the start of an
            // escape sequence). Wait briefly; if nothing follows, it's Escape.
            if self.buf == [0x1b] && !wait_readable_ms(40) {
                self.buf.clear();
                return Ok(Key::Escape);
            }
            let mut tmp = [0u8; 1024];
            let n = io::stdin().read(&mut tmp)?;
            if n == 0 {
                return Ok(Key::Eof);
            }
            self.buf.extend_from_slice(&tmp[..n]);
        }
    }

    fn try_extract(&mut self) -> Option<Key> {
        if self.buf.is_empty() {
            return None;
        }
        if self.paste.is_none() && self.buf.starts_with(PASTE_START) {
            self.buf.drain(..PASTE_START.len());
            self.paste = Some(Vec::new());
            self.overflow = false;
        }
        if let Some(content) = &mut self.paste {
            // Search each chunk once, retaining only a possible split marker.
            let end = find_sub(&self.buf, PASTE_END);
            let take = end.unwrap_or_else(|| self.buf.len().saturating_sub(PASTE_END.len() - 1));
            if content.len() + take > MAX_PASTE {
                self.overflow = true;
            }
            if !self.overflow {
                content.extend_from_slice(&self.buf[..take]);
            }
            self.buf.drain(..take);
            end?;
            self.buf.drain(..PASTE_END.len());
            let data = self.paste.take().unwrap();
            return Some(if self.overflow {
                Key::Interrupt
            } else {
                Key::Paste(String::from_utf8_lossy(&data).into_owned())
            });
        }
        // Don't misdecode a partial paste-start prefix.
        if is_strict_prefix(&self.buf, PASTE_START) {
            return None;
        }
        match decode(&self.buf) {
            Decoded::Incomplete if self.buf.len() > 4096 => {
                self.buf.clear();
                Some(Key::Interrupt)
            }
            Decoded::Incomplete => None,
            Decoded::Key(key, used) => {
                self.buf.drain(0..used);
                Some(key)
            }
        }
    }
}

fn find_sub(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn is_strict_prefix(buf: &[u8], full: &[u8]) -> bool {
    buf.len() < full.len() && full.starts_with(buf)
}

fn write_all(bytes: &[u8]) -> io::Result<()> {
    let mut out = io::stdout();
    out.write_all(bytes)?;
    out.flush()
}

/// The inline-suggestion ghost: the remainder of a matching history command
/// after `prefix_len` bytes, truncated to a single line. Multiline history
/// entries (heredocs, multi-line commands) must not inject newlines into the
/// single-line editor render. Returns None when the remainder is empty.
fn single_line_ghost(full: &str, prefix_len: usize) -> Option<String> {
    let rest = full.get(prefix_len..)?;
    let line = rest.split(['\n', '\r']).next().unwrap_or("");
    (!line.is_empty()).then(|| line.to_string())
}

/// Clip a ghost for display so it never wraps: it may only use what remains of
/// the visual line the cursor is on (after `used` columns of prompt + typed
/// text, which may themselves wrap), with a trailing `…` when cut. `None` when
/// there's no room for even a hint. Display only — the caller keeps the full
/// text for acceptance.
fn clip_ghost(ghost: &str, used: usize, cols: usize) -> Option<String> {
    let cols = cols.max(2);
    // Columns left on the cursor's line, keeping the last cell free so the
    // ghost can't push the cursor onto the next row.
    let avail = (cols - used % cols).saturating_sub(1);
    let width = visible_width(ghost);
    if width <= avail {
        return Some(ghost.to_string());
    }
    if avail < 2 {
        return None;
    }
    let mut clipped = clip_cells(ghost, avail - 1).to_owned();
    clipped.push('…');
    Some(clipped)
}

/// Whether stdin has data ready within `ms` milliseconds. Used to disambiguate a
/// lone Escape from an escape sequence. On any poll error, assume readable so we
/// fall through to a blocking read rather than dropping input.
fn wait_readable_ms(ms: i64) -> bool {
    use rustix::event::{poll, PollFd, PollFlags, Timespec};
    let stdin = io::stdin();
    let mut fds = [PollFd::new(&stdin, PollFlags::IN)];
    let timeout = Timespec {
        tv_sec: 0,
        tv_nsec: ms * 1_000_000,
    };
    match poll(&mut fds, Some(&timeout)) {
        Ok(n) => n > 0,
        Err(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_scan_is_invalidated_by_input() {
        let state = ShellState::from_current_process();
        let mut editor = Editor::new(String::new(), &state);
        let (send, receive) = std::sync::mpsc::channel();
        editor.pending = Some(receive);
        editor.reader.buf.push(b'x');
        assert_eq!(editor.next_editor_key().unwrap(), Key::Char('x'));
        assert!(send
            .send(Completion {
                start: 0,
                candidates: Vec::new()
            })
            .is_err());
    }

    #[test]
    fn lcp_of_candidates() {
        let items = vec!["cargo".to_string(), "case".to_string(), "cat".to_string()];
        assert_eq!(longest_common_prefix(&items), "ca");
    }

    #[test]
    fn ghost_display_never_wraps() {
        // Fits: returned whole.
        assert_eq!(
            clip_ghost("ath '2+2'", 10, 80),
            Some("ath '2+2'".to_string())
        );
        // A monster suggestion (the `agmath '((((…` history case) is clipped
        // to the space left on the cursor's line, ellipsized — never a flood.
        let monster = "(".repeat(3000);
        let clipped = clip_ghost(&monster, 10, 80).expect("hint shown");
        assert!(clipped.chars().count() <= 69, "{}", clipped.chars().count());
        assert!(clipped.ends_with('…'));
        // Cursor mid-wrapped-line: only the CURRENT line's remainder is used.
        let clipped = clip_ghost(&monster, 165, 80).expect("hint shown"); // col 5 of row 3
        assert!(clipped.chars().count() <= 74);
        // Almost no room: no hint at all rather than a useless sliver.
        assert_eq!(clip_ghost(&monster, 78, 80), None);
    }

    #[test]
    fn ghost_is_single_line() {
        // A multiline history entry (heredoc) must not produce a newline-bearing
        // ghost — that staircased the render.
        let full = "cat <<EOF\nheredoc-body\nEOF";
        assert_eq!(single_line_ghost(full, "cat <<EOF".len()), None);
        // A normal single-line continuation works.
        assert_eq!(
            single_line_ghost("git checkout main", "git ch".len()),
            Some("eckout main".to_string())
        );
        // A match whose remainder's first line is non-empty is truncated there.
        assert_eq!(
            single_line_ghost("run\nthen more", "ru".len()),
            Some("n".to_string())
        );
    }

    #[test]
    fn history_window_tracks_selection_through_all_rows() {
        assert_eq!(history_window_start(0, 20, 8), 0);
        assert_eq!(history_window_start(7, 20, 8), 0);
        assert_eq!(history_window_start(8, 20, 8), 1);
        assert_eq!(history_window_start(15, 20, 8), 8);
        assert_eq!(history_window_start(19, 20, 8), 12);
        assert_eq!(history_window_start(3, 4, 8), 0);
    }

    #[test]
    fn completion_window_tracks_selection_through_all_rows() {
        assert_eq!(completion_window_start(0, 20, 8), 0);
        assert_eq!(completion_window_start(7, 20, 8), 0);
        assert_eq!(completion_window_start(8, 20, 8), 1);
        assert_eq!(completion_window_start(15, 20, 8), 8);
        assert_eq!(completion_window_start(19, 20, 8), 12);
        assert_eq!(completion_window_start(3, 4, 8), 0);
    }

    #[test]
    fn completion_alt_digit_selects_visible_window_row() {
        assert_eq!(completion_direct_index(&Key::AltDigit(1), 0, 8), Some(0));
        assert_eq!(completion_direct_index(&Key::AltDigit(8), 0, 8), Some(7));
        assert_eq!(completion_direct_index(&Key::AltDigit(1), 4, 8), Some(4));
        assert_eq!(completion_direct_index(&Key::AltDigit(9), 4, 8), None);
        assert_eq!(completion_direct_index(&Key::Char('1'), 0, 8), None);
    }

    #[test]
    fn paste_is_bounded_and_discards_remainder_through_split_terminator() {
        let mut r = KeyReader::new();
        r.buf.extend_from_slice(PASTE_START);
        for _ in 0..(MAX_PASTE / 1024 + 2) {
            r.buf.extend_from_slice(&[b'x'; 1024]);
            assert_eq!(r.try_extract(), None);
            assert!(r.buf.len() < PASTE_END.len());
        }
        r.buf.extend_from_slice(b"echo not-input\r\x1b[20");
        assert_eq!(r.try_extract(), None);
        r.buf.extend_from_slice(b"1~a");
        assert_eq!(r.try_extract(), Some(Key::Interrupt));
        assert_eq!(r.try_extract(), Some(Key::Char('a')));
        r.buf.extend_from_slice(b"\x1b[200~a\nb\x1b[201~");
        assert_eq!(r.try_extract(), Some(Key::Paste("a\nb".into())));
    }

    #[test]
    fn find_subsequence() {
        assert_eq!(find_sub(b"abXYc", b"XY"), Some(2));
        assert_eq!(find_sub(b"abc", b"ZZ"), None);
    }

    #[test]
    fn strict_prefix_detects_partial_paste() {
        assert!(is_strict_prefix(b"\x1b[2", PASTE_START));
        assert!(!is_strict_prefix(PASTE_START, PASTE_START));
    }
}
