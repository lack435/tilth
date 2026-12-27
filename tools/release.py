"""The mechanical steps of a release, around its review.

    py -3 tools/release.py prepare 0.18.0-lack.3    # raise the version, run the gate, open the pull request
    py -3 tools/release.py publish 0.18.0-lack.3    # after the merge: tag, wait for the build, check the download

Whether to release is the maintainer's to say; run neither before they have. `prepare` works on a
branch of its own from origin/main, in this checkout, which must be clean. `publish` refuses a
version whose pull request is not merged and reviewed, or while `main` is not green on it. Either
goes on where it stopped when it is run again: `prepare` on its branch, and `publish` from the tag.
"""

import argparse
import hashlib
import json
import re
import subprocess
import sys
import tempfile
import time
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REPO = "lack435/tilth"
WINDOWS = "tilth-x86_64-pc-windows-msvc.zip"
# Each file that says the version, how it says it, and how often.
SAID_IN = {
    "Cargo.toml": [(r'^version = "{}"', 1), (r'^tilth-core = .*version = "={}"', 2)],
    "crates/tilth-core/Cargo.toml": [(r'^version = "{}"', 1)],
    "npm/package.json": [(r'^  "version": "{}"', 1)],
    "garden.json": [(r'^  "version": "{}"', 1)],
    "Cargo.lock": [(r'^name = "tilth(?:-core)?"\nversion = "{}"', 2)],
    "fuzz/Cargo.lock": [(r'^name = "tilth(?:-core)?"\nversion = "{}"', 2)],
}


class Refused(Exception):
    """A reason to stop that the caller can act on."""


def run(*command, cwd=ROOT, check=True):
    done = subprocess.run(command, cwd=cwd, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          text=True, encoding="utf-8", errors="replace")
    if check and done.returncode != 0:
        raise Refused(f"`{' '.join(command)}` failed:\n{done.stdout}{done.stderr}")
    return done.stdout.strip()


def shown(*command):
    """Runs a long command with its output on the terminal."""
    if subprocess.run(command, cwd=ROOT).returncode != 0:
        raise Refused(f"`{' '.join(command)}` failed")


def gh(*args):
    return json.loads(run("gh", *args))


def numbers(version):
    """`version` as what orders it: 0.18.0-lack.2 comes before 0.18.0-lack.10."""
    match = re.fullmatch(r"(\d+)\.(\d+)\.(\d+)-lack\.(\d+)", version)
    if not match:
        raise Refused(f"{version} is no version of the fork: they read 0.18.0-lack.3")
    return tuple(map(int, match.groups()))


def raised(name, text, old, new):
    """The text of the file `name` with `new` wherever it said `old` as its version."""
    for pattern, times in SAID_IN[name]:
        pattern = pattern.format(re.escape(old))
        text, found = re.subn(pattern, lambda hit: hit[0].replace(old, new), text, flags=re.M)
        if found != times:
            raise Refused(f"{name} says {old} {found} times where {times} were expected ({pattern})")
    return text


def version_in(manifest):
    return re.search(r'^version = "(.*)"', manifest, re.M)[1]


def edit_all(old, new):
    """Raises the version in every file, or in none when one does not say it as expected."""
    edited = {}
    for name in SAID_IN:
        # As bytes, so that the file keeps its line ends.
        text = (ROOT / name).read_bytes().decode("utf-8")
        unix = text.replace("\r\n", "\n")
        out = raised(name, unix, old, new)
        edited[name] = out.replace("\n", "\r\n") if unix != text else out
    for name, text in edited.items():
        (ROOT / name).write_bytes(text.encode("utf-8"))


def check_lockfiles():
    """That both lockfiles say what the manifests do. A clone, as cargo refuses to read `fuzz/` in a
    worktree that is inside another checkout."""
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as folder:
        run("git", "clone", "-q", "--no-hardlinks", str(ROOT), folder)
        for manifest in ("Cargo.toml", "fuzz/Cargo.toml"):
            run("cargo", "metadata", "--locked", "--format-version", "1", "--manifest-path", manifest, cwd=folder)


def merged_since(tag):
    """A line for each pull request merged since `tag`, oldest first."""
    log = run("git", "log", "--first-parent", "--reverse", "--format=%s%x00%b%x01", f"{tag}..HEAD")
    found = re.findall(r"Merge pull request #(\d+) from [^\0]*\0\s*([^\n\x01]*)", log)
    return [f"- {title} (#{number})" for number, title in found]


def prepare(version, trailer, footer, is_dry):
    if run("git", "status", "--porcelain"):
        raise Refused("the checkout has changes that are not committed")
    run("git", "fetch", "-q", "origin")
    old = version_in(run("git", "show", "origin/main:Cargo.toml"))
    if numbers(version) <= numbers(old):
        raise Refused(f"{version} does not come after {old}")
    branch = f"release-{version}"
    if run("git", "branch", "--show-current") != branch:
        run("git", "switch", "-q", "--no-track", "-c", branch, "origin/main")
    elif run("git", "merge-base", "origin/main", "HEAD") != run("git", "rev-parse", "origin/main"):
        raise Refused(f"origin/main has moved on: merge it into {branch}, or start again without that branch")
    changes = merged_since(f"v{old}")
    if version_in(run("git", "show", "HEAD:Cargo.toml")) != version:
        edit_all(old, version)
        message = f"chore: release {version}" + (f"\n\n{trailer}" if trailer else "")
        run("git", "commit", "-q", "-a", "-m", message)
    check_lockfiles()
    shown(sys.executable, "tools/gate.py")
    body = f"Raises the version to `{version}`. Since `{old}`:\n\n" + "\n".join(changes or ["- nothing merged"])
    body += f"\n\n{footer}" if footer else ""
    if is_dry:
        print(f"dry run: {branch} is committed and not pushed. The pull request would say:\n\n{body}")
        return
    run("git", "push", "-q", "-u", "origin", branch)
    opened = gh("pr", "list", "-R", REPO, "--head", branch, "--base", "main", "--state", "open", "--json", "url")
    print(opened[0]["url"] if opened else
          run("gh", "pr", "create", "-R", REPO, "--base", "main", "--head", branch,
              "--title", f"Release {version}", "--body", body))
    print(f"Next: its review and CI, the merge, and `py -3 tools/release.py publish {version}`.")


