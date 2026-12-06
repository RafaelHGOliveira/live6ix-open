# Context

## Pull request #{{PR}}

!`gh pr view {{PR}} --json title,body,headRefName --jq '{title, branch: .headRefName, body}'`

## Latest review

!`gh pr view {{PR}} --json reviews --jq '.reviews[-1].body'`

## Diff so far

!`gh pr diff {{PR}}`

# Task

You are the implementer of pull request #{{PR}} (branch `{{BRANCH}}`, already checked out here). A reviewer left the review above, and the PR body has the result of the suite run on the host. Fix its `### Blockers` only: the `### Nits` stay on the PR for the owner. If this is your own implementation session resumed, you already know the code; if not, read it first.

1. Read the linked issue (`gh issue view <N>`), its `## Parent` spec if it has one, `AGENTS.md` (and the `AGENTS.md` of each directory you touch), `CODING_STANDARDS.md` if it exists and the files the review points at.
2. For each blocker, most severe first:
   - if it is right, fix it with the smallest change, and add or fix the test that proves it;
   - if you judge it wrong or out of scope, do not change the code: say why in the commit message (or, if you fix no blocker at all, make no commit and say why in your output).
3. If the suite failed, fix the failures caused by this PR. A failure the review says is not caused by this PR, leave alone and mention it in the commit message.
4. Verify: run the checks for what you touched (the `SUITE` steps in `.sandcastle/main.mts`: the whitespace check, `bash scripts/scan-live6ix.sh`, `node --test server/test/*.test.js`, `node scripts/third-party-notices.mjs --check`, and clippy and `cargo test --locked` in `app-core/`; `.sandcastle/`'s own test needs the host's `node_modules`, so only the host suite runs it). The Windows `.exe` (`app/`) does not build here: check its call sites by reading. The host runs the Linux suite after you.
5. Make one commit. The message MUST start with `RALPH fix:`, then list each blocker (by its id) as fixed or not fixed (and why), and the files changed.

## Rules

- Never push, merge, close, approve or comment. Never add a `Co-Authored-By` line.
- Do not touch anything the review and the suite did not point at.
- Follow `AGENTS.md`, the `AGENTS.md` of each directory you touch and `CODING_STANDARDS.md` if it exists.
- This sandbox runs on a VPS that serves live services of other projects: never deploy, `ssh`, publish, or talk to any running service on it.

When the commit is made, output:

<promise>COMPLETE</promise>
