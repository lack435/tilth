"""Post `cross-review: success` on a commit when its cross-model review converges.

cross-review runs this as its --on-converged hook, with the facts as JSON on stdin. It fires only
when the reviewed change is exactly the committed change of `captured_head`, so the status never
covers uncommitted or later work. It posts with the `gh` sign-in of whoever runs the server. That
catches a skipped or stale review; it does not stop someone from posting the status by hand.
"""

import json
import re
import subprocess
import sys


def request(payload):
    """(commit, description) to post, or ValueError when the payload is not a converged review."""
    if payload.get("event") != "converged" or payload.get("outcome") != "converged":
        raise ValueError("not a converged review")
    if payload.get("tree_clean") is not True:
        raise ValueError("the reviewed change is not the commit's change")
    head = payload.get("captured_head")
    if not isinstance(head, str) or not re.fullmatch(r"[0-9a-f]{40}", head):
        raise ValueError(f"captured_head is not a full commit id: {head!r}")
    return head, f"converged by {payload.get('model')}, turn {payload.get('turn')}"[:140]


def run(*command, cwd=None):
    result = subprocess.run(command, cwd=cwd, capture_output=True, text=True, timeout=25)
    if result.returncode != 0:
        raise ValueError(f"{command[0]} failed: {(result.stderr or result.stdout).strip()}")
    return result.stdout.strip()


def main():
    try:
        payload = json.load(sys.stdin)
        head, description = request(payload)
        # Where the branch is pushed. `gh repo view` can answer with a fork's upstream, and origin's
        # fetch URL can differ from its push URL.
        origin = run("git", "remote", "get-url", "--push", "origin", cwd=payload["repo_root"])
        match = re.search(r"github\.com[/:]([^/]+/[^/]+?)(?:\.git)?/?$", origin)
        if not match:
            raise ValueError(f"origin is not on github.com: {origin}")
        run("gh", "api", f"repos/{match[1]}/statuses/{head}", "-f", "state=success",
            "-f", "context=cross-review", "-f", f"description={description}")
    except (ValueError, KeyError, OSError, subprocess.TimeoutExpired) as error:
        print(f"cross-review status not posted: {error}")
        return 1
    print(f"cross-review status posted on {head}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
