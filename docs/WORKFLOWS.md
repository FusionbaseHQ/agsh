# Control running work and return to a project

This report covers [milestones 3 and 4](ROADMAP.md). All examples work
without an AI service. Ordinary commands use raw output. The shell does
not change which runner an agent uses. The [parity study](SHELL_PARITY.md)
is separate research.

## Job control

In a real interactive terminal, run `sleep 60 | cat`. Press Ctrl-Z, check
`jobs -s`, run `bg`, then `fg` and press Ctrl-C. The next prompt should be
editable. `jobs -p` lists group leaders, `jobs -l` includes the PID and
`jobs -r` lists running jobs. A reader that tries to read from the terminal
in the background may stop again. Bring it to the foreground to enter data.
Use `wait %1` or `wait "$!"` to collect a background status.

The first `exit` or Ctrl-D with a stopped job prints a warning and keeps the
shell open. A second consecutive attempt leaves. The operating system then
hangs up the stopped jobs, so save your work in a suspended editor first.

[Terminal ownership and waiting](../crates/agsh-exec/src/state/jobs.rs)
are enabled only when the interactive shell owns its controlling terminal.
The shell puts a raw external pipeline in one foreground group, keeps the
status of each direct child and reclaims the terminal on return. A stopped
job retains its terminal settings for `fg`. Stopped and interrupted jobs
restore the shell's saved settings. Successful `stty` changes can persist.
The existing nix dependency provides scoped signal masking during terminal
transfer. Child launches keep their usual signal dispositions.

A mixed pipeline that starts or passes through shell code and ends in an
external process can run under a separate agsh worker. This allows the
terminal to stop the group without suspending the prompt. The worker uses
the existing bounded state handoff and reports up to 1,024 stage statuses
over the private socket. A stopped worker has no completed status vector.
The parent tracks the worker as the job. Direct external pipelines retain
individual child state.

For example, after starting a background job, `echo "$$ $!" | cat` prints
the same shell and job IDs as the direct command. `jobs -p | cat` asks the
parent to format the job list. Only the parent owns those jobs. A piped
`wait` cannot reap them. `history | tail` reads the interactive shell's
in-memory history, including the current command once. Clearing history
inside the worker affects only its copy. Private sessions skip the transfer.

One reader thread per active mixed foreground worker answers requests on
the existing socket, including after a stop and resume. The first history
request takes a snapshot. The parent releases the store lock before sending
bounded records. The worker keeps at most 50,000 entries and 32 MiB of
history. Commands that do not use history avoid the copy. A direct command
or an all-external pipeline needs no such thread.

**Limits.** Commands that must mutate the current interpreter, including
a final shell reader, and nested or captured execution do not all have
independent foreground groups. Mixed heredocs stay on the existing path.
The explicit `pty` capture wrapper remains output-oriented. Use an ordinary
foreground program for interactive input, or `keep` for a reconnectable PTY.
This work does not claim complete Bash job-control compatibility.

## Return to a project

