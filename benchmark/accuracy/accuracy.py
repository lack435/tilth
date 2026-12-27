"""Measure how well a tilth binary finds definitions.

    accuracy.py fixture [--bin PATH] [--check | --update-baseline]
    accuracy.py sample --bin NAME=PATH --probes FILE --root PATH [--details FILE]

`fixture` looks up hand-labelled definitions and compares the failures with baseline.json.
`sample` compares binaries on declarations picked by regex from real source trees. Its stdout
never contains a path or a symbol name, so it can be pasted into a public issue.
"""

import argparse
import hashlib
import heapq
import json
import os
import queue
import re
import subprocess
import sys
import tempfile
import threading
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
FIXTURE = HERE / "fixture"
BASELINE = HERE / "baseline.json"
LANGUAGES = {".h": "C++", ".cpp": "C++", ".cs": "C#", ".py": "Python"}
# grok gives only a start line, which may be this far above the name: attributes, UPROPERTY, templates.
LEAD_LINES = 3


class Fatal(Exception):
    """The run cannot give a meaningful result."""


class ToolFailure(Exception):
    """One call failed, or its output could not be understood."""


# --- MCP client -----------------------------------------------------------------------------

class Server:
    """A tilth MCP server. A call that dies or times out fails alone; the next one restarts it."""

    def __init__(self, binary, timeout):
        self.binary, self.timeout = str(Path(binary).resolve()), timeout
        self.process, self.next_id, self.failures = None, 0, 0

    def start(self):
        try:
            self.process = subprocess.Popen(
                [self.binary, "--mcp", "--no-overview"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL, encoding="utf-8", errors="replace", cwd=tempfile.gettempdir())
        except OSError as error:
            raise Fatal(f"cannot start the binary: {error.strerror}") from error
        self.lines = queue.Queue()
        threading.Thread(target=self.pump, args=(self.process, self.lines), daemon=True).start()
        try:
            self.request("initialize", {"protocolVersion": "2024-11-05", "capabilities": {},
                                        "clientInfo": {"name": "accuracy", "version": "0"}})
            self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
        except ToolFailure as error:
            self.stop()
            raise Fatal(f"the binary does not answer as an MCP server: {error}") from error

    @staticmethod
    def pump(process, lines):
        for line in process.stdout:
            lines.put(line)
        lines.put(None)

    def stop(self):
        if self.process:
            self.process.kill()
            self.process.wait()
            self.process = None

    def send(self, message):
        try:
            self.process.stdin.write(json.dumps(message) + "\n")
            self.process.stdin.flush()
        except OSError as error:
            raise ToolFailure("server closed its input") from error

    def request(self, method, params):
        self.next_id += 1
        self.send({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params})
        while True:
            try:
                line = self.lines.get(timeout=self.timeout)
            except queue.Empty:
                raise ToolFailure(f"no answer within {self.timeout}s") from None
            if line is None:
                raise ToolFailure(f"server exited with code {self.process.wait()}")
            try:
                reply = json.loads(line)
            except ValueError:
                raise ToolFailure("server wrote something that is not JSON") from None
            if isinstance(reply, dict) and reply.get("id") == self.next_id:
                return reply

    def call(self, tool, **arguments):
        """Return (text, is_error) of a tool call."""
        if not self.process:
            self.start()
        try:
            reply = self.request("tools/call", {"name": tool, "arguments": arguments})
        except ToolFailure as error:
            self.stop()
            self.failures += 1
            if self.failures >= 5:
                raise Fatal(f"5 calls in a row got no answer, the last: {error}") from error
            raise
        self.failures = 0
        try:
            result = reply["result"]
            return result["content"][0]["text"], bool(result.get("isError"))
        except (KeyError, IndexError, TypeError):
            raise ToolFailure(f"no text in the reply: {json.dumps(reply)[:200]}") from None

    def search(self, name, path):
        text, is_error = self.call("tilth_search", query=name, kind="symbol", expand=0, scope=path.as_posix())
        if is_error:
            raise ToolFailure(f"search error: {text[:200]}")
        return parse_search(text)

    def grok(self, name, path):
        # Without a root, callers are looked for in all of the server's folder.
        return parse_grok(*self.call("tilth_grok", target=name, scope=path.as_posix(), root=path.parent.as_posix()))


ENTRY = re.compile(r"^#+ .*?:(\d+)(?:-(\d+))?[\d,-]* \[([^\]]+)\]", re.M)
# A row of the compact `## Tests` list, which does not say what kind of match it is.
TEST_ROW = re.compile(r"^  \S.*?:\d+ \u2014 ", re.M)


def parse_search(text):
    """Return ([(start, end) of each definition], number of other matches)."""
    header = re.search(r"^# .*?(\d+) match(?:es)?\b(?: \((\d+) definitions?)?[^\n]*$", text, re.M)
    if not header:
        raise ToolFailure(f"unrecognised search output: {text[:200]!r}")
    entries = ENTRY.findall(text)
    definitions = [(int(a), int(b or a)) for a, b, kind in entries if kind.startswith("definition")]
    # The header counts `[impl]` entries, which name an implementing type, as definitions too.
    shown = sum(kind.startswith(("definition", "impl")) for _, _, kind in entries)
    others = len(entries) - len(definitions) + len(TEST_ROW.findall(text))
    if (int(header[1]) and not entries and not others) or shown < int(header[2] or 0):
        raise ToolFailure(f"the header counts matches that are not shown or could not be parsed: {text[:200]!r}")
    return definitions, others


def parse_grok(text, is_error):
    """Return (file name, line) of the definition grok resolved to, or None if it found none."""
    if re.match(r"(error: )?not found\b", text):
        return None
    header = re.match(r"# grok: .* \[(.+?):(\d+)(?:-\d+)?\]", text)
    if is_error or not header:
        raise ToolFailure(f"unrecognised grok output: {text[:200]!r}")
    return re.split(r"[\\/]", header[1])[-1], int(header[2])


def skip_attributes(line, depth):
    """Return (what follows the leading `[...]` groups of `line`, how many brackets stay open)."""
    for index, char in enumerate(line):
        if char in "[]":
            depth += 1 if char == "[" else -1
        elif depth <= 0 and not char.isspace():
            return line[index:], 0
    return "", depth


def named_line(lines, name, start, end):
    """The line a definition reported as start-end is about: the first one that names it.

    The range can start at any number of attributes above that line. Taking only the first keeps
    `class Foo` from also being credited with the constructor `Foo` inside it. Comments, strings,
    attributes and decorators do not count: `[Option("Foo")]` and `@foo.setter` precede the declaration.
    This is a line scan, not a parser: verbatim and multi-line strings are not recognised.
    """
    word = re.compile(rf"(?<!\w){re.escape(name)}(?!\w)")
    depth = 0
    for number in range(start, min(end, len(lines)) + 1):
        line, depth = skip_attributes(re.sub(r'"(?:\\.|[^"\\])*"', "", lines[number - 1]), depth)
        if word.search(line) and not line.startswith(("//", "/*", "*", "# ", "@")):
            return number
    return None


def percent(part, whole):
    return f"{100 * part / whole:.0f}%" if whole else "-"


# --- fixture --------------------------------------------------------------------------------

MARKER = re.compile(r"\s*(?://|#)([@!]) ")


def parse_markers(source):
    """Split labelled source into (source without markers, labels), keeping line numbers.

    `//@ method Run` labels a definition. `//! call Run` says the line must not be reported as a
    definition of Run. A comma separates several labels on one line.
    """
    lines, labels = [], []
    for number, line in enumerate(source.split("\n"), 1):
        marker = MARKER.search(line)
        if marker:
            code = line[:marker.start()]
            for item in line[marker.end():].split(", "):
                kind, _, name = item.partition(" ")
                if not name or name.lstrip("~").removeprefix("operator") not in code:
                    raise Fatal(f"line {number}: bad marker {item!r}")
                labels.append({"line": number, "kind": kind, "name": name, "defines": marker[1] == "@"})
            line = code
        elif re.search(r"(//|#)[@!]", line):
            raise Fatal(f"line {number}: malformed marker")
        lines.append(line)
    return "\n".join(lines), labels


def load_fixture():
    files = {}
    for path in sorted(FIXTURE.iterdir()):
        try:
            source, labels = parse_markers(path.read_text(encoding="utf-8"))
        except Fatal as error:
            raise Fatal(f"{path.name}: {error}") from error
        seen = Counter()
        for label in labels:
            key = (label["defines"], label["kind"], label["name"])
            seen[key] += 1
            nth = f" #{seen[key]}" if seen[key] > 1 else ""
            label["id"] = f"{path.name} {label['kind']} {label['name']}{nth}"
        files[path.name] = source, labels
    if not any(label["defines"] for _, labels in files.values() for label in labels):
        raise Fatal("the fixture has no labelled definitions")
    return files


def measure_fixture(server, files, root):
    """Look up every labelled name. Return (failure ids, table rows, errors).

    A reported definition that no label accounts for is a false one, whether or not its line is marked.
    """
    failures, errors, table = set(), [], defaultdict(Counter)
    defined = defaultdict(list)
    for file, (source, labels) in files.items():
        (root / file).write_text(source, encoding="utf-8", newline="\n")
        for label in labels:
            if label["defines"]:
                defined[file, label["name"]].append(label["line"])

    sources = {file: source.split("\n") for file, (source, _) in files.items()}
    for file, (_, labels) in files.items():
        language = LANGUAGES[Path(file).suffix]
        for name in dict.fromkeys(label["name"] for label in labels):
            mine = [label for label in labels if label["name"] == name and label["defines"]]
            try:
                definitions, others = server.search(name, root / file)
            except ToolFailure as error:
                errors.append(f"search {file} {name}: {error}")
                for label in mine:
                    table[language, label["kind"]].update(n=1, error=1)
            else:
                hits = set()
                for start, end in definitions:
                    line = named_line(sources[file], name, start, end)
                    if line in defined[file, name]:
                        hits.add(line)
                        continue
                    ids = [x["id"] for x in labels if x["name"] == name and x["line"] == line]
                    failures.add(f"false {ids[0] if ids else f'{file} unmarked {name}'}")
                for label in mine:
                    outcome = "definition" if label["line"] in hits else "usage" if others else "none"
                    table[language, label["kind"]].update({"n": 1, outcome: 1})
                    if outcome != "definition":
                        failures.add(f"search {label['id']}")
            if not mine:
                continue
            row = table[language, mine[0]["kind"]]
            row["grok_n"] += 1
            try:
                target = server.grok(name, root / file)
            except ToolFailure as error:
                errors.append(f"grok {file} {name}: {error}")
                row["error"] += 1
                continue
            # grok widens a file scope to its directory, so a header's method may resolve to its body.
            if target and target[0] in sources and \
                    named_line(sources[target[0]], name, target[1], target[1] + LEAD_LINES) in defined[target[0], name]:
                row["grok"] += 1
            else:
                failures.add(f"grok {mine[0]['id']}")
    return failures, table, errors


def fixture_command(args):
    files = load_fixture()
    server = Server(args.bin, args.timeout)
    # The server must be gone before the directory is: Windows will not delete files in use.
    with tempfile.TemporaryDirectory(prefix="tilth-accuracy-") as directory:
        try:
            failures, table, errors = measure_fixture(server, files, Path(directory).resolve())
        finally:
            server.stop()

    print(f"{'':8} {'kind':12} {'n':>4} {'def':>5} {'usage':>5} {'none':>5} {'error':>5}   grok")
    for (language, kind), row in sorted(table.items()):
        print(f"{language:8} {kind:12} {row['n']:4} {row['definition']:5} {row['usage']:5} {row['none']:5} "
              f"{row['error']:5}   {row['grok']}/{row['grok_n']}")
    count = Counter(failure.split()[0] for failure in failures)
    print(f"{count['search']} search misses, {count['grok']} grok misses, {count['false']} false definitions, "
          f"{len(errors)} errors")
    if errors:
        for error in errors[:10]:
            print(f"ERROR {error}")
        raise Fatal(f"{len(errors)} lookups failed; the baseline was not compared or changed")
    if args.update_baseline:
        BASELINE.write_text(json.dumps(sorted(failures), indent=2) + "\n", encoding="utf-8", newline="\n")
        print(f"wrote {BASELINE.name}")
        return 0
    if not args.check:
        return 0
    known = set(json.loads(BASELINE.read_text(encoding="utf-8")))
    for failure in sorted(failures - known):
        print(f"NEW FAILURE {failure}")
    for failure in sorted(known - failures):
        print(f"NOW PASSES (or no longer in the fixture) {failure}")
    if failures != known:
        print("Results differ from the baseline. If that is intended, rerun with --update-baseline.")
        return 1
    print("matches the baseline")
    return 0


# --- sample ---------------------------------------------------------------------------------

SKIP_DIRS = {".git", "Intermediate", "Binaries", "Saved", "DerivedDataCache", "node_modules", "Content",
             ".worktrees", "ThirdParty", "__pycache__", "venv", ".venv", "site-packages"}
NAME = r"([A-Za-z_]\w+)"
ACCESS = (r"^\s*(?:public|private|protected|internal)\s+(?:(?:static|override|virtual|abstract|async|sealed|"
          r"readonly|new|partial|unsafe|extern|const|internal)\s+)*")
DECLARATIONS = {ext: {kind: re.compile(pattern) for kind, pattern in kinds.items()} for ext, kinds in {
    ".cs": {
        "type": ACCESS + r"(?:class|struct|interface|enum|record(?: struct)?)\s+" + NAME,
        "method": ACCESS + r"(?!class|struct|enum|interface|record|delegate|event)[\w<>\[\],.?]+\s+" + NAME + r"\(",
        "property": ACCESS + r"[\w<>\[\],.?]+\s+" + NAME + r"\s*\{\s*get",
        "field": ACCESS + r"[\w<>\[\],.?]+\s+" + NAME + r"\s*(?:=[^>].*)?;",
    },
    ".py": {
        "type": r"^\s*class\s+" + NAME,
        "method": r"^\s+(?:async )?def\s+" + NAME,
        "function": r"^(?:async )?def\s+" + NAME,
        "attribute": r"^    " + NAME + r"\s*(?::\s*[\w\[\]., |]+)?\s*=\s*[^=].*$",
        "constant": r"^([A-Z][A-Z0-9_]{3,})\s*=",
    },
    ".h": {
        "type": r"^(?:class|struct)\s+(?:\w+_API\s+)?" + NAME + r"\s*(?:final\s*)?(?::[^:;]*)?$",
        "method": r"^\t(?:virtual |static |inline |FORCEINLINE )*(?!return|else|if|using|typedef|friend|delete)"
                  r"[\w:<>*&, ]*[\w>*&]\s[*&]?" + NAME + r"\([^()]*\)\s*(?:const)?\s*(?:override)?\s*;",
        "field": r"^\t(?!return|using|typedef|friend|class|struct|enum|goto|case|extern|public|private)"
                 r"[\w:]+(?:<[\w:*, ]+>)?[*&]?\s+[*&]?" + NAME + r"\s*(?:=\s*[\w.:]+)?;",
        # A line that ends in `;` without a body is a forward declaration.
        "enum": r"^enum\s+(?:class\s+|struct\s+)?(?:\w+_API\s+)?" + NAME + r"\s*(?::\s*[\w:]+\s*)?(?:\{.*)?$",
    },
    ".cpp": {
        "method body": r"^(?!return|else|static_assert|\s)[\w:<>*&, ]+[\s*&][\w]+::" + NAME + r"\([^;]*$",
        "function": r"^(?:static |inline )+(?!const|constexpr|class|struct)[\w:<>*&]+\s+[*&]?" + NAME + r"\([^;]*$",
    },
}.items()}


def has_body(text):
    """Whether the parameter list that `text` starts with is followed by a function body."""
    depth = 0
    for index, char in enumerate(text[:4000]):
        depth += {"(": 1, ")": -1}.get(char, 0)
        if depth == 0:
            return bool(re.match(r"\s*(?:noexcept\s*)?(?:->[^;{]*)?\{", text[index + 1:]))
    return False


def declared_name(lines, index, ext, kind):
    """The name that line `index` declares as `kind`, or None."""
    line = lines[index]
    match = DECLARATIONS[ext][kind].match(line)
    if not match or "//" in line:
        return None
    # `static Foo Bar(` also starts a variable whose arguments continue on the next line.
    if (ext, kind) == (".cpp", "function"):
        if not has_body("\n".join([line[match.end(1):], *lines[index + 1:index + 40]])):
            return None
    if (ext, kind) == (".py", "attribute"):
        above = lines[max(0, index - 8):index]
        if any(re.match(r"\s*(async )?def ", x) for x in above) or not any(x.startswith("class ") for x in above):
            return None
    return match[1]


def read_lines(path):
    """The lines of a file as tilth counts them: a lone carriage return ends none."""
    try:
        return path.read_bytes().decode("utf-8-sig").replace("\r\n", "\n").split("\n")
    except (OSError, UnicodeDecodeError):
        return None


def without_docs(lines, ext):
    """`lines`, but those of a Python file with its triple-quoted strings emptied: prose there can read as code."""
    if ext != ".py":
        return lines
    blank = lambda string: '""' + "\n" * string[0].count("\n")
    return re.sub(r"(\"\"\"|\'\'\').*?\1", blank, "\n".join(lines), flags=re.S).split("\n")


def rank(seed, *parts):
    """A random-looking order that depends only on the item.

    So a file added to a tree moves no other pick, as it would with a random number generator.
    """
    return hashlib.blake2b(repr((seed, *parts)).encode(errors="surrogatepass"), digest_size=8).digest()


def scan(root, seed, limit):
    """Source files, relative to `root`, from directories visited in `rank` order until `limit` files are seen.

    The directory that reaches the limit is finished: a stop inside it would keep whichever files the OS lists first.
    """
    pending, found, seen = [(b"", "")], defaultdict(list), 0
    while pending and seen < limit:
        directory = heapq.heappop(pending)[1]
        try:
            entries = list(os.scandir(root / directory))
        except OSError:
            continue
        for entry in entries:
            relative = f"{directory}/{entry.name}".lstrip("/")
            try:
                if entry.is_dir(follow_symlinks=False):
                    if entry.name not in SKIP_DIRS:
                        heapq.heappush(pending, (rank(seed, relative), relative))
                    continue
                seen += 1
                ext = os.path.splitext(entry.name)[1].lower()
                if ext in DECLARATIONS and 1500 < entry.stat().st_size < 300_000:
                    found[ext].append(relative)
            except OSError:
                continue
    return found


def build_probes(roots, per_kind, seed, scan_files):
    probes = []
    for number, root in enumerate(roots):
        found = scan(root, seed, scan_files)
        for ext, kinds in DECLARATIONS.items():
            counts = Counter()
            for path in sorted(found[ext], key=lambda path: rank(seed, path))[:900]:
                if all(counts[kind] >= per_kind for kind in kinds):
                    break
                lines = read_lines(root / path) or []
                code = without_docs(lines, ext)
                words = Counter(re.findall(r"\w+", "\n".join(lines)))
                for kind in kinds:
                    names = [(i, name) for i in range(len(code)) if (name := declared_name(code, i, ext, kind))]
                    # Search shows a limited number of matches, so a very common name proves nothing.
                    names = [(i, name) for i, name in names if words[name] <= 6]
                    names.sort(key=lambda item: rank(seed, path, kind, item[1]))
                    for i, name in names[:min(2, per_kind - counts[kind])]:
                        counts[kind] += 1
                        probes.append({"root": number, "file": path,
                                       "ext": ext, "kind": kind, "line": i + 1, "name": name})
    return probes


def probe_is_current(roots, probe):
    lines = without_docs(read_lines(roots[probe["root"]] / probe["file"]) or [], probe["ext"])
    return bool(lines) and probe["line"] <= len(lines) and \
        declared_name(lines, probe["line"] - 1, probe["ext"], probe["kind"]) == probe["name"]


def run_probes(binary, timeout, roots, probes):
    server, results = Server(binary, timeout), []
    try:
        for probe in probes:
            try:
                definitions, others = server.search(probe["name"], roots[probe["root"]] / probe["file"])
            except ToolFailure as error:
                results.append(("error", str(error)))
                continue
            lines = read_lines(roots[probe["root"]] / probe["file"]) or []
            hit = any(named_line(lines, probe["name"], start, end) == probe["line"] for start, end in definitions)
            results.append(("definition" if hit else "usage" if others else "none", ""))
    finally:
        server.stop()
    return results


def require_private(path):
    """Refuse a file that could be committed: anything in a git checkout that git does not ignore."""
    path = Path(path).resolve()
    checkout = next((parent for parent in path.parents if (parent / ".git").exists()), None)
    if checkout and subprocess.run(["git", "-C", str(checkout), "check-ignore", "-q", str(path)],
                                   stderr=subprocess.DEVNULL).returncode != 0:
        raise Fatal("refusing to write private data to a git checkout; use benchmark/accuracy/local/")
    return path


def write_private(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, indent=1) + "\n", encoding="utf-8", newline="\n")


