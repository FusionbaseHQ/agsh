# Shell feature parity and possible roadmap

**Research only, December 2026.** The twelve ideas here are proposals. None
were implemented as part of milestones 3 and 4. Each row is an independent
change with a first acceptance test. Start with work that improves existing
development scripts and ordinary terminal sessions. Require an explicit action
for a data viewer, a new storage backend or any AI capability.

## What agsh already does

- [Command execution](../crates/agsh-exec/src/executor.rs) supports raw
  streams, external programs and `pipefail`. [Jobs](../crates/agsh-exec/src/state/jobs.rs)
  retain stop and exit state. A job that is still running under `keep` and
  [state recovery after a crash](SESSIONS.md) solve different problems.
- [Builtins](../crates/agsh-exec/src/builtins.rs) include `wait` by job or PID,
  word-list completion via `complete -W`, abbreviations and `agz` directory
  ranking. [Completion](../crates/agsh-tty/src/complete.rs) already provides
  candidates and descriptions. The [editor](../crates/agsh-tty/src/editor.rs)
  has a history picker with directory, workspace, session and failure scopes.
- [History](../crates/agsh-store/src/history.rs) is file-backed with an
  in-memory search view. [Rendering](../crates/agsh-render/src/) can display
  JSON. Neither needs to change the meaning of `|`, `>` or command substitution.

## First candidates

| Order | Reference and gap | Smallest useful change | First acceptance test |
| --- | --- | --- | --- |
| 1 | [Bash job waiting](https://man7.org/linux/man-pages/man1/bash.1.html) supports waiting for the next child and assigning its identifier. agsh currently waits for all jobs or named operands in order. | Add `wait -n` first, then `-p name` on top of the same completion queue. CI scripts could start lint and tests together, report whichever finishes first and retain the other status. | Start two jobs behind separate gates, release the second with exit 7 and check its PID, exit code and the remaining wait. Compare with a Bash version supporting both flags. |
| 2 | [fish completion inheritance](https://fishshell.com/docs/current/cmds/complete.html) lets wrappers borrow another command’s candidates. agsh word lists require duplication. | Let a user declare that a wrapper such as `g` completes like `git`. Reuse the async provider and its descriptions. | Compare branch suggestions and quoting for both names. A cycle in two wrappers must return immediately. Never invoke the wrapper while completing. |
| 3 | [fish abbreviations](https://fishshell.com/docs/current/cmds/abbr.html) support command context and cursor placement. agsh stores simple name and value pairs. | Add a separate interactive template option for inserting `git commit -m ""` with the caret between quotes. Expand visibly before Enter. | Verify insertion, undo and literal pasting in a PTY. The same text in a script, a quoted argument and `-c` stays unchanged. |
| 4 | [Elvish location mode](https://elv.sh/ref/edit.html) supports pinned and hidden directories and workspace groups. `agz` chooses a ranked match. | Give `agz` an explicit picker for ambiguous project names. Start with a directory list and cancellation, then add user-defined pins. | Two repositories named `api` are distinguishable. Escape leaves `PWD` unchanged. Private sessions never query saved paths. |
| 5 | [Zsh keymaps](https://zsh.sourceforge.io/Doc/Release/Zsh-Line-Editor.html) expose named editing actions and bindings. agsh has fixed key handling. | Extend roadmap E3 with declarative bindings to existing editor actions. Start with Emacs-compatible shortcuts and a way to list conflicts. Add vi modes as a separate proposal. | An overridden key changes only the chosen action. Bracketed paste and Ctrl-C still work, and the empty configuration matches current PTY fixtures. |

## Second group

| Order | Reference and gap | Smallest useful change | First acceptance test |
| --- | --- | --- | --- |
| 6 | [Zsh completion styles](https://zsh.sourceforge.io/Doc/Release/Completion-System.html) can sequence matchers and order categories. agsh lacks user-controlled per-command precedence. | Re-rank one already collected candidate set, preferring exact prefixes before optional case folding or approximate matches. Allow a repository tool to prefer branches over files. | A file and branch share a name. Both remain selectable and a fallback match never repeats a slow provider call. |
| 7 | [fish function editing](https://fishshell.com/docs/current/cmds/funced.html) supports editing a live function with a configured editor. agsh users can define functions and source files. | Add explicit edit and syntax validation for one function, using a private temporary file. Saving a definition to disk is a separate action. | Cancel or supply a parse error and the prior function still works. A successful edit changes only that definition and never invokes the body. |
| 8 | [fish formatting](https://fishshell.com/docs/current/cmds/fish_indent.html) includes a check-only mode. agsh has a parser and highlighting but lacks a script formatter. | Prototype a check-only formatter for the supported grammar. Require preserved comments, quotes and source spans before offering writes. | Check a heredoc, a multiline function and an unknown construct. Formatting twice gives the same bytes. Decline unsupported syntax without edits or execution. |
| 9 | [Elvish editing modes](https://elv.sh/ref/edit.html) allow separate bindings for history, location and insert modes. agsh picker actions are fixed. | After item 5, expose named actions for history scope switching and inserting selected text. Keep a distinct action for execution. | Map Enter to insert inside the picker. Verify that selecting a command cannot execute it, while Enter at the main prompt still runs a line. |

## Experiments with an explicit adoption gate

| Order | Reference and gap | Experiment | Keep it only if |
| --- | --- | --- | --- |
| 10 | [Xonsh history backends](https://xon.sh/tutorial_hist.html) include SQLite and JSON. agsh already has bounded JSONL history and offline latency measurements. | Benchmark an optional indexed side store against the current search snapshot on a million commands, including several concurrent tabs. Preserve portable JSONL export. | Cold startup and first useful match improve on both platforms. Concurrent writes, interrupted migration, deletion and private mode are covered. No mandatory database at startup. |
| 11 | [Nushell pipelines](https://www.nushell.sh/book/pipelines.html) and [JSON conversion](https://www.nushell.sh/commands/docs/from_json.html) support structured queries. agsh displays structured files but normal pipelines carry bytes. | Try an explicit streaming JSONL selector for users inspecting test logs. Compare its value with simply using `jq`. Limit record size and report the exact failing line. | A large stream fits a fixed memory budget, malformed data fails predictably, and ordinary shell pipelines remain byte-identical. Drop the idea if external tools serve users just as well. |
| 12 | [Nushell explore](https://www.nushell.sh/commands/docs/explore.html) supports navigating data and returning a selection. agsh has a rich viewer. | Try a read-only table browser as an explicit `agview` action. Start with an existing JSON file and a copy-selection action. This can be tested independently of item 11. | Escape restores the prompt, resize preserves selection, control sequences are inert, and non-TTY use never opens a viewer or alters stdout. |

## Decision rules

1. Ship each candidate independently. Start with the first two because they
   benefit existing scripts and wrappers without changing normal command output.
2. Run differential tests for execution and PTY tests for editing. Compare
   latency against [the existing baselines](SHELL_PERFORMANCE.md). Include
   cancellation, slow directories, private sessions and noninteractive callers.
3. Keep Bash-like text execution as the baseline. Do not copy shell-specific
   grammars, implicit conversion, startup evaluators or plugin execution into
   the default path. No new capability should require an agent to rewrite a
   command. Evaluate any future observation format by task success, error
   recovery and time to completion alongside token count.
