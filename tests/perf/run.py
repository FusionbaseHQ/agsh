#!/usr/bin/env python3
"""Offline release benchmarks. Build with cargo build --locked --release first."""
import argparse
import fcntl
import json
import math
import os
from pathlib import Path
import platform
import pty
import random
import resource
import select
import shutil
import signal
import statistics
import struct
import subprocess
import sys
import tempfile
import termios
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from workflows.run import environment  # noqa: E402

PROMPT = b"\x1b]133;B\x07"


def wait_for(fd, marker, pending=b""):
    pending = bytearray(pending)
    deadline = time.monotonic() + 5
    while marker not in pending:
        timeout = deadline - time.monotonic()
        if timeout <= 0 or len(pending) > 1024 * 1024 or not select.select([fd], [], [], timeout)[0]:
            raise TimeoutError((marker, pending[-160:]))
        chunk = os.read(fd, 65536)
        if not chunk:
            raise EOFError(marker)
        pending.extend(chunk)
    return pending.partition(marker)[2]


def terminal(binary, cwd, env, n):
    start = time.perf_counter_ns()
    pid, fd = pty.fork()
    if pid == 0:
        os.chdir(cwd)
        os.execve(binary, [str(binary), "--norc"], env)
    try:
        fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 120, 0, 0))
        wait_for(fd, PROMPT)
        times = {"prompt": (time.perf_counter_ns() - start) / 1e6}
        for name, keys, marker in [
            ("search", b"\x12", f"1/{n}  enter run".encode()),
            ("select", b"\x1b[B", f"2/{n}  enter run".encode()),
            ("cancel", b"\x03", PROMPT),
            ("repaint", b"x", PROMPT),
        ]:
            start = time.perf_counter_ns()
            os.write(fd, keys)
            wait_for(fd, marker)
            times[name] = (time.perf_counter_ns() - start) / 1e6
        os.write(fd, b"\x15echo agshready")
        wait_for(fd, b"agshready")
        start = time.perf_counter_ns()
        os.write(fd, b"\r")
        pending = wait_for(fd, b"\x07agshready\r\n")
        times["enter_to_output"] = (time.perf_counter_ns() - start) / 1e6
        pending = wait_for(fd, b"\x1b]133;D;0\x07", pending)
        # A command-end marker can precede the editor restoring raw mode.
        # Ctrl-D in cooked mode may be consumed by the line discipline.
        wait_for(fd, PROMPT, pending)
        os.write(fd, b"\x04")
        return times
    finally:
        failed = sys.exc_info()[0] is not None
        for _ in range(250):
            ended, status = os.waitpid(pid, os.WNOHANG)
            if ended:
                os.close(fd)
                if not failed:
                    assert os.waitstatus_to_exitcode(status) == 0, status
                break
            time.sleep(.005)
        else:
            os.kill(pid, signal.SIGKILL)
            os.waitpid(pid, 0)
            os.close(fd)
            if not failed:
                raise TimeoutError("shell did not exit")


def run(root, binary, samples, streams):
    env = environment(root / "state")
    plain, empty, repo = (root / p for p in ("plain", "empty", "worktree"))
    plain.mkdir()
    for path in (empty, repo):
        path.mkdir()
        subprocess.run(["git", "init", "-q"], env=env, cwd=path, check=True, timeout=10)
    for i in range(1000):
        (repo / f"item-{i}").write_text("data\n")
    single = root / "standalone" / "agsh"
    single.parent.mkdir()
    shutil.copy2(binary, single)
    assert binary.with_name("agsh-exec-helper").exists(), "build both binaries"
    batch = "; ".join(["/usr/bin/true"] * 20)
    cases = {
        "plain": (plain, binary, "true", 0),
        "git": (empty, binary, "true", 0),
        "populated_git": (repo, binary, "true", 0),
        "external": (plain, binary, "/usr/bin/true", 0),
        "20_with_helper": (plain, binary, batch, 0),
        "20_standalone": (plain, single, batch, 0),
        "pipeline": (plain, binary, "printf x | cat | cat", 1),
    }
    if streams:
        for mb in (0, 1, 100):
            size = mb * 1024 * 1024
            with (plain / f"data{mb}").open("wb") as file:
                file.truncate(size)
            cases[f"stream_{mb}MiB"] = (plain, binary, f"cat data{mb} | cat", size)
    rng = random.Random(42)
    values = {k: [] for k in cases}
    for i in range(-3, samples):
        names = list(cases)
        rng.shuffle(names)
        for k in names:
            cwd, program, source, size = cases[k]
            with tempfile.TemporaryFile(dir=root) as out:
                start = time.perf_counter_ns()
                r = subprocess.run([program, "-c", source], env=env, cwd=cwd,
                                   stdin=subprocess.DEVNULL, stdout=out,
                                   stderr=subprocess.PIPE, timeout=15, check=True)
                elapsed = (time.perf_counter_ns() - start) / 1e6
                assert not r.stderr and out.tell() == size, (k, r.stderr, out.tell())
                out.seek(0)
                if size == 1:
                    assert out.read() == b"x"
                else:
                    while chunk := out.read(65536):
                        assert not chunk.strip(b"\0")
                if i >= 0:
                    values[k].append(elapsed)
    for n in (100, 50_000):
        history = environment(root / str(n))
        # Never reuse a history modified by the previous interactive sample.
        seed = root / f"seed-{n}"
        with seed.open("w") as file:
            for i in range(n):
                print(json.dumps(dict(command=f"echo example-{i:06d}", cwd="/example",
                                      exit_code=0, started_at=1700000000 + i)), file=file)
        for i in range(-3, samples):
            shutil.copyfile(seed, history["AGSH_HISTORY_FILE"])
            for name, elapsed in terminal(binary, plain, history, n).items():
                if i >= 0:
                    values.setdefault(f"{name}_{n}", []).append(elapsed)
    for k, timings in values.items():
        p95 = sorted(timings)[math.ceil(len(timings) * .95) - 1]
        print(f"{k:24} {statistics.median(timings):8.3f} {p95:8.3f}")
    print("Child peak RSS (platform units)", resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/release/agsh"))
    parser.add_argument("--samples", type=int, default=20)
    parser.add_argument("--streams", action="store_true", help="include 0/1/100 MiB file pipelines")
    args = parser.parse_args()
    if args.samples < 1:
        parser.error("--samples must be positive")
    print(platform.platform(), platform.machine(), args.binary, args.samples, "samples, median/p95 ms")
    with tempfile.TemporaryDirectory() as tmp:
        run(Path(tmp).resolve(), args.binary.resolve(), args.samples, args.streams)
