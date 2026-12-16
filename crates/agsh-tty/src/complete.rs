//! Context-aware completion engine for the dropdown menu.
//!
//! Given the current line and cursor, [`complete`] determines the completion
//! context (command, path, `cd`, git subcommand/branch, variable, redirection
//! target) and returns the replacement start plus the full candidate set for
//! that context. The editor filters/ranks this set live as the user types via
//! [`filter_rank`], so the dropdown narrows without re-querying the filesystem.

use std::collections::BTreeSet;

use agsh_core::lexer::{lex, Token};
use agsh_exec::ShellState;
use agsh_style::Role;

const HISTORY_ASSIGNMENT_SCAN: usize = 1_000;
const MAX_VALUE_CANDIDATES: usize = 50;

/// What kind of thing a candidate is — drives the dim type tag in the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateKind {
    Builtin,
    Command,
    Alias,
    Function,
    Dir,
    File,
    Branch,
    History,
    Variable,
    Value,
}

impl CandidateKind {
    pub fn tag(self) -> &'static str {
        match self {
            CandidateKind::Builtin => "builtin",
            CandidateKind::Command => "cmd",
            CandidateKind::Alias => "alias",
            CandidateKind::Function => "fn",
            CandidateKind::Dir => "dir",
            CandidateKind::File => "file",
            CandidateKind::Branch => "branch",
            CandidateKind::History => "history",
            CandidateKind::Variable => "var",
            CandidateKind::Value => "value",
        }
    }

    /// The theme role used to color this kind's value in the menu.
    pub fn role(self) -> Role {
        match self {
            CandidateKind::Builtin | CandidateKind::Command => Role::Command,
            CandidateKind::Alias | CandidateKind::Function => Role::Accent,
            CandidateKind::Dir => Role::Dir,
            CandidateKind::File => Role::File,
            CandidateKind::Branch => Role::Branch,
            CandidateKind::History => Role::History,
            CandidateKind::Variable => Role::Var,
            CandidateKind::Value => Role::Str,
        }
    }
}

/// Char indices in `hay` that match `needle` as a (case-insensitive) prefix or
/// subsequence, for highlighting in the menu. Empty if there's no match.
pub fn highlight_positions(needle: &str, hay: &str) -> Vec<usize> {
    if needle.is_empty() {
        return Vec::new();
    }
    let n: Vec<char> = needle.to_lowercase().chars().collect();
    let h: Vec<char> = hay.to_lowercase().chars().collect();
    let mut positions = Vec::new();
    let mut ni = 0;
    for (hi, &hc) in h.iter().enumerate() {
        if ni >= n.len() {
            break;
        }
        if hc == n[ni] {
            positions.push(hi);
            ni += 1;
        }
    }
    if ni == n.len() {
        positions
    } else {
        Vec::new()
    }
}

#[derive(Debug, Clone)]
pub struct Candidate {
    /// Text inserted to complete (dirs end with `/`).
    pub value: String,
    pub kind: CandidateKind,
    /// Append a space after accepting (false for directories, which descend).
    pub append_space: bool,
    /// Optional one-line description shown (muted) in the dropdown.
    pub description: Option<String>,
}

impl Candidate {
    fn new(value: impl Into<String>, kind: CandidateKind) -> Self {
        let append_space = kind != CandidateKind::Dir;
        Self {
            value: value.into(),
            kind,
            append_space,
            description: None,
        }
    }

    fn with_description(mut self, desc: impl Into<String>) -> Self {
        self.description = Some(desc.into());
        self
    }

    fn without_append_space(mut self) -> Self {
        self.append_space = false;
        self
    }
}

/// A completion: replace `start..cursor` (char indices) with a chosen candidate.
pub struct Completion {
    pub start: usize,
    pub candidates: Vec<Candidate>,
}

// A bounded worker queue shared by successive prompts. Busy/failed workers
// may drop suggestions, never input. A receiver belongs to one editor request.
pub(crate) enum Plan {
    Ready(Completion),
    Scan(Box<dyn FnOnce() -> Completion + Send>),
    Commands(Completion, Box<dyn FnOnce() -> Completion + Send>),
}

