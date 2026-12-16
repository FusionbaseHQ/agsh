# agsh 0.2 implementation review

This review covers agsh `ffc6b2ddc2b8` and the local Agents UI desktop checkout
at `adcaaf2`. It distinguishes observed behavior from code inspection. The
[roadmap](ROADMAP.md) turns the findings into independently testable changes.
This is the historical baseline. The [milestone report](SHELL_PERFORMANCE.md)
covers the fixes for R1 and R7–R9 and the new benchmarks.

**The first adoption risk is an ordinary command failing.** On this Mac,
agsh could run a multiline function from a script but failed to load the
same function through `source`. That broke activation of a fresh Python
virtual environment. Starting a trivial command also took about 13 ms longer
in an empty Git repository. Both affect developers with every AI feature off.

The optional output path has a separate reliability issue. In one test,
agsh saved every byte of a failed command but omitted both the only error
and the path back to the output from the summary.

## What is already worth keeping

The 15-crate workspace has a working shell, a capture system and a persistent
PTY broker. The most useful boundaries are behavioral.

| Path | Current implementation | Constraint on future changes |
| --- | --- | --- |
| Source to process | [Segmented lexer](../crates/agsh-core/src/lexer.rs), [command graph](../crates/agsh-core/src/ir.rs), expansion and dispatch in [executor](../crates/agsh-exec/src/executor.rs), [external lookup](../crates/agsh-compat/src/resolver.rs) | Preserve quotes, temporary assignments, opaque environment bytes, PATH precedence, 126/127 and the real external tools. |
| Launch | [Raw exec helper](../crates/agsh/src/raw_exec.rs) gives the kernel first choice, then restricts the ENOEXEC text fallback. The main binary has an embedded fallback. | Keep behavior identical for direct commands, pipelines, PTYs, kept jobs and cross-architecture launches. |
| Observation | `CommandOutcome` separates raw data, private presentation and exact segments. [Compactors](../crates/agsh-output/src/compactors/mod.rs) and TOML rules operate on normalized, redacted previews. | A faster summary must preserve status, pipe bytes, redirect ordering and the distinction between preview and raw storage. |
| Continuity | [Journal](../crates/agsh-exec/src/journal.rs) restores state deltas. [Keep](../crates/agsh-broker/src/daemon.rs) owns live PTYs. [Sessions](../crates/agsh-exec/src/sessions.rs) locates external agent transcripts. | Show users which state survived. Restoring shell variables, reattaching a process and resuming a provider conversation are three separate actions. |
| Control | [Protocol](../crates/agsh-agent/src/protocol.rs) validates envelopes. [Policy](../crates/agsh-policy/src/policy.rs) evaluates trusted requirements and findings. [Confine](../crates/agsh-exec/src/confine.rs) implements macOS leaf presets. | The ordinary interactive shell runs as the user. An agent needs its own identity, state, capabilities and enforcing execution boundary. |

## Measurements

Local release build on macOS 27.2.1, arm64, Rust 1.96.1. Times are wall-clock
milliseconds, including process startup and capture by the harness. These are
warm-cache comparisons under a development sandbox on one machine. Desktop
launch, Linux, signed bundles, cold disks and model token counts remain
unmeasured.

| One fresh process per sample | Median | p95 |
| --- | ---: | ---: |
| Raw `true`, outside Git | 3.58 | 4.14 |
| Raw `true`, empty Git repository | 16.61 | 19.74 |
| Raw `/usr/bin/true` | 6.44 | 10.00 |
| Raw `/usr/bin/true \| /bin/cat \| /bin/cat` | 6.64 | 7.70 |
| Compact `/usr/bin/true`, default storage | 19.65 | 21.33 |
| Semantic `/usr/bin/true`, default storage | 19.53 | 22.89 |
| Semantic `/usr/bin/true`, storage disabled | 6.63 | 9.86 |
| Semantic `/usr/bin/true`, 512 files initially | 21.58 | 23.53 |
| Semantic `/usr/bin/true`, empty Git repository | 33.32 | 37.26 |
| 20 sequential raw `/usr/bin/true` launches, sibling helper | 68.39 | 102.97 |
| Same 20 launches, copied binary alone | 105.69 | 108.67 |