def sample_command(args):
    binaries = dict(item.partition("=")[::2] for item in args.bin)
    if not all(binaries.values()) or len(binaries) != len(args.bin):
        raise Fatal("--bin takes NAME=PATH, with a different NAME each time")
    details_path = require_private(args.details) if args.details else None
    probes_path = require_private(args.probes)
    roots = [Path(root).resolve() for root in args.root]
    if probes_path.exists():
        saved = json.loads(probes_path.read_text(encoding="utf-8"))
        if roots and [str(root) for root in roots] != saved["roots"]:
            raise Fatal("the probes file was built from other roots; omit --root or use a new file")
        roots, probes = [Path(root) for root in saved["roots"]], saved["probes"]
        print(f"reusing {len(probes)} saved probes; --per-kind, --seed and --scan-files have no effect")
    else:
        if not roots or not all(root.is_dir() for root in roots):
            raise Fatal("a new probes file needs --root, and each root must be a directory")
        probes = build_probes(roots, args.per_kind, args.seed, args.scan_files)
        write_private(probes_path, {"roots": [str(root) for root in roots], "probes": probes})
        print(f"picked {len(probes)} probes")
    current = [probe for probe in probes if probe_is_current(roots, probe)]
    print(f"dropped {len(probes) - len(current)} probes whose file or line changed")
    if not current:
        raise Fatal("no probes to run")

    with ThreadPoolExecutor(max_workers=3) as pool:
        futures = {name: pool.submit(run_probes, path, args.timeout, roots, current) for name, path in binaries.items()}
        results = {}
        for name, future in futures.items():
            try:
                results[name] = future.result()
            except Fatal as error:
                raise Fatal(f"{name}: {error}") from error

    width = max(24, *(len(name) for name in binaries))
    print("\nshare of declarations reported as: definition / usage only / none / error")
    print(f"{'root':6} {'ext':5} {'kind':12} {'n':>4}  " + "  ".join(f"{name:>{width}}" for name in binaries))
    groups = defaultdict(list)
    for index, probe in enumerate(current):
        groups[probe["root"], probe["ext"], probe["kind"]].append(index)
    for (root, ext, kind), indexes in sorted(groups.items()):
        cells = []
        for name in binaries:
            count = Counter(results[name][index][0] for index in indexes)
            shares = " / ".join(percent(count[x], len(indexes)) for x in ("definition", "usage", "none", "error"))
            cells.append(f"{shares:>{width}}")
        print(f"root{root + 1:<2} {ext:5} {kind:12} {len(indexes):4}  " + "  ".join(cells))
    for name in binaries:
        errors = sum(outcome == "error" for outcome, _ in results[name])
        if errors:
            print(f"{name}: {errors} lookups failed" + ("" if details_path else "; see why with --details"))
    if details_path:
        write_private(details_path, [
            {**probe, "results": {name: results[name][index] for name in binaries}}
            for index, probe in enumerate(current)])
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    modes = parser.add_subparsers(dest="mode", required=True)
    fixture = modes.add_parser("fixture", help="look up the hand-labelled definitions")
    fixture.add_argument("--bin", default=REPO / "target" / "debug" / ("tilth.exe" if os.name == "nt" else "tilth"))
    action = fixture.add_mutually_exclusive_group()
    action.add_argument("--check", action="store_true", help="exit 1 if the failures differ from baseline.json")
    action.add_argument("--update-baseline", action="store_true")
    sample = modes.add_parser("sample", help="compare binaries on real source trees")
    sample.add_argument("--root", action="append", default=[], metavar="PATH")
    sample.add_argument("--bin", action="append", required=True, metavar="NAME=PATH")
    sample.add_argument("--probes", required=True, metavar="FILE", help="reused if it exists, otherwise built")
    sample.add_argument("--details", metavar="FILE", help="write the result of every probe")
    sample.add_argument("--per-kind", type=int, default=60, metavar="N")
    sample.add_argument("--seed", type=int, default=7)
    sample.add_argument("--scan-files", type=int, default=200_000, metavar="N", help="files to visit per root, rounded up to whole directories")
    for mode in (fixture, sample):
        mode.add_argument("--timeout", type=float, default=60, metavar="SECONDS", help="limit for one call")
    args = parser.parse_args()
    sys.stdout.reconfigure(errors="backslashreplace")  # tool output in errors, on a Windows code page
    try:
        return fixture_command(args) if args.mode == "fixture" else sample_command(args)
    except Fatal as error:
        print(f"FAILED: {error}")
        return 1


if __name__ == "__main__":
    sys.exit(main())
