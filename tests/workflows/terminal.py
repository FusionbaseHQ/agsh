#!/usr/bin/env python3
"""Real controlling terminals, isolated state, no timing-based process selection."""
import fcntl
import json
import os
from pathlib import Path
import pty
import select
import signal
import struct
import subprocess
import tempfile
import termios
import time
import unittest

from run import BINARY, environment

PROMPT = b"\x1b]133;B\x07"
OUTPUT = b"\x1b]133;C\x07"
END = b"\x1b]133;D;"


class Terminal:
    def __init__(self, cwd, env, *args, program=BINARY):
        self.pending = b""
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.chdir(cwd)
            os.execve(program, [str(program), "--norc", *args], env)
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 120, 0, 0))

    def until(self, text):
        deadline = time.monotonic() + 8
        while text not in self.pending:
            delay = deadline - time.monotonic()
            if delay <= 0 or len(self.pending) > 1024**2 or not select.select([self.fd], [], [], delay)[0]:
                raise TimeoutError(text, self.pending[-400:])
            try:
                chunk = os.read(self.fd, 65536)
            except OSError as err:
                raise EOFError(self.pending[-400:]) from err
            if not chunk:
                raise EOFError(self.pending[-400:])
            self.pending += chunk
        data, _, self.pending = self.pending.partition(text)
        return data

    def send(self, value):
        os.write(self.fd, value)

    def start(self, command):
        self.send(command.encode() + b"\r")
        self.until(OUTPUT)

    def finish(self, status=0):
        data = self.until(END)
        code = int(self.until(b"\x07"))
        assert code == status, (code, status, data[-400:])
        self.until(PROMPT)
        return data

    def run(self, command, status=0):
        self.start(command)
        return self.finish(status)

    def close(self):
        if self.pid:
            try:
                os.kill(self.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            os.close(self.fd)
            for _ in range(250):
                if os.waitpid(self.pid, os.WNOHANG)[0]:
                    self.pid = None
                    return
                time.sleep(.01)
            raise TimeoutError("shell did not exit after closing PTY")

    def eof(self):
        self.send(b"\x04")
        for _ in range(500):
            pid, status = os.waitpid(self.pid, os.WNOHANG)
            if pid:
                self.pid = None
                os.close(self.fd)
                assert os.waitstatus_to_exitcode(status) == 0
                return
            if select.select([self.fd], [], [], .01)[0]:
                try:
                    os.read(self.fd, 65536)
                except OSError:
                    time.sleep(.01)
        raise TimeoutError("EOF")


class Projects(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(dir="/tmp", prefix="ags-")
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.env = environment(self.root / "state")
        self.env["AGSH_BROKER_SOCKET"] = str(Path(self.env["AGSH_BROKER_DIR"]) / "d.sock")
        self.cwd = self.root / "project"
        self.cwd.mkdir()

    def shell(self, *args):
        s = Terminal(self.cwd, self.env, *args)
        self.addCleanup(s.close)
        s.until(PROMPT)
        return s

    def test_suspend_resume_pipeline(self):
        s = self.shell()
        # A long-lived reader that retries EINTR even on Darwin.
        s.start("""python3 -u -c 'import sys; print("ready"); print(sys.stdin.readline().strip()); sys.stdin.read()' | cat""")
        s.until(b"ready\r\n")
        self.assertNotEqual(os.tcgetpgrp(s.fd), s.pid)
        s.send(b"\x1a")
        s.finish(128 + signal.SIGTSTP)
        self.assertEqual(os.tcgetpgrp(s.fd), s.pid)
        self.assertIn(b"Stopped", s.run("jobs -s"))
        s.run("bg")
        self.wait_stopped(s)
        s.start("fg")
        s.until(b"\x07")
        self.wait_foreground(s)
        s.send(b"through-pipe\r")
        s.until(b"through-pipe\r\nthrough-pipe\r\n")
        s.send(b"\x03")
        s.finish(130)
        self.assertIn(b"after\r\n", s.run("echo after"))
        s.run("fg %1", 1)
        s.run("true")
        s.eof()

    def wait_stopped(self, s):
        for _ in range(60):
            if b"Stopped" in s.run("jobs -s"):
                return
            time.sleep(.02)
        self.fail("background terminal reader did not stop")

    def wait_foreground(self, s):
        for _ in range(300):
            if os.tcgetpgrp(s.fd) != s.pid:
                return
            time.sleep(.01)
        self.fail("no terminal handoff")

    def test_modes_nested_shell_and_routing(self):
        s = self.shell()
        s.start("sh -c 'stty -echo; echo armed; kill -STOP $$; stty -a; stty echo'")
        s.until(b"armed\r\n")
        s.finish(128 + signal.SIGSTOP)
        self.assertIn(b"-echo", s.run("fg"))
        self.echo_probe(s)
        s.start("'" + str(BINARY) + "' --norc")
        s.until(PROMPT)
        self.assertIn(b"nested\r\n", s.run("echo nested"))
        s.send(b"exit\r")
        s.finish()
        s.run("set -o pipefail")
        s.run("/usr/bin/true | sh -c 'exit 9' | cat", 9)
        self.assertIn(b"0 9 0\r\n", s.run('echo "${PIPESTATUS[@]}"'))
        for cmd in ["echo ok", "/bin/echo ok", "f() { echo ok; }; f",
                    "echo ok | cat", "echo $(/bin/echo ok)", "pty /bin/echo ok"]:
            self.assertIn(b"ok", s.run(cmd))
        s.eof()

    def echo_probe(self, s):
        s.start("cat")
        self.wait_foreground(s)
        s.send(b"restored\r")
        data = b"restored\r\nrestored\r\n"
        s.until(data)
        s.send(b"\x04")
        s.finish()

    def check_vim(self):
        """Optional real editor probe, run explicitly with Projects.check_vim."""
        s = self.shell()
        s.start("""/usr/bin/vim -Nu NONE -n -i NONE -X --noplugin -c 'call setline(1,"working")' check.txt""")
        s.until(b"working")
        self.wait_foreground(s)
        s.until(b"\x1b[?25h")
        s.send(b"\x1a")
        s.finish(128 + signal.SIGTSTP)
        self.assertIn(b"Stopped", s.run("jobs -s"))
        s.start("fg")
        self.wait_foreground(s)
        s.until(b"\x1b[?25h")
        s.send(b"A again\x1b:wq\r")
        s.finish()
        self.assertEqual((self.cwd / "check.txt").read_bytes(), b"working again\n")
        self.echo_probe(s)
        s.eof()

    def test_exit_warns_about_stopped_jobs(self):
        warning = b"there are stopped jobs"
        s = self.shell()
        s.run("trap 'echo left > trap-ran' EXIT")
        s.start("cat")
        self.wait_foreground(s)
        s.send(b"\x1a")
        s.finish(128 + signal.SIGTSTP)
        # The first attempt warns, and an ordinary command in between re-arms it.
        for _ in range(2):
            s.start("exit 3")
            s.until(END + b"3\x07")
            s.until(warning)
            s.until(PROMPT)
            self.assertIn(b"Stopped", s.run("jobs -s"))
        s.send(b"\x04")
        s.until(warning)
        s.until(PROMPT)
        self.assertFalse((self.cwd / "trap-ran").exists())
        s.eof()
        self.assertTrue((self.cwd / "trap-ran").exists())

    def test_one_stage_stops(self):
        s = self.shell()
        s.run("sh -c 'kill -STOP $$; echo resumed' | cat", 128 + signal.SIGSTOP)
        self.assertIn(b"Stopped", s.run("jobs -s"))
        self.assertIn(b"resumed\r\n", s.run("fg"))
        s.eof()

    def test_mixed_pipeline(self):
        s = self.shell()
        s.run("set -o pipefail")
        s.run("printf ok | sh -c 'exit 9' | cat", 9)
        self.assertIn(b"0 9 0\r\n", s.run('echo "${PIPESTATUS[@]}"'))
        s.start("printf ok | sh -c 'echo running; exec sleep 15'")
        s.until(b"running\r\n")
        self.wait_foreground(s)
        s.send(b"\x1a")
        s.finish(128 + signal.SIGTSTP)
        s.run("true &")
        s.run("sleep .1")
        s.start("fg")
        self.wait_foreground(s)
        s.send(b"\x03")
        s.finish(130)
        self.echo_probe(s)
        s.eof()

    def test_completed_and_stopped_background(self):
        s = self.shell()
        s.run("sh -c 'sleep .1; exit 7' &")
        s.run("sleep .2")
        s.run("bg %1", 1)
        s.run("fg %1", 1)
        s.run("wait %1", 7)
        s.run("python3 -c 'import sys; sys.stdin.read()' &")
        self.wait_stopped(s)
        s.start("fg")
        self.wait_foreground(s)
        s.send(b"\x04")
        s.finish()
        s.eof()

    def test_pipeline_history_is_local_and_read_only(self):
        path = Path(self.env["AGSH_HISTORY_FILE"])
        s = self.shell()
        s.run("echo original-record")
        # A concurrent tab has appended a line unknown to this shell.
        with path.open("a") as out:
            out.write(json.dumps({"command": "echo other-tab"}) + "\n")
        s.run("history | cat > snapshot")
        view = (self.cwd / "snapshot").read_text()
        self.assertIn("echo original-record", view)
        self.assertNotIn("other-tab", view)
        self.assertEqual(view.count("history | cat > snapshot"), 1)
        s.run("history -c | cat")
        s.run("history list --json | cat > rich")
        self.assertIn(b"original-record", (self.cwd / "rich").read_bytes())
        s.eof()
        saved = path.read_bytes()
        self.assertEqual(saved.count(b"history | cat > snapshot"), 1)
        private = self.shell("--private")
        private.run("history | cat > empty")
        self.assertEqual((self.cwd / "empty").read_bytes(), b"")
        private.eof()
        self.assertEqual(path.read_bytes(), saved)

    def test_pipeline_jobs_are_display_only(self):
        s = self.shell()
        # Like the suspend/resume test, retry interrupted terminal reads on Darwin.
        s.run("python3 -c 'import sys; sys.stdin.read()' &")
        self.wait_stopped(s)
        s.run("jobs -p > direct")
        s.run("jobs -s -p %+ | cat > listed")
        pid = (self.cwd / "direct").read_bytes()
        self.assertTrue(pid.strip().isdigit())
        self.assertEqual((self.cwd / "listed").read_bytes(), pid)
        diagnostic = b"wait: %1: no such job"
        self.assertEqual(s.run("wait %1 | cat").count(diagnostic + b"\r\n"), 1)
        self.assertNotIn(diagnostic, s.run("wait %1 2> error | cat"))
        self.assertNotIn(diagnostic, s.run("wait %1 2>&1 | cat > merged"))
        for file in ("error", "merged"):
            self.assertEqual((self.cwd / file).read_bytes(), diagnostic + b"\n")
        self.assertIn(b"Stopped", s.run("jobs -s"))
        s.start("fg")
        self.wait_foreground(s)
        s.send(b"\x04")
        s.finish()
        s.eof()

    def test_history_request_after_resume(self):
        # Hold the worker before its first history request, then resume it
        # through the job table after the initial foreground wait has returned.
        s = self.shell()
        gate = self.cwd / "gate"
        os.mkfifo(gate)
        with os.fdopen(os.open(gate, os.O_RDWR | os.O_NONBLOCK), "wb", buffering=0) as writer:
            s.run("echo before-suspend")
            s.run("""delayed() { sh -c 'echo poised >&2; read reply < gate'; history; }""")
            s.start("delayed | cat")
            s.until(b"poised\r\n")
            s.send(b"\x1a")
            s.finish(128 + signal.SIGTSTP)
            writer.write(b"go\n")
            self.assertIn(b"echo before-suspend", s.run("fg"))
        s.eof()

    def test_nested_pipeline_job_control(self):
        rounds = int(os.environ.get("AGSH_STRESS_ROUNDS", "4"))
        self.assertTrue(1 <= rounds <= 100)
        s = self.shell()
        for iteration in range(rounds):
            with self.subTest(iteration=iteration):
                s.start("'" + str(BINARY) + "' --norc --private")
                s.until(PROMPT)
                nested = os.tcgetpgrp(s.fd)
                self.assertNotEqual(nested, s.pid)
                s.start("echo ready | sh -c 'cat; exec sleep 15'")
                s.until(b"ready\r\n")
                job = os.tcgetpgrp(s.fd)
                self.assertNotIn(job, (nested, s.pid))
                s.send(b"\x1a")
                s.finish(128 + signal.SIGTSTP)
                self.assertEqual(os.tcgetpgrp(s.fd), nested)
                self.assertIn(f"{job}\r\n".encode(), s.run("jobs -s -p | cat"))
                s.start("fg")
                for _ in range(300):
                    if os.tcgetpgrp(s.fd) == job:
                        break
                    time.sleep(.01)
                self.assertEqual(os.tcgetpgrp(s.fd), job)
                s.send(b"\x03")
                s.finish(130)
                self.assertEqual(os.tcgetpgrp(s.fd), nested)
                s.send(b"exit 0\r")
                s.finish()
                self.assertEqual(os.tcgetpgrp(s.fd), s.pid)
                s.start("sh -c 'echo running; exec sleep 15' | cat")
                s.until(b"running\r\n")
                s.send(b"\x03")
                s.finish(130)
                self.assertEqual(os.tcgetpgrp(s.fd), s.pid)
                self.echo_probe(s)
        s.eof()

    def test_project_history(self):
        # The newest match is in another directory. Narrow the picker before
        # accepting so that returning to this directory runs its own command.
        history = Path(self.env["AGSH_HISTORY_FILE"])
        history.write_text("".join(json.dumps(dict(command="echo " + label, cwd=str(cwd),
            exit_code=0, started_at=n, duration_ms=0, hostname="h", project=None)) + "\n"
            for n, (cwd, label) in enumerate([(self.cwd, "local-test"),
                                               (self.root, "other-test")], 1)))
        s = self.shell()
        s.send(b"\x12")
        s.until(b"global/fuzzy")
        s.send(b"\x12")
        s.until(b"directory/fuzzy")
        s.send(b"\r")
        s.until(OUTPUT)
        self.assertIn(b"local-test\r\n", s.finish())
        s.eof()

    def test_private_and_recovery(self):
        history = Path(self.env["AGSH_HISTORY_FILE"])
        history.write_text('{"command":"echo NEVER_HISTORY","cwd":"/"}\n')
        self.env["DEMO_TOKEN"] = "DONT_SUGGEST"
        p = self.shell("--private")
        p.start("echo PRIVATE_CANARY")
        data = p.finish()
        self.assertNotIn(b"]2;echo PRIVATE", data)
        self.assertIn(b"PRIVATE_CANARY\r\n", data)
        self.assertNotIn(b"NEVER_HISTORY", p.run("history"))
        p.send(b"export DEMO_TOKEN=\t")
        screen = p.until(PROMPT)
        p.send(b"\x03")
        self.assertNotIn(b"DONT_SUGGEST", screen + p.until(b"^C"))
        p.until(PROMPT)
        p.run("semantic echo PRIVATE_OUTPUT")
        for cmd in ("keep -- echo no", "sessions", "resume list"):
            self.assertIn(b"private", p.run(cmd, 1))
        p.run("true")
        p.eof()
        for key in ("AGSH_SESSION_DIR", "AGSH_TRACE_DIR", "AGSH_BROKER_DIR"):
            self.assertEqual(list(Path(self.env[key]).iterdir()), [])
        self.assertNotIn("PRIVATE", history.read_text())
        s = self.shell()
        s.run("export LATER")
        s.run("declare -i COUNT=7")
        s.run("export DEMO_TOKEN=NO_REPLAY")
        s.run("echo once >> count")
        s.close()
        t = self.shell()
        preview = t.run("resume preview")
        self.assertIn(b"LATER", preview)
        self.assertIn(b"COUNT", preview)
        self.assertNotIn(b"NO_REPLAY", preview)
        self.assertIn(b"unset\r\n", t.run('echo "${COUNT-unset}"'))
        t.run("resume")
        self.assertIn(b"42:yes:DONT_SUGGEST\r\n", t.run(
            "COUNT=6*7; LATER=yes; sh -c 'printf \"%s:%s:%s\\n\" \"$1\" \"$LATER\" \"$DEMO_TOKEN\"' x \"$COUNT\""))
        self.assertEqual((self.cwd / "count").read_text(), "once\n")
        t.run("resume list", 1)
        t.run("true")
        t.eof()

    def test_reconnect_same_process(self):
        def stop():
            subprocess.run([BINARY, "-c", "keep stop"], cwd=self.cwd, env=self.env,
                           timeout=8, capture_output=True)
        self.addCleanup(stop)
        s = self.shell()
        s.start("keep -- sh -c 'echo $$ >> starts; echo server-$$; exec cat'")
        s.until(b"\x07")
        s.until(b"server-")
        identity = s.until(b"\r\n")
        self.assertTrue(identity.isdigit(), identity)
        s.send(b"\x1d")
        s.finish()
        s.eof()
        t = self.shell()
        t.start("keep attach k1")
        t.until(b"server-" + identity)
        t.send(b"live-check\r")
        t.until(b"live-check\r\nlive-check\r\n")
        t.send(b"\x1d")
        t.finish()
        self.assertEqual((self.cwd / "starts").read_bytes(), identity + b"\n")
        t.run("keep kill k1")
        t.eof()


if __name__ == "__main__":
    unittest.main()