**Command startup.** [`run_one`](../crates/agsh/src/main.rs) records history
before starting its duration timer. Even in-memory history calls
[`record_history_with_mode`](../crates/agsh-exec/src/state.rs), which calls
`git_context` on a cold or expired 1.5 s cache. The [indexer](../crates/agsh-index/src/project.rs)
probes system Git with a 150 ms status timeout. History only uses root and
branch. The [prompt](../crates/agsh-tty/src/prompt.rs) already refreshes Git
asynchronously. Optimizing prompt formatting would miss the observed 13 ms
median gap and the shell's own timer would miss it too.

**Capture.** Even an empty external command cost about 13 ms more with
persistence enabled. In [state.rs](../crates/agsh-exec/src/state.rs),
`create_trace_spool` scans for stale spools, `TraceSpoolWriter::finish` syncs
the spool, `write_private_trace_segments` copies file segments and syncs final
files, then publication prunes and reopens the pair. The comparison measures
that combined path. Profile the individual operations before changing any
durability guarantee. The full-directory case helps distinguish fixed work
from directory growth.

**Packaging.** Both desktop sync scripts inspected (`scripts/sync-agsh.sh`
and `scripts/build-agsh-macos.sh` in the desktop repo) copy the shell. The
sidecar directory inspected contained the two architecture-specific shell
binaries without a matching helper. [Helper selection](../crates/agsh/src/main.rs)
looks for the literal sibling name at runtime. The copied-binary test models
that layout. Verify the signed bundle and dev layout separately before
attributing the 37 ms batch difference to all desktop installs.

| PTY operation | 100 entries median / p95 | 50,000 entries median / p95 |
| --- | ---: | ---: |
| Fork to first OSC 133 B marker | 15.39 / 19.25 | 33.40 / 37.21 |
| Ctrl-R to first results | 0.18 / 0.23 | 10.45 / 12.23 |
| Down arrow to updated selection | 0.13 / 0.16 | 10.04 / 11.51 |

**Editing.** The [picker](../crates/agsh-tty/src/editor.rs) asks for the
entire store on every iteration, including cursor moves. [History query](../crates/agsh-store/src/history.rs)
clones matching entries and sorts before truncating. Moving one row costs
nearly as much as the initial search. Reuse an ordered list of row IDs on
movement before adding an index or changing the storage format.

### How to repeat the comparisons

1. Build with `cargo build --offline --locked --release -p agsh` using cached
   dependencies. Use a fresh private temporary tree, an empty environment plus
   `PATH=/usr/bin:/bin`, `LC_ALL=C`, `TERM=xterm-256color`, `GIT_CONFIG_NOSYSTEM=1`
   and `AGSH_NORC=1`. Set HOME, TMPDIR, XDG config/data/state/cache and
   AGSH history, trust, broker, session and trace paths inside it. Use separate
   empty working directories, one initialized with `git init -q`.
2. Invoke the absolute binary with `--output MODE -c SOURCE`, null stdin,
   captured streams and a five-second timeout. Time with a monotonic clock.
   Check return code, empty stderr and semantic trace status. Use separate
   trace directories per case, retained across repetitions. Seed the full
   case with 256 private empty `1_cmd_<16 lowercase hex digits>.out` and
   matching `.err` pairs. Point `AGSH_TOKEN_CONFIG` at a temporary file with
   `[storage]` and `store_raw=false` for the disabled case only.
3. Join the 20 commands with semicolons in one invocation. For the single-file
   case, copy the same executable into an empty directory. Shuffle case order
   with Python seed 42 each round using one generator. Discard five rounds,
   measure 50, use median and nearest-rank p95.
4. For PTYs, use 24 × 120, `--norc` and distinct synthetic history JSONL rows
   with commands numbered from `echo example-000000` to count minus one, cwd
   `/example`, zero status and increasing timestamps. Wait for the prompt
   marker, send Ctrl-R, wait for the `1/N` footer, send Down and wait for
   `2/N`. Bound each wait, cancel the picker, exit and reap. Discard three
   launches and measure 20 per size.

## Reproduced behavior to turn into tests

Each row describes a local probe with synthetic data. Use the same isolated
environment as above. Proposed fixes are in the [roadmap](ROADMAP.md).

