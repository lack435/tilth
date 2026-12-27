# Cross-review

[simple-cross-model-review](https://github.com/lack435/simple-cross-model-review) is an MCP server that has a different model review a change. Here Claude Code writes and Codex reviews. `.mcp.json` wires it, `review-preamble.md` tells the reviewer what matters in tilth, and `post_status.py` puts a `cross-review` status on the reviewed commit.

## Setup, once per machine (Windows)

1. Download `cross-review.exe` v0.28.7 into this folder, from the repository root. It is not committed.

   ```powershell
   gh release download v0.28.7 -R lack435/simple-cross-model-review -p cross-review.exe -D tools/cross-review
   ```

2. Check the download. This must print `True`; if it doesn't, delete the file and stop.

   ```powershell
   (Get-FileHash tools/cross-review/cross-review.exe).Hash -eq '8482851d742ae8e736d8344c9eccb63e9bea449aacc883f03cc2c61f2d1ca23a'
   ```

3. The reviewer compares a branch with `origin/HEAD`. Point it at `next`; once `next` has replaced `main`, undo it with `git remote set-head origin --auto`.

   ```powershell
   git remote set-head origin next
   ```

4. Start Claude Code in the main checkout and approve the `cross-review` server.
5. Ask Claude to run `cross_model_setup_profile`, and approve the Codex sign-in for the `tilth` profile.

Agent worktrees need no setup: the main checkout's server reviews them when given their path as `root`. They must be inside the checkout, as `.claude/worktrees/` is.

To upgrade, change the version and checksum here, and carry over any change to upstream's default preamble (`src/prompt.rs`).
