# Compatibility and interactive performance

This report covers the shell changes for [roadmap milestones 1 and 2](ROADMAP.md).
The [implementation review](IMPLEMENTATION_REVIEW.md) describes the original
0.2.0 behavior at `ffc6b2d`. The branch leaves agent runner selection alone.
An ordinary command still uses the original executable, arguments, streams
and exit status. Output transformations require an explicit choice.

## Run an existing project

| Task | Behavior covered by the tests |
| --- | --- |
| Activate a Python environment | Source a real offline venv in a directory with spaces, check the selected Python and its prefix, run a test, deactivate and verify the original PATH. Multiline function definitions work through `source`, `.`, scripts, stdin and `-c`. |
| Navigate a worktree | `cd -- -src`, `cd -`, `cd -L`, `cd -P` and `pwd -L/-P` handle logical and physical paths. A failed change preserves PWD and OLDPWD. Startup repairs missing or stale PWD for child processes. |
| Find a tool | `type -a` lists matching definitions, builtins and executables in lookup order. `command -v` continues to select the first match. |
| Run automation with a PTY | The interactive output preference applies to the actual prompt with terminal output. A command string, script or pipe stays raw. Environment and CLI overrides still work. |
| Keep the existing interpreter | Direct Bash and Bash launched by agsh agree on a Bash array, quoted arguments, binary stdout, a diagnostic on stderr, a redirected file and exit 7. The default path creates no raw traces. |

These cases address R1 and R7–R9. The Bash comparison runs at the shell
boundary. It does not exercise the Agents UI desktop application. Use the
declared interpreter for scripts that depend on its dialect. One existing
differential case remains for `echo hi 1>&-; echo after`. Bash diagnoses
the closed descriptor and its output varies by version. agsh prints only
`after` without the diagnostic.

## Keep the editor responsive

* **Startup.** One-shot history skips Git probes. Interactive history reads
  bounded root and HEAD metadata. The prompt refreshes its cached status in
  the background and `agcontext` still requests status. A stalled broker
  cannot hold up the first prompt. Its hint can appear at a later prompt.
* **History.** For complete 1–8 MiB histories with at least 1,024 records
  within the configured window and memory budget, up to four scoped threads
  decode disjoint slices in file order. Other inputs use the bounded streaming
  loader. Ctrl-R shares an immutable snapshot. Query, mode or scope edits
  rerank results. Moving the selection only repaints the visible rows.
* **Completion.** Two background workers each accept one queued request.
  Builtins and cached results remain available. A new keystroke discards the
  pending response. Under load suggestions can be incomplete. The executable
  index is keyed by cwd and PATH, with a two-second refresh interval. Coloring
  can reuse a matching older index without doing filesystem I/O. Execution
  always uses the resolver. Directory and PATH suggestions are capped at
  8,192 candidates each, with additional scan and byte limits.
* **Terminal editing.** The editor uses `unicode-segmentation` for grapheme
  boundaries and `unicode-width` for cell widths. These Rust libraries supply
  Unicode tables for combining marks, emoji sequences and wide characters
  without an external process or a runtime service. The next redraw uses
  the new terminal size. Terminal-specific glyph widths may still differ.
* **Large inputs.** Oversized bracketed pastes cancel the line after draining
  through the terminator. Recursive globbing avoids symlink cycles and fails
  before dispatch when traversal or expansion exceeds a limit. Transcript
  scans cap visits, results and reads. `peek` keeps the bounded file and
  output in memory and selects lines without an index of every line.
  See [resource limits](CONFIGURATION.md#resource-limits).

## Measurements

The macOS comparison uses arm64 release binaries built with Rust 1.96.1 on
macOS 27.2.1. Times are milliseconds. Each cell gives the median and p95.
For each build, the table reports the median of those statistics across
three warm runs of 20 samples each. Each run discards three warmups.

| Task | Baseline | This branch |
| --- | ---: | ---: |
| `-c true` outside Git | 3.47 / 3.96 | 3.61 / 4.24 |
| `-c true` in an empty repository | 17.99 / 19.79 | 3.74 / 4.29 |
| `-c true` with 1,000 untracked files | 18.69 / 20.81 | 3.74 / 4.04 |
| First prompt, 50,000 entries | 18.75 / 31.34 | 13.26 / 17.08 |
| Open Ctrl-R, 50,000 entries | 6.19 / 8.40 | 2.90 / 3.54 |
| Move down one result | 6.68 / 8.95 | 0.08 / 0.13 |
| Repaint after leaving search | 1.45 / 1.78 | 0.32 / 0.51 |

The repository startup gap fell to 0.13 ms. Git tracing independently checks
for zero automatic status subprocesses. Across the three runs, the slowest
p95 for a first prompt with 50,000 entries was 23.12 ms. The corresponding
worst p95 for search was 6.62 ms and for selection 0.17 ms.

Machine load varied. The median for a batch of 20 external commands went from
74.34 to 97.82 ms in the separate runs. To check for a regression, we copied
both releases with their sibling helpers to equivalent temporary directories
and alternated which build ran first on each sample. In three rounds of 20
pairs the medians were 58.76 vs 58.30, 58.09 vs 57.55 and 64.22 vs 64.01 ms.
Treat external launch speed as unchanged. An alternating PTY run also
showed similar times for a small history (100 entries, median 14.27 vs
14.82 ms). The 50,000-entry prompt took 29.72 vs 21.33 ms in that run.
The stream tests verified every byte of 0, 1 and 100 MiB pipelines.
Timings on shared hosts are advisory.

### Cross-platform verification

The Ubuntu 22.04.5 run used an offline arm64 Docker container on the same
Mac with LinuxKit and Rust 1.98.0. The host used the repository's pinned
Rust 1.96.1. On Ubuntu, 20 release samples measured 0.71 ms median for
`-c true` outside Git and 0.76 ms inside Git. With 50,000 entries the
p95s were 6.54 ms to the first prompt, 2.91 ms to open Ctrl-R and 0.12 ms
to move the selection. These results cover a virtualized environment.
Dedicated hardware, cold disks and desktop application latency need separate
measurements.

Both platforms passed the workspace, seven workflow tests, 38 golden
checks, 54 POSIX comparisons and 85 PTY checks. Bash matched in 225 cases
with the single expected difference described above. macOS also passed
formatting, Clippy, release and installer validation, the Rosetta handoff
and the optional toolchain fixture. The performance targets remain advisory.
The slow-provider tests check responsiveness and cancellation independently
of the idle repaint timing.

## Reproduce

Run from the repository root with the locked dependencies already cached.

```sh
scripts/check.sh
scripts/check-interactive.sh
cargo build --release --locked -p agsh
python3 tests/perf/run.py --samples 20 --streams
AGSH=target/release/agsh python3 tests/workflows/toolchains.py
```

The [benchmark](../tests/perf/run.py) creates isolated temporary state,
empty and populated repositories and synthetic JSONL histories. It measures
wall time from outside the shell. PTY measurements use the prompt marker,
the requested result counter and the first line of output after Enter.
They exclude the terminal app's display latency. After checking the command
status, the harness waits for the next prompt before sending Ctrl-D. Pass
`--binary /path/to/agsh` with the sibling `agsh-exec-helper` beside it to
test another build. The optional toolchain fixture needs Rust via rustup,
Git, Node and npm. It uses no external packages and only checks the Docker
CLI version when installed.