| Need | Action | Result |
| --- | --- | --- |
| Find yesterday's test | Press Ctrl-R again to narrow a search to this directory or workspace. Select with Tab. | Edit the line before running it. An unrelated newer match can stay in history. |
| Keep a server alive | Run `keep -- npm run dev`, detach with Ctrl-], then run `keep list` and `keep attach k1` using the listed ID. | The broker reconnects to the same process, including its recent output. |
| Recover after a crash | Use `resume list`, `resume preview 1` and then `resume 1`. | Inspect names and attributes first. Restore surviving state deltas without running recorded commands. A dead process is still dead. |
| Avoid persistent shell records | Launch `agsh --private --norc`. | No agsh history, journal, persisted traces, transcript discovery or broker attachment. Child programs and terminal hosts can log independently. |
| Inspect trace storage | Run `agtrace storage` and `agtrace prune --dry-run`. | Show counts and eligible files. [Age expiry](TOKEN_ECONOMY.md#trace-expiry) requires a separate switch, including for previously configured durations. |

See the [session storage inventory](SESSIONS.md#private-sessions) for
limitations and the [journal](../crates/agsh-exec/src/journal.rs) for
replay checks. Snapshot plus diff averaged 47 µs with the isolated launch
environment, 758 µs with 1,000 extra locals and 5.89 ms with 10,000 extra
locals over 50 release iterations per case on this Mac. The benchmark
excludes disk writes. Keep the existing snapshot design for now. Consider
tracking changed keys if large sessions become common.

[Temporary shim cleanup](../crates/agsh-exec/src/executor/shim_retention.rs)
runs only during shim generation in supported system temporary directories.
A child can outlive its parent. Cleanup therefore requires a different boot
stamp, a known directory format and owned private files. Legacy, modified,
same-boot and unverified generations remain in place. The regression test
models a boot change on isolated directories.

## Agents UI

The separate desktop branch `feature/agsh-command-blocks` at `42aa2bf`
fixes [R6](IMPLEMENTATION_REVIEW.md). Command history and Timeline copy
read the same xterm cell range from OSC 133 C to D. The first B after A
marks input readiness. Repainted B markers are ignored. An output range
lost while a command is running is labeled as evicted. The shell integration
keeps small snapshots for resize within a per-terminal budget of 512 blocks
and 1,048,576 UTF-16 code units. Large or older blocks depend on live
scrollback. Cell text does not preserve raw ANSI bytes or overwritten cells.
Escape sequences convey display information only.

The headless test replays a real agsh PTY and synthetic Bash and zsh
markers. It checks blank first lines, trailing and missing newlines, ANSI,
Unicode, repeated B marks, wrapping, resize and eviction. The integration
module passed strict TypeScript checking and both changed React files
transpiled. A full desktop build, GUI clipboard interaction and a packaged
release of this branch were outside this verification.

### macOS helper comparison

Two runs, each with a warmup and 12 alternating samples per layout. Each
sample runs one release shell and 20 external `/usr/bin/true` commands.
Numbers are medians in milliseconds. Both architectures used temporary
ad hoc signed copies with architecture and version checks.

| Execution | Embedded helper | Sibling helper |
| --- | ---: | ---: |
| Apple Silicon native | 90.6 / 106.8 | 60.6 / 62.2 |
| x86_64 via Rosetta | 227.1 / 230.6 | 227.5 / 227.0 |

The native result supports a helper on Apple Silicon. The Rosetta results
are inconclusive for Intel hardware. Desktop packaging remains unchanged
pending a native Intel measurement and release signing checks. The installed
Agents UI shell, version 0.2.0 without a sibling helper, passed a separate
signature, pipeline and raw-output smoke check. No app was installed or
replaced.

## Reproduce

Use cached, locked dependencies and isolated homes for binary tests. Run
from the agsh repository.

```sh
scripts/check.sh
scripts/check-interactive.sh
AGSH_STRESS_ROUNDS=20 python3 tests/workflows/terminal.py -v Projects.test_nested_pipeline_job_control
python3 tests/workflows/terminal.py -v Projects.check_vim
cargo test --release --locked -p agsh-exec --lib profile_snapshot_diff -- --ignored --nocapture
```

The optional Vim probe uses `/usr/bin/vim` with startup files, plugins,
history and swap disabled. It suspends a modified buffer, resumes, edits,
writes a temporary file and tests echo and EOF after quitting. It passed
on macOS. The portable [controlling-terminal suite](../tests/workflows/terminal.py)
uses `pty.fork()` and checks foreground group ownership directly.

For the desktop tests, use the desktop branch with dependencies installed.
Point the commands at the agsh checkout and release builds for both targets.

```sh
node scripts/check-shell-integration.cjs ../agsh/target/debug/agsh
python3 scripts/check-agsh-macos.py ../agsh/target
python3 scripts/check-agsh-macos.py "/Applications/Agents UI.app"
```

### Local verification before release

Both workspace runs used the pinned Rust 1.96.1 toolchain. The Ubuntu
container used a temporary project copy, vendored dependencies and no
network during builds and tests.

| Check | macOS 27.2.1 arm64 | Ubuntu 22.04.5 arm64 |
| --- | ---: | ---: |
| Workspace tests passed | 1,199 | 1,182 |
| Development workflows | 9 | 9 |
| Golden checks | 38 | 38 |
| POSIX comparisons | 54 | 54 |
| Bash matches | 226 | 226 |
| Interactive Bash state comparisons | 7 | 7 |
| Editor PTY checks | 85 | 85 |
| Controlling-terminal workflows | 12 | 12 |

Each workspace run excludes the manual timing test. The existing expected
Bash difference for `echo hi 1>&-` remains, with zero new differences.
Both systems passed formatting, Clippy with warnings denied, release
validation and installer checks. macOS also passed the Rosetta handoff.

The four optimized targets covered macOS and Linux on arm64 and x86_64.
Each ran shell and helper checks, loaded the interception library, ran the
development workflows and interactive Bash comparison, and passed 20 rounds
of nested-shell job control. The Linux shell and helper passed static-link
checks. Both Linux dry-run archives passed checksum, extraction and execution
checks. Temporary macOS copies used ad hoc signatures for hardened-runtime
tests. The x86_64 binaries ran under translation on Apple silicon. Native
Intel hosts and hosted CI remain unverified.

One extra Rosetta run did not produce the expected Git trace file for
`agcontext --json`. Ten isolated repetitions and a complete rerun passed
with the same timeout. The cause remains unconfirmed.
