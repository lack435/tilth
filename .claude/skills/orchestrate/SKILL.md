---
name: orchestrate
description: Run work on tilth as the orchestrator - implementation and scout subagents, each change through branch, PR, cross-review by Codex, CI and merge. Use when the user asks to orchestrate, to work through issues, or to pick up where an earlier orchestrator session left off.
---

# Orchestrating work on tilth

The orchestrator plans, briefs, reviews, merges and talks to the user. Subagents do the reading and writing. The rules every change follows are in CLAUDE.md, "How changes land".

## Picking up

1. Update `main`. Look at open PRs, branches and `git worktree list` for unfinished work, and finish it or ask about it first.
2. Open work lives in GitHub issues on the fork. An issue can be stale: check `git log` and the code before starting one.
3. Record a user decision in its issue when it would otherwise be asked again.

## Agents

- **Scouts and planners**, up to two at once, read-only, in the background. Give them the question, the files to read and a word limit. Use one whenever the design isn't settled.
- **Implementers**, one or two at once, `isolation: "worktree"`, in the background, never two on the same files. A brief has:
  - the branch to create from `origin/main`, and the commit attribution line;
  - "don't open a PR, review or merge";
  - the files it may touch;
  - **Why**, with the user's words quoted;
  - the settled design, with file:line references;
  - **Tests**: for a bug fix, show that the new test fails on the old code;
  - **Done**: gate passed, committed, pushed; report the commits, anything decided differently, and the gate's last line.
- Send findings back to the same implementer with SendMessage. Fix a one-line finding yourself.

## Per branch

1. Check that it is clean, pushed and contains `origin/main`. Open the PR against `main`.
2. Call `cross_model_review` with `session` = the branch name, `root` = the worktree path, and instructions saying why, what changed, what to scrutinize and what wasn't run. Collect with `cross_model_review_result`. A review takes 5 to 20 minutes or more.
3. On `changes_requested`, fix the findings that hold and explain the wrong ones in the next round, on the same session, until `converged`. If rounds keep finding narrower problems in an optional part, cut that part.
4. On `converged`, check that the `cross-review` status is on the PR's head commit. If the commit was pushed after the review, `cross_model_review_attest` posts it.
5. When CI has passed on that same commit, merge with `gh pr merge <n> -R lack435/tilth --merge --match-head-commit <sha>`. Then delete the branch and its worktree.
6. Tell the user briefly what changed and what wasn't tested.

## Talking to the user

- Ask one decision at a time, with a recommendation. Make small reversible calls yourself and list them.
- Never say something works when only tests exercised it.