| ID | Input or setup | Observed result and cause |
| --- | --- | --- |
| R1 | Set `[mode] default="semantic"` in the temporary token config. Run `agsh -c 'echo hello'` with null stdin and PTY stdout. | JSON appeared despite the [interactive-only default](CONFIGURATION.md#output-modes). The CLI checks stdout before classifying the invocation. This matters when an automation client allocates a PTY. |
| R2 | Run semantic `printf 'ok\n'` with `default_tokens=32`, `max_tokens=64`. Repeat with 8 and 16. | First result was 353 bytes, or 89 units under the [current estimator](../crates/agsh-output/src/budget.rs). The second was a plain-text reference. [Budgeting](../crates/agsh-output/src/compact.rs) precedes reference and trace-status insertion. The fallback includes the command, so even default limits can be exceeded by a long argument. |
| R3 | Create the 2,400,030-byte fixture below and run semantic `sh -c 'cat data; exit 1'`. | Exit 1 and exact disk bytes survived. The summary reported zero failure-like lines, five stdout lines and a 105-byte omission. It had `raw_trace.complete=true` but no `raw_stdout` path. The only diagnostic was absent. |
| R4 | Put `[{"a":1,"b":null},{"a":"1","b":""}]` on stdout, `ERROR: separate diagnostic` on stderr, exit 3. | The table displayed two identical rows and inferred both column types from row one. Exit 3 and stderr trace survived, but the diagnostic was absent from the summary. `json_table_summary` tests keys, stringifies cells and consumes stdout alone. |
| R5 | Run semantic `printf 'hello\n' \| false`, then separately `echo abc & wait`. | The first result named only `printf` with exit 1. `graph_primary_argv` selects the first stage although another stage may determine status or output. The second returned raw `abc`, the documented asynchronous fallback. |
| R6 | Capture `echo hello` in an agsh PTY. Replay its bytes through desktop's installed xterm with the four OSC 133 handlers calling `SessionShellIntegration`. | The output marker and `hello` occupied row 1 and the end marker row 2. `serializeBlock` returned the command, exit 0 and empty output. Desktop `src/shellIntegration.ts::getOutputText` starts at marker row + 1. The check covered the headless parser only. |
| R7 | Generate a local Python 3.9.6 environment with `/usr/bin/python3 -m venv --without-pip .venv`. Run `source .venv/bin/activate && command -v python && deactivate`. | Bash selected the environment's Python and restored PATH. agsh stopped at `source` with status 2 and `unterminated compound command`. The smaller fixture below requires no Python installation. |
| R8 | Create directories `lib v2`, `-src` and `app`, with `app/link` pointing to `lib v2`. In separate shells try `cd -- -src`, `cd -P app/link` and `cd app/link && pwd -P`. | [The builtins](../crates/agsh-exec/src/builtins.rs) treated `--` and `-P` as directory names, then ignored `-P` in the last case and printed the symlink path. Bash entered the requested directories and printed the physical path. Ordinary quoted `cd "lib v2"` and `cd -` worked in both. |
| R9 | With `PATH=/usr/bin:/bin`, run `command -v python3` and `type -a python3`. | Both shells located `/usr/bin/python3`. [`builtin_type`](../crates/agsh-exec/src/builtins.rs) also tried to resolve `-a` as a command, printed an error and returned 1. Bash returned 0. |

### Why activation failed

Save these four lines as `sample` in the isolated working directory.

```sh
f () {
  echo ok
}
f
```

`agsh --norc ./sample` and Bash's `source ./sample` printed `ok`.
`agsh --norc -c 'source ./sample'` failed. Changing only `f ()` to `f()`
made it work. The same edit to the generated `deactivate` definition in a
temporary copy let agsh activate the environment, run its Python, deactivate
and restore PATH. The [parser](../crates/agsh-core/src/parser.rs) recognizes
both spellings. The [source reader](../crates/agsh-exec/src/executor.rs)
uses a separate `function_definition_open_index` that misses the spaced form
when grouping lines. Test the same source through each entry point. The
user's activation file should need no edits.

### Why a diagnostic disappeared

The R3 fixture uses one diagnostic between two runs of ordinary text.

```python
data = (b"normal task activity\n" * 60_000
        + b"ERROR: MIDDLE_ONLY_DIAGNOSTIC\n"
        + b"more task activity\n" * 60_000)
```

In [executor.rs](../crates/agsh-exec/src/executor.rs), `read_capped_with_tee`
keeps 1 MiB at each end. `bound_observation_preview` can cap the resulting
preview again, including its inserted marker. [ObservationStreams](../crates/agsh-output/src/observation.rs)
passes preview bytes and storage status to the renderer without preview
coverage. `output_fully_shown` checks substrings of cleaned lines in the
display. Matching all five visible lines says nothing about the unseen
middle. Storage completeness, scan coverage and displayed detail need
independent fields.

## Other findings from source inspection

These are candidates for targeted tests and profiling. They carry no measured
latency or failure-rate claim.

| Area | Finding | First test |
| --- | --- | --- |
| Startup | Interactive startup loads history, starts the journal and calls [`detached_sessions_hint`](../crates/agsh-exec/src/keep.rs) synchronously. The [broker client](../crates/agsh-broker/src/client.rs) uses five-second control I/O timeouts. | Hold a disposable broker connection open without answering. Check time to first editable input. |
| Completion | [Completion](../crates/agsh-tty/src/complete.rs) rescans PATH, refs or directories on the editor thread. [`path_executables`](../crates/agsh-exec/src/suggest.rs) collects filenames including non-executables and skips empty PATH components. Highlighting has a separate cache. | Compare suggestions with actual resolution after `cd`, permission changes and temporary PATH assignments. Delay a provider and keep typing. |
| Bounded work | [Paste](../crates/agsh-tty/src/editor.rs) accumulates until the closing marker. [`peek`](../crates/agsh-exec/src/agent.rs) reads up to 64 MiB and builds a vector for every line before slicing. Transcript discovery truncates the Codex list after collection and reads whole JSONL lines. Globstar recursively descends using `is_dir`. | Use a missing paste terminator, many short lines, oversized synthetic transcripts and a small cyclic directory fixture with a deadline. Record peak memory. |
| Terminal compatibility | [Rendering](../crates/agsh-tty/src/render.rs) approximates one column per scalar. [`fg` and `bg`](../crates/agsh-exec/src/builtins.rs) send CONT without a terminal foreground-group handoff. | Exercise combining marks, emoji, wide paths, wrap and resize. Stop, continue and interrupt a foreground pipeline in a controlling PTY. |
| Execution complexity | `executor.rs` has 26,162 lines including about 9,300 lines of tests. Expansion, FD routing, capture workers, pipeline selection and presentation share the file. The graph also keeps a clone of its first pipeline. | Compare mixed and all-external stage routing, allocations, stage status and cleanup before extracting one subsystem at a time. |
| Trace lifecycle | [Command IDs](../crates/agsh-core/src/id.rs) restart per process. [History](../crates/agsh-store/src/history.rs) has an optional `trace_id` initialized to `None` with no production writer found. Lists can have several observations. Duration retention is reserved. | Run two shells concurrently, mix captured and raw list items, prune one stream and reopen history. No row may resolve to another command. |
| Privacy | Titles include up to 120 command characters. History, journal, broker logs, raw traces, `agcontext` recent commands and assignment completions have different disclosure paths. Observation redaction covers only part of this surface. | Use synthetic canaries to test every opt-in sharing path, while verifying raw child bytes locally. |
| Agent boundary | `agsh-agent` has no runtime dispatcher. Its envelope holds JSON `params`, its encoder checks size after serialization, and existing-path canonicalization is separate from opening the file. [Session defaults](../crates/agsh-agent/src/session.rs) are model values. | Validate nested fields and byte limits before allocation, then test principal separation, path replacement and cancellation in a private harness. |

## Verification at this revision

On the local Mac, `scripts/check.sh` and `scripts/check-interactive.sh` passed
with isolated user state. The workspace ran 1,174 tests, counting the nested
broker fixture once. All 38 golden and 80 interactive checks passed. The Bash
suite matched 221 cases and retained one expected difference for writes to
closed stdout. All 54 POSIX cases matched `sh`. The Rosetta handoff, formatting,
Clippy and offline release and installer checks passed. The Linux installer
fixture uses simulated platform tools. Native Ubuntu execution remains to be
measured and verified separately.

The [testing strategy](TESTING_STRATEGY.md) assigns future regressions to
their suites. The [implementation status](IMPLEMENTATION_PLAN.md) remains
authoritative for supported features, compatibility limits and release gates.