pub(crate) fn dispatch<T: Send + 'static>(
    task: impl FnOnce() -> T + Send + 'static,
) -> Option<std::sync::mpsc::Receiver<T>> {
    use std::sync::{mpsc, OnceLock};
    type Job = Box<dyn FnOnce() + Send>;
    static POOL: OnceLock<Vec<mpsc::SyncSender<Job>>> = OnceLock::new();
    let workers = POOL.get_or_init(|| {
        (0..2)
            .filter_map(|_| {
                let (send, receive) = mpsc::sync_channel::<Job>(1);
                std::thread::Builder::new()
                    .name("agsh-suggestions".into())
                    .spawn(move || {
                        while let Ok(job) = receive.recv() {
                            job();
                        }
                    })
                    .ok()?;
                Some(send)
            })
            .collect()
    });
    let (send, receive) = mpsc::sync_channel(1);
    let mut job: Job = Box::new(move || {
        let _ = send.send(task());
    });
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let first = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    for offset in 0..workers.len() {
        let worker = &workers[first.wrapping_add(offset) % workers.len()];
        match worker.try_send(job) {
            Ok(()) => return Some(receive),
            Err(mpsc::TrySendError::Full(j) | mpsc::TrySendError::Disconnected(j)) => job = j,
        }
    }
    None
}

/// Synchronous API for non-editor callers.
pub fn complete(line: &str, cursor: usize, state: &ShellState) -> Completion {
    match plan(line, cursor, state) {
        Plan::Ready(c) => c,
        Plan::Scan(task) | Plan::Commands(_, task) => task(),
    }
}

pub(crate) fn plan(line: &str, cursor: usize, state: &ShellState) -> Plan {
    let chars: Vec<char> = line.chars().collect();
    let cursor = cursor.min(chars.len());

    // The word under the cursor begins after the last delimiter.
    let word_start = chars[..cursor]
        .iter()
        .rposition(|c| c.is_whitespace() || matches!(c, '|' | '&' | ';' | '(' | '<' | '>'))
        .map(|i| i + 1)
        .unwrap_or(0);
    let word: String = chars[word_start..cursor].iter().collect();

    // Tokens preceding the word (for context).
    let prefix: String = chars[..word_start].iter().collect();
    let prev_tokens: Vec<String> = prefix.split_whitespace().map(str::to_string).collect();
    let in_command_position = prev_tokens
        .last()
        .map(|t| matches!(t.as_str(), "|" | "&&" | "||" | ";" | "("))
        .unwrap_or(prev_tokens.is_empty());

    // $VAR completion.
    if word.starts_with('$') {
        return Plan::Ready(Completion {
            start: word_start,
            candidates: variable_candidates(state, VariableCompletionStyle::DollarPrefixed),
        });
    }

    // Redirection target -> files.
    let after_redirect = prefix.trim_end().ends_with(['>', '<']);

    if !after_redirect {
        if let Some(context) = assignment_value_context(&prev_tokens, &word, in_command_position) {
            return Plan::Ready(Completion {
                start: word_start + context.value_start,
                candidates: assignment_value_candidates(state, &context.name),
            });
        }
    }

    if in_command_position && !word.contains('/') && !after_redirect {
        let mut candidates = command_candidates(state);
        let cached = state.cached_command_names();
        let ready = cached.is_none().then(|| Completion {
            start: word_start,
            candidates: candidates.clone(),
        });
        let merge = move |names: std::sync::Arc<Vec<String>>| {
            let seen: BTreeSet<_> = candidates.iter().map(|c| c.value.clone()).collect();
            candidates.extend(
                names
                    .iter()
                    .filter(|n| !seen.contains(*n))
                    .map(|n| Candidate::new(n, CandidateKind::Command)),
            );
            Completion {
                start: word_start,
                candidates,
            }
        };
        if let Some(names) = cached {
            return Plan::Ready(merge(names));
        }
        let scan = state.command_scan();
        return Plan::Commands(
            ready.expect("no cached command index"),
            Box::new(move || merge(scan())),
        );
    }

    // Programmable completion: a `complete -W` word list registered for this
    // command supplies the argument candidates.
    if !after_redirect {
        if let Some(cmd) = prev_tokens.first() {
            if let Some(words) = state.completion_spec(cmd) {
                let candidates = words
                    .iter()
                    .map(|w| match w.split_once(':') {
                        // `word:description` lets specs carry descriptions.
                        Some((value, desc)) if !desc.is_empty() => {
                            Candidate::new(value, CandidateKind::Command).with_description(desc)
                        }
                        _ => Candidate::new(w.clone(), CandidateKind::Command),
                    })
                    .collect();
                return Plan::Ready(Completion {
                    start: word_start,
                    candidates,
                });
            }
        }
    }

    if !after_redirect && completes_bare_variable_name(&prev_tokens, &word) {
        let style = if assignment_name_context(&prev_tokens) {
            VariableCompletionStyle::AssignmentName
        } else {
            VariableCompletionStyle::BareName
        };
        return Plan::Ready(Completion {
            start: word_start,
            candidates: variable_candidates(state, style),
        });
    }

    let git = prev_tokens.first().map(String::as_str) == Some("git") && !after_redirect;
    if git && git_subcommand_index(&prev_tokens).is_none() {
        return Plan::Ready(Completion {
            start: word_start,
            candidates: git_subcommands(),
        });
    }
    let branches = git
        && git_subcommand_index(&prev_tokens).is_some_and(|i| {
            matches!(
                prev_tokens[i].as_str(),
                "checkout" | "switch" | "merge" | "rebase" | "branch" | "log" | "diff" | "reset"
            )
        });
    let dirs_only = matches!(prev_tokens.last().map(String::as_str), Some("cd" | "pushd"));
    let (prefix, file_start) = split_path(&chars, word_start, cursor);
    let dir = candidate_directory(state, &prefix);
    let cwd = state.cwd().to_owned();
    Plan::Scan(Box::new(move || {
        if branches {
            let branches = agsh_index::git_branches(&cwd);
            if !branches.is_empty() {
                return Completion {
                    start: word_start,
                    candidates: branches
                        .into_iter()
                        .take(8192)
                        .map(|name| Candidate::new(name, CandidateKind::Branch))
                        .collect(),
                };
            }
        }
        Completion {
            start: file_start,
            candidates: path_candidates(&dir, dirs_only),
        }
    }))
}

