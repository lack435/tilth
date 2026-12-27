"""Run every local check and exit non-zero if any fails: `py -3 tools/gate.py`.

Compiles once, then runs the suites side by side. CI also lints the markdown and checks that
AGENTS.md matches prompts/.
"""

import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CHECKS = {
    "fmt": ["cargo", "fmt", "--check"],
    "clippy": ["cargo", "clippy", "--all-targets", "--locked", "--", "-D", "warnings"],
    "lib tests": ["cargo", "test", "--locked", "--lib"],
    "bin and oracle tests": ["cargo", "test", "--locked", "--bins", "--test", "oracle"],
    "doc tests": ["cargo", "test", "--locked", "--doc"],
    "benchmark tests": [sys.executable, "-m", "unittest", "discover", "-s", "benchmark", "-p", "test_*.py"],
    # Uses target/debug/tilth, which the build step brings up to date for the oracle tests.
    "definition accuracy": [sys.executable, "benchmark/accuracy/accuracy.py", "fixture", "--check"],
}


def run(command):
    return subprocess.run(command, cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                          text=True, encoding="utf-8", errors="replace")


def main():
    started = time.monotonic()
    build = run(["cargo", "test", "--locked", "--no-run"])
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
