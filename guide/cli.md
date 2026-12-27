# The command line

`tilth --help` lists every option. This page explains the ones that need it.

## What a query means

tilth decides by its shape: an existing file is read, one identifier is a symbol, `*.rs` lists files, `/pattern/` is a regular expression, and anything else is text. `--kind symbol|content|regex|callers` decides for it.

`Context.reset` or `Engine::run` finds the symbol that a type or module holds. `"Foo, Bar"` looks up to five symbols at once.

## Options

| Option | What it does |
|---|---|
| `--scope <dir>` | look in this folder or file |
| `--glob "*.rs"` | look only in these files; `"!*.md"` leaves some out |
| `-i`, `--ignore-case` | match text in any letter case; a query in lower case does so without it |
| `--expand=5` | add the source of the first 5 matches |
| `--full` | show up to 100 matches in place of 10, or a whole file in place of its outline |
| `--budget 2000` | keep the answer to about this many tokens |
| `--json` | wrap the text of the answer in JSON |
| `--map` | an overview of the project's files and symbols |

When an answer leaves something out, it says how much and how to get it.

## What `by name` means

tilth reads how code is written, and does not work out types. For `pool.get()` it knows the name `get`, and not what `pool` is. The code itself often settles which definition is meant: an import, the same package, or a call on `self` or `this`. Where it does not, the answer is marked `by name`: check it before you rely on it.

## Which files it reads

A file over about 6,000 tokens comes back as an outline on a terminal, and whole when you pipe it. Markdown, JSON, YAML and TOML files have outlines too, of their headings or keys. Binary, generated and minified files are named and not printed.

A search leaves out what Git or Perforce ignores, by `.gitignore`, `.p4ignore`, `.p4ignore.txt`, `.ignore` and Git's exclude files, and skips common build and dependency folders such as `node_modules` and `target`. A file or folder that you name is searched even if a rule above it ignores it. An answer that found nothing says so if it left something out.

- `--no-gitignore`, or `TILTH_RESPECT_GITIGNORE=0` in the environment, searches ignored files too. The MCP tools take `gitignore: false` for one call.
- A `.tilthignore` file, written like a `.gitignore`, leaves out files for tilth alone, and with `!` brings back ones that the other files ignore.

## A branch or commit you have not checked out

The MCP tools `tilth_read`, `tilth_search` and `tilth_list` take `ref`: a branch, `origin/main`, a tag or a commit. They then answer from that commit and not from your files. The answer names the commit it read. `tilth_diff` compares two of them.

This only reads what your clone holds. tilth fetches nothing, checks nothing out, and says how many files it left out because Git LFS keeps them or a partial clone does not hold them. `kind: callers`, `tilth_grok` and `tilth_deps` do not take `ref`. `.gitignore` plays no part, and `.tilthignore` is the one on disk.

## Diffs in a Perforce workspace

Outside a git repository, `tilth diff` and `tilth_diff` look for a Perforce workspace: of your clients for this machine, the one whose root is nearest above the folder. The answer names the client. `P4CLIENT` is not used, and `AltRoots` only if your server lists them in `p4 clients`: if tilth finds no client or another one, make the folder's root the client's `Root`. `p4` must be on the `PATH` and logged in.

A diff there compares every file opened in the workspace, or those under `--scope`, with the revision you have, and names paths from the workspace's root. A file you changed without opening it is not shown, and one over 10 MB is named and not compared. `staged`, revisions and `--log` need git.

tilth runs `p4 info`, `clients`, `fstat` and `print`, which change nothing.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | the command did its work; a search without matches is an answer too |
| 1 | it failed on the way: git, Perforce, the system, the output or the MCP server |
| 2 | something it names is not there: a file, a folder, a symbol, a definition, a heading or lines of a file, a revision |
| 3 | it cannot be taken as written: an unknown flag, a malformed value, flags that exclude each other, a file for a folder or a folder for a file |
| 4 | something it names may not be read |

## Speed

Median of 15 runs of the 0.18.0 release build on an Apple M5 Pro. Each time includes starting the program, which an MCP server does once.

| Operation | Gin (130 files) | FastAPI (2,700 files) |
|-----------|-----------------|-----------------------|
| File read | 4 ms | 4 ms |
| Glob | 6 ms | 11 ms |
| Content search | 11 ms | 43 ms |
| Map | 29 ms | 97 ms |
| Symbol search | 30 ms | 51 ms |
| Grok | 40 ms | 114 ms |
| Deps | 41 ms | 151 ms |
| Callers | 42 ms | 63 ms |
