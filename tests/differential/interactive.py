#!/usr/bin/env python3
"""Compare live shell state in separate controlling terminals, including pipes."""
import os
import re
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "workflows"))
from terminal import BINARY, PROMPT, Terminal, environment


class InteractiveParity(unittest.TestCase):
    def exercise(self, program):
        tmp = tempfile.TemporaryDirectory(dir="/tmp", prefix="ags-diff-")
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name).resolve()
        env = environment(root / "state")
        bash = program != BINARY
        if bash:
            env.update(PS1="__prompt_$?__ ", HISTFILE=str(root / "bash-history"))
        args = ["--noprofile", "--noediting", "-i"] if bash else []
        shell = Terminal(root, env, *args, program=program)
        self.addCleanup(shell.close)
        shell.until(b"__prompt_0__ " if bash else PROMPT)

        def run(command, status=0):
            if bash:
                shell.send(command.encode() + b"\r")
                shell.until(f"__prompt_{status}__ ".encode())
            else:
                shell.run(command, status)

        if bash:
            run("set +H")  # macOS Bash 3 treats ! before a closing quote as history expansion.
        # A FIFO keeps the job alive until both direct and piped reads finish.
        os.mkfifo(root / "gate")
        run("echo history-canary")
        run("history | grep '[h]istory-canary' | wc -l > previous")
        run("cat < gate > /dev/null &")
        run('echo "$$ $!" > direct')
        run('echo "$$ $!" | cat > piped')
        run('jobs -p > direct-jobs')
        run('jobs -p | cat > piped-jobs')
        run('report() { echo "$$ $!"; }')
        run('report | cat > function-state')
        run('false', 1)
        run('echo "$?" | cat > last-status')
        run('echo done > gate')
        run('wait "$!"')
        run('echo "$$ $!" | cat > after-wait')
        shell_pid = shell.pid
        shell.eof()

        direct = (root / "direct").read_bytes()
        pid, job = direct.split()
        self.assertEqual(int(pid), shell_pid)
        self.assertTrue(job.isdigit())
        self.assertNotEqual(pid, job)
        result = {}
        for file in ("previous", "piped", "direct-jobs", "piped-jobs",
                     "function-state", "last-status", "after-wait"):
            data = (root / file).read_bytes()
            # Normalize only the two known IDs. Preserve missing or unexpected
            # IDs, whitespace, order and all remaining output bytes.
            known = {pid: b"SHELL", job: b"JOB"}
            result[file] = (data if file in ("previous", "last-status") else
                            re.sub(rb"\d+", lambda m: known.get(m[0], m[0]), data))
        return result

    def test_pipeline_state(self):
        expected = self.exercise(Path("/bin/bash"))
        self.assertEqual(expected["previous"].strip(), b"1")
        self.assertEqual(expected["piped"], b"SHELL JOB\n")
        self.assertEqual(expected["piped-jobs"], b"JOB\n")
        self.assertEqual(expected["last-status"], b"1\n")
        self.assertEqual(expected["after-wait"], b"SHELL JOB\n")
        actual = self.exercise(BINARY)
        for file, value in expected.items():
            with self.subTest(output=file):
                self.assertEqual(actual[file], value)


if __name__ == "__main__":
    unittest.main()
