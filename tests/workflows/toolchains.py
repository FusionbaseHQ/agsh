#!/usr/bin/env python3
"""Optional offline acceptance tasks with real installed tools, no project dependencies."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

from run import BINARY, environment


def installed(name):
    exe = shutil.which(name)
    if not exe:
        raise RuntimeError(f"{name} is needed for these optional checks")
    return Path(exe).absolute().parent


def main():
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        work = root / "example project"
        work.mkdir()
        env = environment(root / "state")
        # Use the selected Rust binaries directly, keeping rustup state out of the child.
        cargo_bin = Path(subprocess.check_output(
            ["rustup", "which", "cargo"], text=True, timeout=10).strip()).parent
        env.update(PATH=os.pathsep.join(map(str, (cargo_bin, installed("node"),
                                               installed("npm"), "/usr/bin", "/bin"))),
                   CARGO_NET_OFFLINE="true", npm_config_offline="true",
                   npm_config_update_notifier="false", npm_config_audit="false")
        (work / "Cargo.toml").write_text(
            '[package]\nname="local_fixture"\nversion="0.0.1"\nedition="2021"\n')
        (work / "src").mkdir()
        lib = work / "src/lib.rs"
        lib.write_text("#[test]\nfn local_fixture() { assert_eq!(2 + 2, 4); }\n")
        (work / "package.json").write_text('{"scripts":{"test":"node test.js"}}')
        (work / "test.js").write_text(
            "require('node:assert').strictEqual(process.env.FIXTURE, 'two words');\n"
            "console.log('node-ok');\n")

        def run(source, status=0):
            p = subprocess.run([BINARY, "-c", source], cwd=work, env=env,
                               stdin=subprocess.DEVNULL, capture_output=True, timeout=45)
            assert p.returncode == status, (source, p.returncode, p.stdout, p.stderr)
            return p.stdout, p.stderr

        run("git init -q && git add src/lib.rs")
        assert run("git diff --cached --name-only | cat")[0] == b"src/lib.rs\n"
        assert b"1 passed" in run("cargo test --offline --quiet")[0]
        lib.write_text("#[test]\nfn local_fixture() { panic!(\"failure-marker\"); }\n")
        out, err = run("cargo test --offline --quiet", 101)
        assert b"failure-marker" in out and b"test failed" in err
        assert run("FIXTURE='two words' npm test --silent")[0] == b"node-ok\n"
        assert run("git diff --name-only > changed && cat changed")[0] == b"src/lib.rs\n"
        if shutil.which("docker"):
            env["PATH"] += os.pathsep + str(installed("docker"))
            assert b"Docker version" in run("docker --version")[0]
            print("Docker CLI version passed (no daemon access)")
        print("Git, Cargo success and failure, and npm passed")


if __name__ == "__main__":
    main()