/// Filter `candidates` by `word` and return indices ranked best-first. Prefix
/// matches rank above subsequence matches; original order breaks ties.
pub fn filter_rank(candidates: &[Candidate], word: &str) -> Vec<usize> {
    if word.is_empty() {
        return (0..candidates.len()).collect();
    }
    let needle = word.to_lowercase();
    let mut scored: Vec<(i64, usize)> = Vec::new();
    for (i, cand) in candidates.iter().enumerate() {
        let hay = cand.value.to_lowercase();
        if let Some(score) = match_score(&needle, &hay) {
            scored.push((score, i));
        }
    }
    // Stable: higher score first, original index for ties.
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, i)| i).collect()
}

/// Prefix matches score highest; then contiguous/word-boundary subsequence.
fn match_score(needle: &str, hay: &str) -> Option<i64> {
    if hay.starts_with(needle) {
        return Some(10_000 - hay.len() as i64);
    }
    // Subsequence with bonuses.
    let n: Vec<char> = needle.chars().collect();
    let h: Vec<char> = hay.chars().collect();
    let mut ni = 0;
    let mut score = 0i64;
    let mut prev: Option<usize> = None;
    for (hi, &hc) in h.iter().enumerate() {
        if ni >= n.len() {
            break;
        }
        if hc == n[ni] {
            score += 10;
            if let Some(p) = prev {
                if hi == p + 1 {
                    score += 8;
                }
            }
            if hi == 0 || matches!(h.get(hi.wrapping_sub(1)), Some('/' | '-' | '_' | '.')) {
                score += 6;
            }
            prev = Some(hi);
            ni += 1;
        }
    }
    (ni == n.len()).then_some(score - h.len() as i64 / 4)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VariableCompletionStyle {
    BareName,
    AssignmentName,
    DollarPrefixed,
}

fn variable_candidates(state: &ShellState, style: VariableCompletionStyle) -> Vec<Candidate> {
    let mut names: BTreeSet<String> = state.vars().keys().cloned().collect();
    if matches!(style, VariableCompletionStyle::AssignmentName) {
        names.extend(assignment_names_from_history(state));
        names.retain(|name| is_variable_name(name));
    }
    names
        .into_iter()
        .map(|n| {
            let value = match style {
                VariableCompletionStyle::BareName => n,
                VariableCompletionStyle::AssignmentName => format!("{n}="),
                VariableCompletionStyle::DollarPrefixed => format!("${n}"),
            };
            let candidate = Candidate::new(value, CandidateKind::Variable);
            if matches!(style, VariableCompletionStyle::AssignmentName) {
                candidate.without_append_space()
            } else {
                candidate
            }
        })
        .collect()
}

fn completes_bare_variable_name(prev_tokens: &[String], word: &str) -> bool {
    if word.starts_with('-') || word.contains(['=', '/', '$']) {
        return false;
    }
    matches!(
        prev_tokens.first().map(String::as_str),
        Some("export" | "unset" | "readonly" | "declare" | "typeset" | "local")
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AssignmentValueContext {
    name: String,
    value_start: usize,
}

fn assignment_value_context(
    prev_tokens: &[String],
    word: &str,
    in_command_position: bool,
) -> Option<AssignmentValueContext> {
    let (name, _) = parse_assignment_word(word)?;
    if !is_assignment_value_context(prev_tokens, in_command_position) {
        return None;
    }
    Some(AssignmentValueContext {
        value_start: name.chars().count() + 1,
        name: name.to_string(),
    })
}

fn is_assignment_value_context(prev_tokens: &[String], in_command_position: bool) -> bool {
    if assignment_name_context(prev_tokens) {
        return true;
    }
    in_command_position
        || prev_tokens
            .iter()
            .all(|token| parse_assignment_word(token).is_some())
}

fn assignment_name_context(prev_tokens: &[String]) -> bool {
    prev_tokens
        .first()
        .is_some_and(|cmd| assignment_value_builtin(cmd))
}

fn assignment_value_builtin(command: &str) -> bool {
    matches!(
        command,
        "export" | "readonly" | "declare" | "typeset" | "local"
    )
}

fn assignment_value_candidates(state: &ShellState, name: &str) -> Vec<Candidate> {
    if state.is_private() || agsh_exec::is_sensitive_env_name(name) {
        return Vec::new();
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for command in state
        .history_recent(HISTORY_ASSIGNMENT_SCAN)
        .into_iter()
        .rev()
    {
        let mut values = assignment_values_from_history_line(&command, name);
        values.reverse();
        for value in values {
            if value.is_empty() || !seen.insert(value.clone()) {
                continue;
            }
            out.push(Candidate::new(value, CandidateKind::Value));
            if out.len() >= MAX_VALUE_CANDIDATES {
                return out;
            }
        }
    }
    if let Some(value) = state.lookup(name) {
        let quoted = shell_quote_value(value);
        if seen.insert(quoted.clone()) {
            out.push(Candidate::new(quoted, CandidateKind::Value));
        }
    }
    out
}

fn assignment_names_from_history(state: &ShellState) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for command in state.history_recent(HISTORY_ASSIGNMENT_SCAN) {
        names.extend(assignment_names_from_history_line(&command));
    }
    names
}

fn assignment_values_from_history_line(line: &str, name: &str) -> Vec<String> {
    let Ok(tokens) = lex(line) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut command: Option<&str> = None;
    let mut command_position = true;
    for token in &tokens {
        if token.quote == agsh_core::QuoteKind::None && is_command_separator(&token.text) {
            command = None;
            command_position = true;
            continue;
        }

        if command_position {
            if let Some((candidate_name, value)) = raw_assignment_value(line, token) {
                if candidate_name == name {
                    out.push(value);
                }
                continue;
            }
            command = Some(token.text.as_str());
            command_position = false;
            continue;
        }

        if command.is_some_and(assignment_value_builtin) {
            if let Some((candidate_name, value)) = raw_assignment_value(line, token) {
                if candidate_name == name {
                    out.push(value);
                }
            }
        }
    }
    out
}

fn assignment_names_from_history_line(line: &str) -> BTreeSet<String> {
    let Ok(tokens) = lex(line) else {
        return BTreeSet::new();
    };
    let mut names = BTreeSet::new();
    let mut command: Option<&str> = None;
    let mut command_position = true;
    for token in &tokens {
        if token.quote == agsh_core::QuoteKind::None && is_command_separator(&token.text) {
            command = None;
            command_position = true;
            continue;
        }

        if command_position {
            if let Some((name, _)) = parse_assignment_word(&token.text) {
                names.insert(name.to_string());
                continue;
            }
            command = Some(token.text.as_str());
            command_position = false;
            continue;
        }

        if command.is_some_and(assignment_value_builtin) {
            if let Some((name, _)) = parse_assignment_word(&token.text) {
                names.insert(name.to_string());
            }
        }
    }
    names
}

fn raw_assignment_value(line: &str, token: &Token) -> Option<(String, String)> {
    let (name, _) = parse_assignment_word(&token.text)?;
    let raw = line.get(token.span.start..token.span.end)?;
    let (_, raw_value) = raw.split_once('=')?;
    Some((name.to_string(), raw_value.to_string()))
}

fn parse_assignment_word(word: &str) -> Option<(&str, &str)> {
    let (name, value) = word.split_once('=')?;
    is_variable_name(name).then_some((name, value))
}

fn is_variable_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c == '_' || c.is_ascii_alphabetic() => {}
        _ => return false,
    }
    chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

fn is_command_separator(token: &str) -> bool {
    matches!(token, ";" | "&&" | "||" | "|" | "&")
}

fn shell_quote_value(value: &str) -> String {
    if value.is_empty() {
        return "''".to_string();
    }
    if value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "-_./:@%+=".contains(c))
    {
        return value.to_string();
    }
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// One-line descriptions for builtins, shown in the completion dropdown.
fn builtin_description(name: &str) -> Option<&'static str> {
    Some(match name {
        "cd" => "change the working directory",
        "pwd" => "print the working directory",
        "echo" => "write arguments to stdout",
        "printf" => "format and print arguments",
        "export" => "set environment variables",
        "unset" => "remove variables or functions",
        "alias" => "define or list aliases",
        "unalias" => "remove aliases",
        "source" | "." => "run a script in the current shell",
        "eval" => "evaluate arguments as a command",
        "exec" => "replace the shell with a command",
        "exit" => "exit the shell",
        "return" => "return from a function",
        "read" => "read a line into variables",
        "test" | "[" => "evaluate a conditional expression",
        "[[" => "evaluate an extended conditional",
        "declare" | "typeset" => "declare variables and attributes",
        "local" => "declare function-local variables",
        "readonly" => "mark variables read-only",
        "trap" => "run a command on a signal",
        "jobs" => "list background jobs",
        "fg" => "resume a job in the foreground",
        "bg" => "resume a job in the background",
        "kill" => "send a signal to a process",
        "wait" => "wait for background jobs",
        "shift" => "shift positional parameters",
        "getopts" => "parse positional options",
        "type" => "describe how a name is resolved",
        "command" => "run a command bypassing functions",
        "shopt" => "toggle shell options",
        "complete" => "define programmable completions",
        "agmath" => "evaluate floating-point arithmetic",
        "agview" => "render a file for the terminal (markdown, code, images, …)",
        "agpatch" => "apply a structured patch",
        "agz" | "agjump" => "jump to a frecent directory",
        "agtrace" => "inspect captured command output",
        "agtrust" => "manage agsh trust decisions",
        "agcontext" => "show project/session context for agents",
        "agenv" => "view/set exported env vars; restore past exports from history",
        "confine" => "restrict a command to an allowlist (agent guardrail)",
        "mode" => "show or set session default modes (e.g. mode:output compact)",
        "mode:output" => "set the session default output mode",
        "mode:intercept" => "route the agent's shells through agsh (compact:deep, off)",
        "agjob" => "run a command in the background with captured output",
        "sessions" => "list/resume Claude & Codex sessions for this folder",
        "history" => "search, inspect, and navigate command history",
        "umask" => "set the file-creation mask",
        "hash" => "remember or forget command locations",
        "set" => "set shell options and positionals",
        _ => return None,
    })
}

fn command_candidates(state: &ShellState) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();

    for name in agsh_exec::builtins::builtin_names() {
        if seen.insert(name.to_string()) {
            let cand = Candidate::new(*name, CandidateKind::Builtin);
            out.push(match builtin_description(name) {
                Some(desc) => cand.with_description(desc),
                None => cand,
            });
        }
    }
    for name in state.aliases().keys() {
        if seen.insert(name.clone()) {
            out.push(Candidate::new(name.clone(), CandidateKind::Alias));
        }
    }
    for name in state.functions().keys() {
        if seen.insert(name.clone()) {
            out.push(Candidate::new(name.clone(), CandidateKind::Function));
        }
    }
    // Recent history commands, most-recent first. Skip multiline commands
    // (e.g. heredocs): they can't be inline-completed into a single-line buffer
    // and would break the dropdown layout.
    for cmd in state.history_recent(300).into_iter().rev() {
        if cmd.contains('\n') || cmd.contains('\r') || agsh_exec::sensitive_assignment(&cmd) {
            continue;
        }
        if seen.insert(cmd.clone()) {
            out.push(Candidate::new(cmd, CandidateKind::History));
        }
    }
    out
}