def not_green(runs):
    """Those of a commit's workflow `runs` that keep it from being released, and the wanted ones
    that never ran."""
    wanted = {"CI", "Test"} - {run["name"] for run in runs}
    bad = [run for run in runs if run["conclusion"] not in ("success", "skipped")]
    return [f"{name}: did not run" for name in sorted(wanted)] + [
        f"{run['name']}: {run['conclusion'] or run['status']}" for run in bad
    ]


def merged_commit(version):
    """The commit on `main` that released `version`, once it was reviewed and passed."""
    pulls = gh("pr", "list", "-R", REPO, "--head", f"release-{version}", "--base", "main", "--state", "merged",
               "--json", "number,headRefOid,mergeCommit")
    if len(pulls) != 1:
        raise Refused(f"{len(pulls)} merged pull requests from release-{version}, where 1 was expected")
    head, commit = pulls[0]["headRefOid"], pulls[0]["mergeCommit"]["oid"]
    # The newest status of a context is the one that counts, and this gives no other.
    statuses = gh("api", f"repos/{REPO}/commits/{head}/status")["statuses"]
    review = next((status["state"] for status in statuses if status["context"] == "cross-review"), "missing")
    if review != "success":
        raise Refused(f"the review of {head} is {review}, not success")
    runs = gh("run", "list", "-R", REPO, "--branch", "main", "--commit", commit, "--event", "push",
              "--json", "name,status,conclusion")
    if left := not_green(runs):
        raise Refused(f"`main` is not green on {commit}:\n" + "\n".join(left))
    run("git", "fetch", "-q", "origin")
    said = version_in(run("git", "show", f"{commit}:Cargo.toml"))
    if said != version:
        raise Refused(f"{commit} says {said}, not {version}")
    return commit


def tag_commit(tag, commit):
    remote = run("git", "ls-remote", "origin", f"refs/tags/{tag}", f"refs/tags/{tag}^{{}}").splitlines()
    if remote:
        # An annotated tag has a second line, for the commit it is on.
        at = remote[-1].split()[0]
        if at != commit:
            raise Refused(f"{tag} is already on {at}, not {commit}")
        print(f"{tag} is already on {commit}")
        return
    if not run("git", "tag", "-l", tag):
        run("git", "tag", "-a", tag, "-m", tag, commit)
    elif run("git", "rev-parse", f"{tag}^{{commit}}") != commit:
        raise Refused(f"the local tag {tag} is not on {commit}")
    run("git", "push", "-q", "origin", f"refs/tags/{tag}")
    print(f"pushed {tag}, on {commit}")


def wait_for_build(tag):
    for _ in range(30):
        runs = gh("run", "list", "-R", REPO, "--workflow", "release.yml", "--branch", tag, "--event", "push",
                  "--json", "databaseId,url")
        if runs:
            print(f"build: {runs[0]['url']}")
            shown("gh", "run", "watch", str(runs[0]["databaseId"]), "-R", REPO, "--exit-status", "--interval", "30",
                  "--compact")
            return
        time.sleep(10)
    raise Refused(f"no release build of {tag} started within 5 minutes")


def check_download(version):
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as folder:
        run("gh", "release", "download", f"v{version}", "-R", REPO, "-p", WINDOWS, "-p", "SHA256SUMS", "-D", folder)
        archive = Path(folder, WINDOWS)
        sums = dict(reversed(line.split()) for line in Path(folder, "SHA256SUMS").read_text("utf-8").splitlines())
        if sums.get(WINDOWS) != sha256(archive):
            raise Refused(f"{WINDOWS} has the checksum {sha256(archive)}, and SHA256SUMS says {sums.get(WINDOWS)}")
        with zipfile.ZipFile(archive) as zipped:
            binary = Path(zipped.extract(next(n for n in zipped.namelist() if n.endswith("tilth.exe")), folder))
        for path in (archive, binary):
            print(f"{path.name}: {path.stat().st_size} bytes, SHA-256 {sha256(path)}")
        if sys.platform != "win32":
            print("not run: this is no Windows machine")
            return
        said = run(str(binary), "--version")
        if said.split()[-1] != version:
            raise Refused(f"the downloaded binary says `{said}`, not {version}")
        print(f"it runs and says `{said}`")


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def publish(version):
    numbers(version)
    tag_commit(f"v{version}", merged_commit(version))
    wait_for_build(f"v{version}")
    check_download(version)
    print(f"https://github.com/{REPO}/releases/tag/v{version}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    steps = parser.add_subparsers(dest="step", required=True)
    first = steps.add_parser("prepare", help="raise the version and open the pull request")
    first.add_argument("version")
    first.add_argument("--trailer", help="last lines of the commit message, as `Co-Authored-By: …`")
    first.add_argument("--footer", help="last lines of the pull request's text")
    first.add_argument("--dry-run", action="store_true", help="commit on the branch, but push nothing")
    second = steps.add_parser("publish", help="tag the merged release and check what was built")
    second.add_argument("version")
    args = parser.parse_args()
    try:
        if args.step == "prepare":
            prepare(args.version, args.trailer, args.footer, args.dry_run)
        else:
            publish(args.version)
    except Refused as why:
        print(f"STOPPED: {why}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
