#!/usr/bin/env python3
"""Offline, isolated development tasks for the built shell."""
import fcntl
import os
from pathlib import Path
import pty
import select
import socket
import struct
import subprocess
import tempfile
import termios
import time
import unittest

BINARY = Path(os.environ.get("AGSH", "target/debug/agsh")).resolve()


def environment(root):
    env = dict(PATH="/usr/bin:/bin", LC_ALL="C", TERM="xterm-256color",
               GIT_CONFIG_NOSYSTEM="1", AGSH_NORC="1")
    for key in ("HOME", "TMPDIR", "XDG_CONFIG_HOME", "XDG_DATA_HOME",
                "XDG_STATE_HOME", "XDG_CACHE_HOME", "AGSH_TRACE_DIR",
                "AGSH_SESSION_DIR", "AGSH_BROKER_DIR"):
        p = root / key
        p.mkdir(mode=0o700, parents=True, exist_ok=True)
        env[key] = str(p)
    for key in ("AGSH_HISTORY_FILE", "AGSH_TRUST_FILE"):
        env[key] = str(root / key)
    return env


class Development(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name).resolve()
        self.cwd = root / "example project"
        self.cwd.mkdir()
        self.env = environment(root / "state")

    def invoke(self, *args, program=BINARY, data=b"", **kw):
        return subprocess.run([program, *args], env=self.env, cwd=self.cwd,
                              input=data, capture_output=True, timeout=15, **kw)

    def test_retention(self):
        root = Path(self.env["AGSH_TRACE_DIR"])
        config = self.cwd / "token.toml"
        self.env["AGSH_TOKEN_CONFIG"] = str(config)

        def configure(age, enabled):
            config.write_text(f'[storage]\nraw_retention = "{age}"\nexpire_raw = {enabled}\n')

        def seed(name, age):
            path = root / name
            path.write_bytes(b"canary")
            path.chmod(0o600)
            os.utime(path, (time.time() - age,) * 2)
            return path

        old = seed("1_cmd_0000000000000001.out", 86400 * 20)
        future = seed("1_cmd_0000000000000002.out", -86400)
        unrelated = seed("1_cmd_invalid.err", 86400 * 20)
        link = root / "1_cmd_0000000000000001.err"
        link.symlink_to(unrelated)
        self.invoke("--output", "semantic", "-c", "echo fresh", check=True)
        self.assertTrue(old.exists())
        for age in ("0d", "oops", "9999999999999999999d"):
            configure(age, "true")
            self.assertNotEqual(self.invoke("-c", "agtrace prune --apply").returncode, 0)
        configure("14d", "false")
        self.assertIn(b"eligible=1", self.invoke("-c", "agtrace storage", check=True).stdout)
        self.assertNotEqual(self.invoke("-c", "agtrace prune --apply").returncode, 0)
        configure("14d", "true")
        self.assertIn(old.name.encode(), self.invoke("-c", "agtrace prune --dry-run", check=True).stdout)
        before = set(root.iterdir())
        for cmd in ("agtrace storage", "agtrace prune --dry-run"):
            self.invoke("--output", "semantic", "-c", cmd, check=True)
            self.assertEqual(set(root.iterdir()), before)
        with old.open("rb") as reader:
            from concurrent.futures import ThreadPoolExecutor
            with ThreadPoolExecutor(max_workers=2) as pool:
                results = list(pool.map(lambda _: self.invoke("-c", "agtrace prune --apply"), range(2)))
            self.assertEqual([r.returncode for r in results], [0, 0])
            self.assertFalse(old.exists())
            self.assertEqual(reader.read(), b"canary")
        seed(old.name, 86400 * 20)
        self.invoke("--output", "semantic", "-c", "echo fresh", check=True)
        self.assertFalse(old.exists())
        self.assertTrue(link.is_symlink() and future.exists() and unrelated.exists())

    def test_private_launch(self):
        for arg in ("--keep", "--attach"):
            self.assertIn(b"private", self.invoke("--private", arg).stderr)
        for cmd in ("keep list", "sessions", "agjob true", "resume", "agtrace storage"):
            self.assertIn(b"private", self.invoke("--private", "-c", cmd).stderr)
        r = self.invoke("--private", "-c", "echo ok | cat; echo yes >result")
        self.assertEqual((r.returncode, r.stdout, r.stderr), (0, b"ok\n", b""))
        self.assertEqual((self.cwd/"result").read_bytes(), b"yes\n")
        self.invoke("--private", "--output", "semantic", "-c", "echo private", check=True)
        self.assertEqual(list(Path(self.env["AGSH_TRACE_DIR"]).iterdir()), [])

    def test_function_entry_points(self):
        source = b"f () {\n  echo ok\n}\nf\n"
        (self.cwd / "sample").write_bytes(source)
        for args in (["sample"], [], ["-c", source.decode()],
                     ["-c", "source ./sample"], ["-c", ". ./sample"]):
            with self.subTest(args=args):
                r = self.invoke(*args, data=source if not args else b"")
                self.assertEqual((r.returncode, r.stdout, r.stderr), (0, b"ok\n", b""))

    def test_initial_working_directory(self):
        for inherited in (None, "/missing"):
            with self.subTest(pwd=inherited):
                if inherited:
                    self.env["PWD"] = inherited
                r = self.invoke("-c", """printf '%s\\n' "$PWD"; sh -c 'echo "$PWD"'""")
                self.assertEqual(r.stdout, (os.fsencode(self.cwd) + b"\n") * 2)

    def test_git_status_is_explicit(self):
        self.invoke("init", "-q", program="git", check=True)
        log = self.cwd / "trace.jsonl"
        self.env["GIT_TRACE2_EVENT"] = str(log)
        self.invoke("-c", "true", check=True)
        self.assertFalse(log.exists(), "automatic history must not spawn git")
        self.invoke("-c", "agcontext --json", check=True)
        self.assertIn('"status"', log.read_text())

    def test_first_prompt_ignores_stalled_broker(self):
        with tempfile.TemporaryDirectory(dir="/tmp") as tmp, socket.socket(socket.AF_UNIX) as sock:
            self.env["AGSH_BROKER_SOCKET"] = str(Path(tmp) / "broker")
            sock.bind(self.env["AGSH_BROKER_SOCKET"])
            sock.listen()
            master, slave = pty.openpty()
            try:
                fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 120, 0, 0))
                p = subprocess.Popen([BINARY], cwd=self.cwd, env=self.env, stdin=slave,
                                     stdout=slave, stderr=slave)
                try:
                    deadline = time.monotonic() + 3
                    data = bytearray()
                    while b"\x1b]133;B\x07" not in data:
                        remaining = deadline - time.monotonic()
                        self.assertGreater(remaining, 0)
                        self.assertTrue(select.select([master], [], [], remaining)[0], "no prompt")
                        data.extend(os.read(master, 8192))
                        self.assertLess(len(data), 65536)
                    os.write(master, b"\x04")
                    self.assertEqual(p.wait(timeout=3), 0)
                finally:
                    if p.poll() is None:
                        p.kill()
                        p.wait(timeout=3)
            finally:
                os.close(master)
                os.close(slave)

    def test_virtualenv(self):
        # --without-pip avoids network and the optional ensurepip package.
        self.invoke("-m", "venv", "--without-pip", ".venv", program="python3", check=True)
        (self.cwd / "test_app.py").write_text("import sys\nassert sys.prefix == sys.argv[1]\n")
        result = self.invoke("-c", """
            before="$PATH"
            source .venv/bin/activate &&
            command -v python &&
            python test_app.py "$PWD/.venv" &&
            deactivate &&
            test "$before" = "$PATH" &&
            test -z "$VIRTUAL_ENV"
        """)
        self.assertEqual((result.returncode, result.stdout, result.stderr),
                         (0, os.fsencode(self.cwd / ".venv/bin/python") + b"\n", b""))

    def test_original_runner(self):
        # agsh launches an unchanged Bash runner. Bash owns the array syntax.
        (self.cwd / "runner").write_text(
            'items=(one "two words")\nprintf "%s\\n" "${items[1]}" "$0" "$@"\n'
            "printf 'a\\000b\\377' | cat >result\n"
            "printf 'a\\000b\\377'\nprintf 'diagnostic\\n' >&2\nexit 7\n")
        direct = self.invoke("--norc", "runner", "a b", program="/bin/bash")
        self.assertEqual(direct.returncode, 7)
        expected = (self.cwd / "result").read_bytes()
        (self.cwd / "result").unlink()
        wrapped = self.invoke("-c", "/bin/bash --norc runner 'a b'")
        self.assertEqual((direct.returncode, direct.stdout, direct.stderr),
                         (wrapped.returncode, wrapped.stdout, wrapped.stderr))
        self.assertEqual((self.cwd / "result").read_bytes(), expected)
        self.assertEqual(list(Path(self.env["AGSH_TRACE_DIR"]).iterdir()), [])

    def test_tty_output_is_not_interactive_input(self):
        cfg = self.cwd / "token.toml"
        cfg.write_text('[mode]\ndefault = "semantic"\n')
        self.env["AGSH_TOKEN_CONFIG"] = str(cfg)
        (self.cwd / "script").write_text('echo "$1"\n')
        for args, data in [(["-c", "echo ok"], b""), (["--norc", "script", "ok"], b""),
                           ([], b"echo ok\n")]:
            with self.subTest(args=args):
                master, slave = pty.openpty()
                try:
                    r = subprocess.run([BINARY, *args], input=data, cwd=self.cwd,
                                       stdout=slave, stderr=subprocess.PIPE,
                                       env=self.env, timeout=5)
                    self.assertEqual((r.returncode, r.stderr), (0, b""))
                    os.set_blocking(master, False)
                    self.assertEqual(os.read(master, 8192).replace(b"\r\n", b"\n"), b"ok\n")
                finally:
                    os.close(slave)
                    os.close(master)
        # Even two TTYs do not make a script or command string interactive.
        master, slave = pty.openpty()
        try:
            for args in (["-c", "echo ok"], ["script", "ok"]):
                r = subprocess.run([BINARY, *args], cwd=self.cwd, stdin=slave, stdout=slave,
                                   stderr=subprocess.PIPE, env=self.env, timeout=5)
                self.assertEqual((r.returncode, r.stderr), (0, b""))
                os.set_blocking(master, False)
                self.assertEqual(os.read(master, 8192).replace(b"\r\n", b"\n"), b"ok\n")
        finally:
            os.close(slave)
            os.close(master)
        self.assertEqual(list(Path(self.env["AGSH_TRACE_DIR"]).iterdir()), [])
        self.env["AGSH_OUTPUT_MODE"] = "semantic"
        self.assertIn(b'"exit_code"', self.invoke("-c", "echo ok", check=True).stdout)
        self.assertEqual(self.invoke("--output", "raw", "-c", "echo ok", check=True).stdout,
                         b"ok\n")
        del self.env["AGSH_OUTPUT_MODE"]
        r = self.invoke("--output", "semantic", "-c", "echo ok", check=True)
        self.assertIn(b'"exit_code"', r.stdout)


if __name__ == "__main__":
    unittest.main()