fn git_subcommands() -> Vec<Candidate> {
    const SUBS: &[&str] = &[
        "add",
        "branch",
        "checkout",
        "cherry-pick",
        "clone",
        "commit",
        "diff",
        "fetch",
        "init",
        "log",
        "merge",
        "pull",
        "push",
        "rebase",
        "remote",
        "reset",
        "restore",
        "show",
        "stash",
        "status",
        "switch",
        "tag",
    ];
    SUBS.iter()
        .map(|s| Candidate::new(*s, CandidateKind::Command))
        .collect()
}

/// Find the git subcommand token in `tokens` (`tokens[0] == "git"`), skipping global
/// options AND the arguments they consume. Returns `None` when the subcommand hasn't
/// been typed yet. Fixes the `git -C /path status` case where `-C`'s path argument
/// (not `-`-prefixed) was previously misread as the subcommand.
fn git_subcommand_index(tokens: &[String]) -> Option<usize> {
    // Global git options that take a SEPARATE argument (the next token).
    const TAKES_ARG: &[&str] = &[
        "-C",
        "-c",
        "--git-dir",
        "--work-tree",
        "--namespace",
        "--super-prefix",
        "--exec-path",
        "--config-env",
    ];
    let mut i = 1;
    while i < tokens.len() {
        let token = tokens[i].as_str();
        if let Some(rest) = token.strip_prefix('-') {
            if rest.is_empty() {
                // A bare "-" is not an option; treat as the (unusual) subcommand.
                return Some(i);
            }
            // `--opt=value` / `-cname=val` carry their argument inline: skip one.
            // A flag that takes a separate argument skips this token AND the next.
            if !token.contains('=') && TAKES_ARG.contains(&token) {
                i += 2;
            } else {
                i += 1;
            }
        } else {
            return Some(i);
        }
    }
    None
}

