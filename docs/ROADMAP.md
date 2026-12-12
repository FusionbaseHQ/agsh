# agsh roadmap for developers and agents

**The adoption test is whether developers choose agsh again tomorrow with
every AI feature off.** Start by making their existing projects work. Give
them a reason to return by making it easy to pick up interrupted work.
Keep the agent's usual shell and output by default.

This is a proposal for work after the 0.2 preview. The [implementation
review](IMPLEMENTATION_REVIEW.md) contains timings, source links and nine
reproducible cases (R1–R9). [Implementation status](IMPLEMENTATION_PLAN.md)
describes what ships today. The [milestone report](SHELL_PERFORMANCE.md)
records the shell changes and measurements for steps 1 and 2.
[Controlling work and project return](WORKFLOWS.md) records the verified
scope and remaining limits for steps 3 and 4. The [shell parity study](SHELL_PARITY.md)
lists twelve additional candidates from six projects. Those are proposals only.

## What to build first

The numbers give the release order. The lettered modules below group work
by subsystem. Each fix can ship as soon as its own tests pass.

| Milestone | What a developer should be able to do | Work | Evidence to publish |
| --- | --- | --- | --- |
| 1. Run an existing project | Start agsh in one tab, activate a Python environment, find the right tool, run tests and return to the parent shell. | A1, focused F1 fixes, B1 | R1 and R7–R9 pass. Verify raw output and the original agent runner. Publish baseline timings. |
| 2. Make editing responsive | Open a large repository, complete a path, paste a multiline command and edit a result from a long history without waiting on Git or the filesystem. | B2–B4, E2, E3 rendering | Meet the [interactive targets](#proposed-performance-targets) on reference machines. Show correct behavior under slow I/O, Unicode, rapid edits and resize. |
| 3. Control running work | Interrupt a pipeline, suspend an editor, resume it and get a working prompt back. | F1 launch tests, F2, D1 for the desktop | Pass the controlling-terminal tests on macOS and Ubuntu. Separately verify that Agents UI copies exactly what appeared on screen. |
| 4. Return to a project | Find yesterday's test command, reconnect to the same dev server or restore available shell state after a crash. | B3, E1, E4, existing `keep` and `resume` | Show a disconnect and a crash as separate cases. No duplicate server, unintended execution or disclosure of private session state. |

Begin the job-control tests, privacy and input bounds work early. They can
land independently of the performance work. A regression that loses data,
changes command effects, leaks private state or wedges the terminal takes
priority at any milestone. Desktop changes ship in the desktop repo.

### First five changes covered by the shell tests

1. **F1 · Fix `source` for multiline functions.** Add the [four-line R7
   fixture](IMPLEMENTATION_REVIEW.md#why-activation-failed). Test `source`,
   `.`, direct script, stdin and `-c`. Align function detection in the source
   reader with the parser. Verify activation, interpreter selection and
   deactivation using an offline virtual environment where available.
2. **A1 · Keep interactive settings out of automation.** Reproduce R1 with
   PTY stdout and null stdin. Select the invocation type before applying
   config. Test explicit overrides and raw bytes independently.
3. **F1 · Handle `cd --`.** Cover dash-prefixed and quoted names, `cd -`,
   `PWD` and `OLDPWD` on success and failure. Follow up separately with
   physical paths in `cd` and `pwd` (R8) and all matches in `type -a` (R9).
4. **B1 · Measure ordinary work.** Check in offline fixtures for an empty
   directory, a Git worktree and a 50k-entry history. Time from outside
   the shell. Include both packaging layouts and validate the results.
5. **B2 · Remove automatic Git status from one-shot history.** Prove zero
   status subprocesses for `-c true`. Publish the before/after numbers and
   check that explicit Git queries and interactive history still work.

### How to know people would switch

* **Make trying it reversible.** Demonstrate `agsh --norc --output raw` in
  one tab and `exit` back to the original shell. Explain history and journal
  storage before the trial. Offer a small, editable `agshrc` example and a
  guide for moving individual aliases, exports and key bindings. Leave the
  login shell, existing dotfiles, script interpreters and agent settings alone.
* **Test common development tasks.** Add offline projects to the
  [existing test suites](TESTING_STRATEGY.md). Use a Python environment,
  a Git worktree with spaces and symlinks, a local test runner that fails
  and a long-lived foreground process. Compare compatible shell fragments
  with Bash or `sh` on the same host. Verify bytes, status, PATH and file
  effects. Test interactive behavior in real PTYs. Keep full Cargo and npm
  project trials separate from CI when they need installed tools or packages.
* **Run a one-week voluntary trial on both platforms.** Include developers
  using ordinary terminals outside Agents UI. Have them try the same project
  in their usual shell and agsh, then choose freely. Record which tasks
  forced a switch back, how often people chose agsh again and which feature
  they missed on returning to their old shell. Ask for minimal reproductions
  with consent. Collect no command history or transcripts automatically.
* **Decide from the results.** Publish counts with the sample size, platform
  and unresolved blockers. Fix recurring reasons for switching back before
  adding new syntax. Keep the preview label while core scenarios fail.
  Measure preference among people who chose their shell freely. Count
  sessions launched by default in Agents UI separately.

### Give developers a reason to return

Make **returning to a project** the first feature to demonstrate. A developer
starts `keep -- npm run dev`, detaches with Ctrl-], closes the tab and comes
back later. They use `keep list` and `keep attach ID` to check the same
server, detach, then use Ctrl-R to scope history to the workspace and Tab
to edit a previous test command. These pieces already exist. Test this path
end to end with a local fixture that reports its identity and startup count.

If people struggle to find the right session, prototype one read-only view
of the current workspace. Group live kept jobs, recoverable shell state and
recent failures separately. Show the action each supports. Revalidate the
selection before attaching or restoring, and put recalled commands into the
editor. Opening the view never runs a command. Compare time and wrong-session
selections against using the existing commands across two similar projects.
Keep the prototype only if it helps. No AI, persistent output capture or
desktop integration is required for history or state recovery. Kept jobs
have their own [rotating logs](SESSIONS.md).

## Default behavior and opt-in controls

Choosing agsh for an Agents UI terminal leaves each agent's command runner
alone. If an agent invokes Bash, keep Bash, its flags and its command text.
agsh has its own parser and does not promise full Bash compatibility.

| User choice | What changes for the agent |
| --- | --- |
| No changes, including after an upgrade | The original runner returns its usual stdout, stderr and status. agsh adds no interception, summaries, token limits or output recording. |
| Choose agsh explicitly as the runner | agsh interprets the commands. Output stays raw. Show the compatibility limits before switching. |
| Open an optional summary in Timeline | Summarize available scrollback for the developer. Leave the agent's input unchanged. Label missing scrollback and never rerun the command. |
| Request compact or semantic output for one command | Transform only that result. The next command uses the previous setting. In agsh, `compact cargo test` and `semantic cargo test` are explicit requests. |
| Save an output preference for one agent | Show the active choice and scope. Provide a raw override and a reset. Other agents and scripts keep their settings. |

Keep interception, persistent traces, context sharing and agent access
separately opt-in. Never infer consent from an agent name, output length,
project file or PTY. Existing access controls, redaction requirements and
resource limits still apply. A choice of display format grants no extra access.

**Migration from 0.2.** The CLI defaults to raw. The [R1 regression
test](../tests/workflows/run.py) covers command strings, scripts and piped
input with a terminal attached.
Explicit capture modes currently persist raw traces by default when storage
is available. The [session model](../crates/agsh-agent/src/session.rs) and
[reserved agent setting](../crates/agsh-output/src/config.rs) currently say
`semantic`. Before enabling the new integration, make omitted agent settings
select ordinary output and no persistent capture. Preserve deliberate user
choices and test fresh installs, upgrades and reset.

### Optional releases

These features have their own acceptance tests. The four shell milestones
can ship without any of them.

| Order | Explicit choice | Modules | Ship when |
| --- | --- | --- | --- |
| 1. Inspect output | Request a summary, retain evidence separately and open the original diagnostic. | A2–A4, B5, C1–C2, E1 | Fix existing R2–R5 defects independently. For retained foreground output, the user can reach the failure even when a summary omits it. |
| 2. Compare or share | Compare two runs locally or preview a selected excerpt for a teammate or agent. | C3, D2–D3, F3 separately for background jobs | Nothing runs again or leaves the machine on its own. A missing trace or incomplete scan is visible. |
| 3. Delegate | Authorize a scoped operation for one agent. | G1–G6 | Isolation, authorization and cancellation pass on each advertised backend. Evaluate [task success](#evaluate-agent-task-success-before-token-savings) before recommending a different output mode. |

## A. Protect normal execution and make optional observations dependable

### A1 · Select the mode from the invocation

**Shell implemented · desktop verification pending.**
Classify interactive input, command string, script, piped script and internal
helper modes once. Apply interactive config only in the interactive loop with
terminal output. Keep explicit flags, environment selection and wrapper
precedence. Verify R1 with independently varied stdin/stdout TTYs, redirection,
`--norc` and script arguments. No implicit observation or OSC bytes in scripts.

**Default parity test.** Record the interpreter, argv, working directory,
stdout and stderr bytes, status, signals and file effects with the original
agent runner. Compare the same fixtures through Agents UI with every new
feature off, after a one-command opt-in and after reset. Include a Bash-only
construct, binary output, a long failing test, a pipeline and a redirect.
Require identical results and no new trace files or interception shims.

### A2 · Keep evidence reachable

**Start now · `agsh-exec`, `agsh-output`.** Carry original byte counts,
preview completeness and omitted ranges alongside each stream. Merge these
through compound commands, preserving the original offsets. Apply head/tail
selection once. Replace substring-based decisions about omitted output with
explicit reduction metadata. Conservatively attach a reference when coverage
is uncertain. Preserve the tiny compact path for fully displayed small output.

**Done when** R3 reports the true byte count, a partial preview and a usable
stdout reference whose bytes equal the fixture. Test repeated lines, two
streams, binary bytes, redirects, cutoff, storage off, quota and write failure.
An exact stored trace can coexist with a partial summary. Unavailable data
must carry a reason. No extra storage is enabled implicitly.

### A3 · Serialize once within a real budget

**Needs the coverage flags in A2 · `agsh-output`, protocol fixtures in `agsh-agent`.** Build a typed
observation with status, coverage and references before encoding. Reserve
space for required fields first, then the primary diagnostic, counts and
samples. Trim optional fields at valid boundaries. Use a minimal JSON
reference object on overflow, including a bounded command label. Keep
`lossless-ref` as its own CLI mode. Specify the minimum representable budget,
warn and clamp invalid CLI config before execution, and reject impossible
protocol requests before dispatch. Document or retire unused fallback knobs.

**Done when** R2, long argv, long paths, Unicode, escaping and all storage
states produce parseable JSON for every supported semantic observation. Check
the final serialized byte count including framing. Label the existing
`ceil(bytes / 4)` estimate as approximate. Separate transport byte limits
from model budgets. Preserve one-shot list chronology and mixed-mode output.
Consumers must use an explicit framed channel for whole-run events.

### A4 · Attribute failures to the right stage

**Needs A2–A3 · `agsh-exec`, `agsh-output`.** First disable ambiguous table
conversion or retain typed cells and independent stderr diagnostics. Next,
record stage order, output source, status, signal and the rule selecting the
pipeline result. Reuse the status data that feeds `PIPESTATUS`. Choose a
family parser only when the observed stream has an identifiable producer.

**Done when** R4 preserves the distinction between null, strings and numbers
and shows the stderr error. R5 names the failing stage. Test `pipefail`,
negation, early reader exit and redirection permutations. Unknown attribution
stays unknown. The shell's actual status always wins over a heuristic.

## B. Remove work from the interactive path

| Module and prerequisite | Smallest useful change | Acceptance test |
| --- | --- | --- |
| **B1 · Measure** · start now | Add a standard-library benchmark runner under `tests/perf`. Record build, OS, CPU, fixture size, samples, p50/p95, peak resident memory, process count and bytes written where available. Separate launch, Enter-to-first-byte, first prompt, command completion and steady-state throughput. | Reproduce the [local comparisons](IMPLEMENTATION_REVIEW.md#measurements) on macOS and Ubuntu. Include 0/1/100 MiB output, mixed pipelines and a populated worktree. Verify bytes and status on every run. No network or developer history. |
| **B2 · Git and startup** · B1 | In `agsh-exec::state` use a root/HEAD lookup or a valid cached snapshot for history. Skip optional probes for one-shot bookkeeping. Keep explicit `agcontext` accurate. Move broker hints off the first-input path and coalesce prompt refreshes by cwd and generation. Profile eager theme/config parsing separately. | Count zero automatic Git status subprocesses for `-c true`. Test cold, stale, detached HEAD, worktree, rapid `cd`, missing Git and a silent broker. Preserve history ordering and report unknown metadata honestly. |
| **B3 · History** · B1 | In `agsh-tty` and `agsh-store`, cache ranked row IDs by query, scope, mode and history generation. Repaint only visible rows on movement. Defer the full history load only if startup still misses the target, merging new entries by identity. | A Down arrow triggers zero searches or full-store clones. Compare rankings, deduplication counts, paging, editing and appends against today's results at 50k rows. |
| **B4 · Completion** · B1 | Serve builtins and cached suggestions immediately. Use bounded workers for PATH, directory and Git candidates. Cap entries, bytes and queued requests. Drop stale results by buffer generation, cwd and effective PATH. Share the advisory index with highlighting. Keep execution lookup authoritative. | A delayed provider cannot stall typing, Tab cancellation or Ctrl-C. Verify executable permissions, empty and relative PATH components, stale results and large directories. No project code runs during discovery. |
| **B5 · Trace cost** · A2, B1 | Instrument spool creation, sync, copy, pruning and publication separately. Try no-clobber publication of a single finished private spool on the same filesystem. Retain the segmented writer for mixed cases. Consolidate stale-spool scans. | Compare empty, full, concurrent and near-quota directories. Simulate interruption, disk full and name collisions. Preserve sync requirements, private permissions, shared quota, preflight and revalidation of both streams. Revert the fast path alone if it loses parity. |

### Proposed performance targets

Calibrate on stable runners first. Keep timing advisory on shared CI. Always
gate deterministic invariants such as byte equality, bounded counts and zero
foreground status probes.

| Metric | First target |
| --- | --- |
| Warm median `-c true` in an empty repository | Within 2 ms of the same build outside Git |
| 50k-entry history, p95 | First editable prompt under 30 ms, Ctrl-R under 10 ms, selection movement under 2 ms |
| Keystroke to repaint, p95 | Under 8 ms during slow completion, with no synchronous directory walks on the editor thread |
| Semantic capture with storage on | Reduce median overhead above raw by 30% on the tiny external fixture with identical retention guarantees |
| Raw process path | Investigate sustained regressions above 5% in large-stream throughput or 10% in startup p95 across three paired runs |

### Evaluate agent task success before token savings

The [R3 reproduction](IMPLEMENTATION_REVIEW.md#reproduced-behavior-to-turn-into-tests)
shows that a shorter response can omit the only error. It does not measure
how often an agent would fail to fix the issue.

1. Compare ordinary output, compact and semantic modes on identical clean
   checkouts. Hold the interpreter, model version, tools, task instructions,
   permissions and time budget fixed. Repeat each task with randomized order.
   Include debugging, source edits, exact JSON, diff review and large logs.
2. Score completed tasks using held-out tests and checks for unintended edits.
   Report paired wins and losses by task family and model, with uncertainty.
   Count retries, follow-up reads, time and total tokens per solved task,
   including any trace retrieval.
3. Keep a mode experimental where results regress or evidence is inconclusive.
   Publish the failures alongside any savings. Even a successful evaluation
   leaves the feature opt-in. Keep model evaluations separate from offline CI.

## C. Give users a command they can investigate

The first optional output feature is **Inspect failure**. A developer opts into
capture and retention, runs a test,
selects the failure in history, opens the exact stderr excerpt and shares a
redacted selection. After an edit, the next run highlights the one remaining
failure. The terminal version should work before adding a desktop button.

### C1 · Link history, observations and traces

**Needs A2–A4 · `agsh-core`, `agsh-exec`, `agsh-store`.** Give one submitted
line a run ID scoped to a session. Link it to the executed list items, their
stages and any kept job by explicit IDs. Reuse existing command IDs within a
process. Keep history compatible with older rows and support several items
per line. Start with a bounded in-memory index and add a versioned private
index only where retention is enabled.

| Information | Proposed source of truth |
| --- | --- |
| What ran | Run ID, parent, item sequence, stage, requested and effective mode, fallback reason. Keep source labels redacted for sharing. |
| What finished | Actual status, signal, elapsed time, terminal state and known stage results from the executor. |
| What was seen | Per-stream bytes observed, preview coverage, diagnostic ranges and whether counts cover all input. |
| What can be reopened | Stream handle, storage status, retained byte interval and expiry. Resolve at read time. A handle alone grants no permission. |

**Done when** a developer can select an earlier failed list item even if the
last one succeeded. Reopening an expired, disabled or truncated trace gives
an accurate explanation. PID reuse, concurrent shells and stale indexes
cannot silently select a different run. Raw mode keeps no new output by
default. Offer an explicit capture action for future runs.

### C2 · Jump from the summary to the failing bytes

**Needs C1 · `agsh-output`, `agsh-exec`.** Start with test and compiler
diagnostics. During capture, track a bounded number of raw byte ranges per
stream, with offsets calculated before ANSI removal or redaction. Incrementally
scan the middle too. Bound CPU, line length, pending UTF-8 fragments and
diagnostic count. If the scanner falls behind, preserve the raw drain and
mark the gap. Extend `agtrace` to show a selected range with context. Use a
redacted view for sharing and a separate explicit action for local raw bytes.

**Done when** the R3 diagnostic opens without rerunning the command. Test
chunk boundaries, carriage returns, duplicate text, binary output, partial
storage and secrets spanning chunks. Build an offline fixture corpus covering
Git, Cargo, pytest, search, noisy builds and generic failures. Measure how
often the primary failure is shown, how many bytes the reader needs next and
how often a trace lookup succeeds. Require all seeded primary failures to be
reachable when retained and zero false success labels. Track size savings
alongside these quality measures.

### C3 · Compare runs and prepare a handoff

**Needs C1–C2, E1 · local CLI first.** Offer two independent actions.

* **Compare with previous run** groups diagnostics by stable test name or
  tool, code, path and location. Show new, repeated and resolved failures.
  Require comparable scope and complete scans to mark a failure resolved.
  Disclose differing worktrees, commands and filters. Never infer that an
  edit caused an observed difference.
* **Share selected context** previews a byte-budgeted, redacted bundle of
  command status, relevant excerpts, optional tracked diff and next steps
  written by the user. Exclude environment values, absolute trace paths,
  unrelated history, provider transcripts and raw logs by default. Allow
  local copy or export only on request. Treat all output as untrusted data.

**Done when** three fixture runs with one new error, one fix and one partial
scan produce the expected comparison. A second person can identify the
failure from the exported excerpt without access to the first shell. Every
included field is visible before export. Nothing is sent automatically.

### Example interaction to prototype

The first line works today. The remaining lines are proposed extensions to
existing commands. Identifiers are illustrative and scoped to one session.

```sh
semantic cargo test
agtrace run_41 --failure 1 --context 8
agtrace compare run_41 run_42
agcontext --since run_41 --budget 1200 --preview
```

In this example, the developer already ran the tests again after editing.
`compare` reads those two results without executing anything. The context
preview includes only the selected run interval, new failures and authorized
excerpts. Missing evidence is labeled. This gives an agent returning to a
long task a small update without rereading the whole terminal session.

## D. Make Agents UI a first-class client

### D1 · Fix command blocks and verify packaging

**Start now · desktop plus independent agsh PTY fixtures.** Keep OSC 133 for
generic terminals. In the desktop repo, replay R6 and handle the actual
output start row and column. Include no trailing newline, blank first line,
wrapping, repeated B marks, ANSI, resize and scrollback eviction. Test other
shell integrations before changing shared offsets. Verify that a prompt-start
marker before `precmd` does not falsely signal readiness for agent input.

Separately, after B1, test both sidecar layouts. If the measured gain holds,
ship the matching helper under its expected sibling name, with both desktop
architectures, signing, version checks and an installed-app smoke test.
Retain the embedded fallback for standalone development binaries.

**Done when** the visible first and last lines agree with Timeline copy and
API output. Missing scrollback is labeled. Old clients and non-agsh shells
continue to work. A terminal marker never authorizes an operation.

### D2 · Add an optional local event channel

**Needs C1, D1, E1 · `agsh` plus desktop PTY backend.** Negotiate a versioned,
one-way channel when the host explicitly requests it. Start with IDs,
timestamps, status, mode and coverage. Keep the handle private to the shell
and host, closed across all child launches. Avoid encoding commands or
credentials in OSC. Use bounded queues, sequence numbers and gap reporting.
If disconnected or incompatible, display normal terminal blocks.

**Done when** split writes, reconnects, pasted escape sequences and a slow
client cannot create trusted execution records, duplicate commands, stall a
pipeline or alter stdout. A host without the channel continues using OSC.
Keep this feed informational. G handles privileged operations separately.

### D3 · Add actions to Timeline

**Needs D1 for scrollback, C2 and D2 for linked traces · desktop.** Start
with a user-requested summary of existing scrollback. Deliver **Inspect failure**, then **Compare**
and **Share selected context** after C3. Add a kept-job indicator with
explicit attach, tail and detach. Show a crashed session's recoverable state
separately. Ask before taking over another attachment. If a command has no
trace, show the available scrollback and its limits.

**Done when** a human can review one failed stage, copy a redacted excerpt
and reattach a kept process after closing a tab. No command is rerun, no
snapshot is restored and no broker is stopped as a side effect of viewing.

## E. Protect privacy and bound local work

| Module and prerequisite | Implementation steps | Acceptance test |
| --- | --- | --- |
| **E1 · Private sessions and retention** · start now | Document every writer and reader. Add a launch-time private session that disables agsh history reads/writes, journal, raw trace persistence, transcript lookup and command titles. Suppress sensitive assignment values in suggestions. Refuse persistent keep/logging in this mode. Separately implement opt-in `raw_retention` expiry alongside current count/byte caps and add storage inspection with deletion preview. | Seed canaries in args, environment and output. Inspect titles, history, completion, journals, traces and exports. Preserve local raw streams. Warn that child programs, terminal scrollback and host recordings have their own storage. Test clock changes, active readers, malformed names, symlinks and concurrent pruning. Announce retention migration before deleting existing data. |
| **E2 · Bounded input** · start now | Split into individual fixes for bracketed paste, transcript scanning, `peek` and recursive globs. Scan paste incrementally, discard an oversized paste through its terminator safely, bound file counts/bytes before collection, stream line selection and limit traversal depth, cycles, matches and total expanded bytes. | Run synthetic fixtures from the review under time and memory limits. No paste tail executes as input. Preserve `peek` numbering, grep and range order. An expansion limit must fail before running a command with a partial argument list. |
| **E3 · Terminal precision** · start now | Unify terminal cell width calculations for prompt, buffer, ghost text, menus and desktop offsets. Handle combining sequences, wide characters, pasted lines and resize. Add configurable Emacs and vi bindings as separate changes after rendering is stable. | Use narrow and wide PTYs. Cursor, deletion, selection and completion agree on Unicode and wrapped lines. Preserve existing default bindings. |
| **E4 · Recovery fidelity** · E1 | Version the journal for exported-but-unset variables and integer attributes. Preview the state changes before applying them. Profile snapshot cloning before replacing it with dirty-key tracking. Clean stale shim generations only when no live child still needs them. | Replay old, partial and new journals. Preserve narrow confinement, exclude identity and private values, show uncertain jobs and never replay commands. A surviving child keeps its original PATH. |

## F. Strengthen Unix execution and observation of long jobs

### F1 · Make execution changes reviewable

**Start now · `agsh-core`, `agsh-compat`, `agsh-exec`.** Characterize each
route with the same fixtures, covering builtin, external, function, mixed
pipeline, substitution, PTY and background stages. Then extract private
modules for routing, capture, launch and expansion from `executor.rs`, one
move per PR. Preserve crate boundaries and the public executor API. Keep
behavior changes out of file moves. Profile reparsing of compound bodies and
the first-pipeline clone before replacing either.

Compatibility fixes need no executor refactor. Start with R7–R9 in the
[first five changes](#first-five-changes-covered-by-the-shell-tests) and their follow-ups.
Use focused differential tests for the remaining issues.

1. Centralize builtin metadata for dispatch, lookup, completion and help.
   Preserve the distinct contracts of `which`, `type`, `command -v`,
   `builtin` and `external`. Cover local and exported variables and PATH changes.
2. Resolve or document the remaining `redir fd close` Bash exception. Design
   safe descriptor mappings above 2 with left-to-right duplication, close
   and inheritance rules. Continue rejecting unsupported forms before spawn.
3. Address sparse arrays, declaration attributes and assignment error
   behavior separately. Maintain a matrix of native, POSIX and Bash behavior.
   Keep script interpreters authoritative. Extend non-UTF-8 tests to globs,
   cwd, broker paths and command arguments, documenting unrepresentable cases.

**Done when** every route preserves byte streams, file effects, status,
signals and cleanup. Add generated bounded quote, parser, expansion, FD and
job-state sequences with deterministic seeds and saved minimal regressions.
Run longer fuzzing separately from the offline build.

### F2 · Complete interactive job control

**Needs the launch and routing tests in F1 · `agsh-exec`, `agsh-tty`,
`agsh-signal`.** Track running, stopped, continued, exited and signaled
processes by job and stage. Establish process groups, route terminal signals,
transfer the controlling terminal for foreground jobs and restore it and
terminal modes on every exit path. Implement `fg` and `bg` against those
transitions. Keep noninteractive execution separate. Add duplex PTY input
only after input ownership, EOF, resize and cancellation work.

**Done when** Ctrl-Z, `jobs`, `bg`, `fg`, Ctrl-C, `wait`, EOF, nested shells,
kept sessions and a failing middle stage work in real controlling PTYs on
both systems. A stopped job remains addressable, a reaped PID is never
signaled again and the next prompt is editable.

### F3 · Observe background work without changing it

**Needs A2, C1, F1 routing tests · `agsh-exec`, `agsh-store`.** Keep three
delivery steps behind an explicit experimental switch.

1. Replace one discard worker per retained stream with a bounded supervised
   collector. Keep admission before launch, acknowledged handoff, direct-child
   status and accurate incomplete markers. A failed transfer must keep
   draining existing writers. This step alone enables no new output mode.
2. Add private bounded spools and ordered records of observed ranges,
   destinations at launch, job identity and truncation. Preserve order within
   each stream and explicitly merged descriptors. Separate pipes cannot
   establish an exact global write order. Let the collector outlive a
   one-shot parent. Never reroute bytes to the descriptors of a later `wait`.
3. Offer **Follow job** with a resume cursor, new diagnostics since the last
   read and one terminal result. Report gaps, rotation and expiry. Keep PTY
   replay in the keep broker separate from exact stdout/stderr collection.
   Enable semantic async graphs only for qualified paths. In an agent
   session, reject unsupported capture before launch or at the nested launch
   boundary, without sending unredacted bytes to the observation channel.

**Done when** R5 and dynamically introduced jobs via `eval`, `source` or
functions pass chronology, parent exit, inherited writers, saturation, disk
failure, slow reader and cancellation tests. No descriptor leaks, runaway
workers, double exits or surprise SIGPIPE. Keep ordinary CLI raw fallback
available until parity is established.

## G. Delegate with explicit authority

Build on the [protocol draft](../specs/agent-protocol-v0.md) and
[security model](SECURITY_MODEL.md). Start with an in-process test harness.
Keep command execution unreachable from untrusted clients until its gates
pass. The desktop's existing terminal API, local broker UID and an OSC event
are insufficient to establish an agent principal.

| Module | Deliverable | Gate before moving on |
| --- | --- | --- |
| **G1 · Typed operations** · first delegation module | Replace generic handler inputs with strict per-operation parameters, version negotiation, nested limits, absolute deadlines, cancellation and stable errors. Enforce the 1 MiB JSONL ceiling while reading and writing. Add fixture transcripts for success, denial, unsupported operation, timeout and disconnect. | Malformed, duplicate, oversized and unknown fields fail before side effects. Include bounded queue and slow-reader tests. The codec alone exposes no listener. |
| **G2 · Session identity and policy** · G1 | Implement `session.open` in the harness. Authenticate the host connection, issue unpredictable session IDs, scope handles to principal plus workspace and rotate resume secrets. Derive capabilities in trusted handlers. Add expiring, revocable approval records bound to principal, session, operation digest, cwd, capability, target and policy revision. | Caller-supplied identity and requested privileges cannot grant authority. Test wrong principal, stale target, concurrent single-use approvals and replay. Hard denials remain denials. Show the user the exact scope and reason for each request. |
| **G3 · Clean worker and enforcement** · integrate after G2 | Construct a fresh environment and allowlisted descriptors before initializing shell state. Use private scratch/state and a controlled PATH. Disable human rc, trusted project overlays, history, agent transcripts, interception, user broker access and inherited credentials by default. Apply policy to the whole worker and descendants, including builtins and substitutions. | Seed synthetic secrets in env, cwd, config, FDs and same-user state. Verify denial and cleanup across every route. Reject a policy if a required backend capability is unavailable. No automatic best-effort downgrade. |
| **G4 · Read, review and patch** · G2–G3, C1 | Start with authorized `trace.read` and `file.read_range`. Use descriptor-relative opens, no-follow checks, file identity, bounded ranges and explicit raw-read authorization. Add scoped `git.diff`, then patch preview with expected content digest, conflict reporting and conditional replacement. Add `git.snapshot` only with explicit tracked scope. | Test cross-session reads, expiry, non-UTF-8 bytes, path replacement and concurrent edits. Reject stale or unverifiable writes. A successful patch preserves required metadata. Never silently overwrite unrelated edits or infer authorization to restore. |
| **G5 · Persistent execution** · A3–A4, G2–G3 and authorized trace reads in G4 | Use one supervised state owner per session. Serialize state mutations and keep cancellation responsive. Implement `command.run` with `command.cancel`, then authorized `command.input` after F2. Keep stdout and stderr separate within policy limits. Require explicit selection for summaries, token budgets and persistence. Associate events with session, request, run and sequence. | Verify omitted settings enable no transformations or storage. Denied work never spawns. Started runs have one terminal outcome even under cancel/exit races. Timeouts reap descendants, input requires ownership and a retried request cannot duplicate effects. Gate background execution on F3. |
| **G6 · Transports and clients** · G1–G5 | Ship authenticated local stdio first, then a private Unix socket with peer checks and session authentication. Add an MCP adapter over the same dispatcher. Integrate with Agents UI's existing API through a narrow adapter. Publish versioned examples and a conformance harness usable by other open-source clients. | Run identical golden transcripts across transports, with old clients, revoked credentials, replay, reconnect and bounded backpressure. No adapter gains extra permissions or falls back to injecting keystrokes into a human shell. |

**Backend work in G3 has separate platform gates.** On Ubuntu, first report
available enforcement features, then qualify filesystem access with Landlock
and namespaces, process and resource limits with seccomp and cgroups, and
network isolation with a network namespace or explicitly authorized proxy.
Validate the requested combination on each supported distribution. On macOS,
continue testing the existing Seatbelt leaf presets separately. Evaluate a
sandboxed helper and a VM-backed option for stronger restrictions, documenting
IPC, filesystem, network and resource limits. A VM stays optional for ordinary
shell use. Publish only tested capabilities per platform.

## Later experiments for agent users

Use local, opt-in evaluations with synthetic projects. Promote a prototype only
when it improves a specific task and its failure mode is understandable.

| User question | Proposed experiment | How to judge it |
| --- | --- | --- |
| “What would this agent be allowed to do?” | A preflight view using G2–G3 shows requested scope, effective backend, approval lifetime and unknown effects. No command substitutions or project hooks run to build the preview. | Preview and enforcement agree on the same inputs. A changed input triggers a fresh decision. |
| “Which files changed while the agent worked?” | A before/after review using G4 separates staged, unstaged, untracked and out-of-scope paths. Offer a conflict-checked reverse patch only for recorded agent edits. | A concurrent human edit survives. Unattributed changes stay unattributed. The UI never promises full undo for arbitrary shell commands. |
| “Can two agents work here without colliding?” | Offer separate worktrees and private sessions with an explicit review of overlapping edits before integration. Keep execution confinement independent of Git isolation. | Exercise overlapping patches, a dirty main worktree, abandoned jobs and cleanup. No silent merge, checkout or deletion. |
| “Can I return to this task tomorrow?” | Combine C3, D3 and E4 into a local task view grouping selected runs, remaining failures, live jobs and resume options. | After a disconnect or reboot the user can distinguish a live job from archived evidence and resume without replaying commands. |

## Release discipline

* Keep [architecture](ARCHITECTURE.md), [token economy](TOKEN_ECONOMY.md),
  [session behavior](SESSIONS.md) and [configuration](CONFIGURATION.md)
  synchronized with shipped behavior. Move a module to the status document
  only after its gate passes. Record benchmark deltas and known limits in the PR.
* Follow the [testing strategy](TESTING_STRATEGY.md). Use isolated HOME, XDG,
  history, trust, broker, session and trace paths. Run `cargo fmt --all`,
  `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `scripts/check.sh` and `scripts/check-interactive.sh`. Keep release and
  installer tests, cross-architecture fixtures, differential tests and PTYs
  on the appropriate macOS and Ubuntu runners.
* Keep new storage formats versioned and old records readable. Introduce
  collectors, richer desktop events and agent transports independently with
  disable switches. Roll back to ordinary interactive operation if optional
  integrations fail. Refuse restricted operations when enforcement fails.
* Defer model-specific shell syntax, automatic execution of suggestions,
  replacing common executables, mandatory daemons, cloud history sync and
  deeper interception. These are outside the shell milestones.
