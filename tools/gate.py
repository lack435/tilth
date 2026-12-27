"""Run every local check and exit non-zero if any fails: `py -3 tools/gate.py`.

Compiles once, then runs the checks side by side. CI also runs what needs another toolchain, the
release profile, the network or Linux: see the workflow table in CLAUDE.md.
"""

import os
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CHECKS = {
    "fmt": ["cargo", "fmt", "--all", "--check"],
    "clippy": ["cargo", "clippy", "--locked", "--workspace", "--all-targets", "--features", "tilth/panic-probe",
               "--", "-D", "warnings"],
    "tests": ["cargo", "test", "--locked", "--workspace", "--no-fail-fast"],
    "docs": ["cargo", "doc", "--workspace", "--no-deps", "--locked"],
    "size self-test": [sys.executable, "scripts/check/size.py", "--self-test"],
    "accuracy script tests": [sys.executable, "-m", "unittest", "discover", "-s", "benchmark", "-p", "test_*.py"],
    "release script tests": [sys.executable, "-m", "unittest", "discover", "-s", "tools", "-p", "test_*.py"],
    # Uses target/debug/tilth, which the build step brings up to date.
    "definition accuracy": [sys.executable, "benchmark/accuracy/accuracy.py", "fixture", "--check"],
}


def run(command):
    # Only rustdoc reads RUSTDOCFLAGS, but doc tests do too, so it is set for `cargo doc` alone.
    env = {**os.environ, "RUSTDOCFLAGS": "-D warnings"} if command[:2] == ["cargo", "doc"] else None
    return subprocess.run(command, cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                          text=True, encoding="utf-8", errors="replace", env=env)


def main():
    started = time.monotonic()
    for command in (["cargo", "build", "--locked"], ["cargo", "test", "--locked", "--workspace", "--no-run"]):
        build = run(command)
        if build.returncode != 0:
            print(build.stdout)
            print("GATE FAILED: build")
            return 1
    with ThreadPoolExecutor() as pool:
        results = dict(zip(CHECKS, pool.map(run, CHECKS.values())))
    failed = [name for name, result in results.items() if result.returncode != 0]
    for name, result in results.items():
        print(f"{'FAIL' if name in failed else 'ok':4} {name}")
        for line in result.stdout.splitlines():
            if name in failed or line.startswith("test result:"):
                print(f"     {line}")
    print(f"GATE {'FAILED: ' + ', '.join(failed) if failed else 'PASSED'} in {time.monotonic() - started:.0f}s")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