/// Split a path word into (directory-prefix-to-read, char index where the bare
/// filename being completed begins).
fn split_path(chars: &[char], word_start: usize, cursor: usize) -> (String, usize) {
    let word: String = chars[word_start..cursor].iter().collect();
    match word.rfind('/') {
        Some(idx) => {
            // dir prefix includes through the '/'
            let dir = word[..=idx].to_string();
            // file_start = word_start + char-count of dir prefix
            let file_start = word_start + dir.chars().count();
            (dir, file_start)
        }
        None => (String::new(), word_start),
    }
}

fn candidate_directory(state: &ShellState, dir_prefix: &str) -> std::path::PathBuf {
    // Resolve the directory to read, honoring ~ and relative paths.
    let read_path = if dir_prefix.is_empty() {
        state.cwd().to_path_buf()
    } else {
        let expanded = if let Some(rest) = dir_prefix.strip_prefix("~/") {
            if let Some(home) = state.lookup("HOME") {
                std::path::PathBuf::from(home).join(rest)
            } else {
                std::path::PathBuf::from(dir_prefix)
            }
        } else {
            let p = std::path::PathBuf::from(dir_prefix);
            if p.is_absolute() {
                p
            } else {
                state.cwd().join(p)
            }
        };
        expanded
    };

    read_path
}

