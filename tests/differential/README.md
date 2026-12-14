# Differential tests (agsh vs bash/sh)

`diff.py` runs each script under agsh and a reference shell in separate,
identically initialized temporary directories. It compares stdout, exit status,
whether stderr is present, and the resulting file/directory/symlink tree. Exact
stderr wording is intentionally not compared because shells use different
diagnostic prefixes.

```sh
cargo build
python3 tests/differential/diff.py        # REF=bash by default
REF=sh python3 tests/differential/diff.py  # compare against /bin/sh
```

Exit code is 0 when the only mismatches are the documented `EXPECTED_DIFFS`,
else 1. Add a case to `TESTS`; if it must diverge from bash, justify it in
`EXPECTED_DIFFS`.

## Interactive state

Run `python3 tests/differential/interactive.py` after building agsh, or use
`scripts/check-interactive.sh` for the whole terminal suite. Set `AGSH` to
test a different binary. The reference is the system `/bin/bash` in a
separate controlling terminal with startup files disabled. Each shell gets
an isolated home and a FIFO that holds one background job open. The test
checks history recall, job IDs, shell and background PIDs, status after a
failure, a shell function in a pipeline, and state after `wait`. It normalizes
only the known process IDs in ID-bearing output. All other bytes must match.