fn path_candidates(read_path: &std::path::Path, dirs_only: bool) -> Vec<Candidate> {
    let Ok(entries) = std::fs::read_dir(read_path) else {
        return Vec::new();
    };
    let mut dirs: Vec<Candidate> = Vec::new();
    let mut files: Vec<Candidate> = Vec::new();
    let mut bytes = 0;
    for entry in entries.take(8192).flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        bytes += name.len();
        if bytes > 1024 * 1024 {
            break;
        }
        if name.chars().any(char::is_control) {
            continue;
        }
        if name.starts_with('.') {
            continue; // skip dotfiles unless explicitly requested (future)
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir {
            dirs.push(Candidate::new(format!("{name}/"), CandidateKind::Dir));
        } else if !dirs_only {
            files.push(Candidate::new(name, CandidateKind::File));
        }
    }
    dirs.sort_by_key(|c| c.value.clone());
    files.sort_by_key(|c| c.value.clone());
    dirs.extend(files);
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;
    use agsh_exec::ShellState;

    fn toks(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn git_subcommand_index_skips_flag_arguments() {
        // Still completing the subcommand.
        assert_eq!(git_subcommand_index(&toks(&["git"])), None);
        assert_eq!(git_subcommand_index(&toks(&["git", "-C", "/path"])), None);
        assert_eq!(git_subcommand_index(&toks(&["git", "-p"])), None);
        // Subcommand present — the fix: `-C /path` no longer misreads /path.
        assert_eq!(git_subcommand_index(&toks(&["git", "status"])), Some(1));
        assert_eq!(
            git_subcommand_index(&toks(&["git", "-C", "/path", "status"])),
            Some(3)
        );
        assert_eq!(
            git_subcommand_index(&toks(&["git", "--git-dir=/foo", "log"])),
            Some(2)
        );
        assert_eq!(
            git_subcommand_index(&toks(&["git", "-p", "-C", "/x", "commit"])),
            Some(4)
        );
    }

    #[test]
    fn filter_ranks_prefix_first() {
        let cands = vec![
            Candidate::new("cargo", CandidateKind::Command),
            Candidate::new("scratch-cat", CandidateKind::File),
            Candidate::new("cat", CandidateKind::Command),
        ];
        let ranked = filter_rank(&cands, "cat");
        // "cat" (prefix) and "cargo"? no — needle "cat": "cat" prefix, "cargo" no
        // prefix but subseq c-a..t? cargo has c,a,r,g,o -> no 't'. So only cat +
        // scratch-cat (subseq). cat (prefix) ranks first.
        assert_eq!(cands[ranked[0]].value, "cat");
    }

    #[test]
    fn delayed_provider_does_not_block_or_publish_after_cancellation() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (finished, done) = std::sync::mpsc::channel();
        let request = dispatch(move || {
            rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
            finished.send(()).unwrap();
            Completion {
                start: 0,
                candidates: vec![],
            }
        })
        .unwrap();
        assert!(request.try_recv().is_err());
        drop(request);
        tx.send(()).unwrap();
        done.recv_timeout(std::time::Duration::from_secs(3))
            .unwrap();
    }

    #[test]
    fn command_position_includes_builtins() {
        let state = ShellState::from_current_process();
        let c = complete("ec", 2, &state);
        assert_eq!(c.start, 0);
        assert!(c.candidates.iter().any(|c| c.value == "echo"));
    }

    #[test]
    fn dollar_variable_completion_replaces_the_dollar_word() {
        let mut state = ShellState::from_current_process();
        state.set_var("MONGO_USER", "user");
        state.export_var("MONGO_URI", "mongodb://localhost");

        let c = complete("echo $MONGO_", "echo $MONGO_".chars().count(), &state);

        assert_eq!(c.start, "echo ".chars().count());
        assert!(c.candidates.iter().any(|c| c.value == "$MONGO_USER"));
        assert!(c.candidates.iter().any(|c| c.value == "$MONGO_URI"));
    }

    #[test]
    fn export_completes_bare_variable_names() {
        let mut state = ShellState::from_current_process();
        state.set_var("MONGO_USER", "user");
        state.export_var("MONGO_URI", "mongodb://localhost");

        let c = complete("export MONGO_", "export MONGO_".chars().count(), &state);

        assert_eq!(c.start, "export ".chars().count());
        assert!(c
            .candidates
            .iter()
            .any(|c| c.value == "MONGO_USER=" && c.kind == CandidateKind::Variable));
        assert!(c
            .candidates
            .iter()
            .any(|c| c.value == "MONGO_URI=" && c.kind == CandidateKind::Variable));
        assert!(!c.candidates.iter().any(|c| c.value == "$MONGO_USER"));
        assert!(c
            .candidates
            .iter()
            .filter(|c| c.value == "MONGO_USER=")
            .all(|c| !c.append_space));
    }

    #[test]
    fn unset_completes_bare_variable_names_without_assignment_equals() {
        let mut state = ShellState::from_current_process();
        state.set_var("MONGO_USER", "user");

        let c = complete("unset MONGO_", "unset MONGO_".chars().count(), &state);

        assert_eq!(c.start, "unset ".chars().count());
        assert!(c
            .candidates
            .iter()
            .any(|c| c.value == "MONGO_USER" && c.kind == CandidateKind::Variable));
        assert!(!c.candidates.iter().any(|c| c.value == "MONGO_USER="));
    }

    #[test]
    fn programmable_completion_precedes_bare_variable_context() {
        let mut state = ShellState::from_current_process();
        state.set_var("MONGO_USER", "user");
        state.register_completion_spec("export", vec!["MONGO_CUSTOM".to_string()]);

        let c = complete("export MONGO_", "export MONGO_".chars().count(), &state);

        assert!(c
            .candidates
            .iter()
            .any(|c| c.value == "MONGO_CUSTOM" && c.kind == CandidateKind::Command));
        assert!(!c
            .candidates
            .iter()
            .any(|c| c.value == "MONGO_USER" && c.kind == CandidateKind::Variable));
    }

    #[test]
    fn credentials_are_never_suggested_from_history_or_the_environment() {
        let mut state = ShellState::from_current_process();
        state.export_var("BUILD_API_KEY", "environment-secret");
        state.record_history("export BUILD_API_KEY=old-secret");
        assert!(assignment_value_candidates(&state, "BUILD_API_KEY").is_empty());
        assert_eq!(state.history_suggest("export BUILD_API_KEY="), None);
        state.record_history("true;export API_TOKEN=old-secret");
        assert!(!command_candidates(&state)
            .iter()
            .any(|c| c.value.contains("old-secret")));
    }

    #[test]
    fn export_assignment_value_completion_uses_recent_history_values() {
        let mut state = ShellState::from_current_process();
        state.unset("A");
        state.record_history("export A=1");
        state.record_history("export A=2");

        let c = complete("export A=", "export A=".chars().count(), &state);

        assert_eq!(c.start, "export A=".chars().count());
        let values: Vec<&str> = c
            .candidates
            .iter()
            .filter(|c| c.kind == CandidateKind::Value)
            .map(|c| c.value.as_str())
            .collect();
        assert_eq!(values, vec!["2", "1"]);
    }

    #[test]
    fn export_completion_supports_variable_then_value_tabs() {
        let mut state = ShellState::from_current_process();
        state.set_var("A", "2");
        state.record_history("export A=1");
        state.record_history("export A=2");

        let name = complete("export A", "export A".chars().count(), &state);
        assert!(name
            .candidates
            .iter()
            .any(|c| { c.value == "A=" && c.kind == CandidateKind::Variable && !c.append_space }));

        let value = complete("export A=", "export A=".chars().count(), &state);
        let values: Vec<&str> = value
            .candidates
            .iter()
            .filter(|c| c.kind == CandidateKind::Value)
            .map(|c| c.value.as_str())
            .collect();
        assert_eq!(values, vec!["2", "1"]);
    }

    #[test]
    fn export_assignment_value_completion_preserves_quoted_history_value() {
        let state = ShellState::from_current_process();
        state.record_history("export A=\"hello world\"");

        let c = complete("export A=", "export A=".chars().count(), &state);

        assert!(c
            .candidates
            .iter()
            .any(|c| c.value == "\"hello world\"" && c.kind == CandidateKind::Value));
        assert!(!c
            .candidates
            .iter()
            .any(|c| c.value == "hello world" && c.kind == CandidateKind::Value));
    }

    #[test]
    fn export_assignment_value_completion_falls_back_to_current_value() {
        let mut state = ShellState::from_current_process();
        state.set_var("A", "hello world");

        let c = complete("export A=", "export A=".chars().count(), &state);

        assert_eq!(c.start, "export A=".chars().count());
        assert!(c
            .candidates
            .iter()
            .any(|c| c.value == "'hello world'" && c.kind == CandidateKind::Value));
    }

    #[test]
    fn export_variable_name_completion_uses_history_names() {
        let state = ShellState::from_current_process();
        state.record_history("export API_TOKEN=old");

        let c = complete("export API_", "export API_".chars().count(), &state);

        assert!(c
            .candidates
            .iter()
            .any(|c| c.value == "API_TOKEN=" && c.kind == CandidateKind::Variable));
    }

    #[test]
    fn bare_variable_completion_is_limited_to_variable_builtins() {
        let mut state = ShellState::from_current_process();
        state.set_var("MONGO_USER", "user");

        let c = complete("echo MONGO_", "echo MONGO_".chars().count(), &state);

        assert!(!c
            .candidates
            .iter()
            .any(|c| c.value == "MONGO_USER" && c.kind == CandidateKind::Variable));
    }

    #[test]
    fn excludes_multiline_history_candidates() {
        let state = ShellState::from_current_process();
        state.record_history("cat <<EOF\nline1\nline2\nEOF");
        state.record_history("echo single-line");
        let c = complete("ec", 2, &state);
        // No candidate value may contain a newline (would break the dropdown).
        assert!(c.candidates.iter().all(|cand| !cand.value.contains('\n')));
    }

    #[test]
    fn cd_completes_dirs_only() {
        let state = ShellState::from_current_process();
        let c = complete("cd ", 3, &state);
        assert!(c.candidates.iter().all(|c| c.kind == CandidateKind::Dir));
    }

    #[test]
    fn path_split_keeps_subdir() {
        let chars: Vec<char> = "cat src/ma".chars().collect();
        let (dir, start) = split_path(&chars, 4, 10);
        assert_eq!(dir, "src/");
        assert_eq!(start, 8); // after "src/"
    }
}
