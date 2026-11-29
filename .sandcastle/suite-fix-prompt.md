# Context

## Pull request #{{PR}}

The host ran the suite on branch `{{BRANCH}}` (already checked out here) and it failed. The PR body has the result and the last lines of each failed step:

!`gh pr view {{PR}} --json title,body --jq '{title, body}'`

# Task

You are the implementer of this branch. No reviewer has looked at it yet: the suite has to pass first. If this is not your earlier session, read the linked issue and `git log` of the branch before changing anything.

1. Find the cause of each failure in the log above.
2. Fix the failures caused by this branch with the smallest change. A failure that is clearly not caused by this branch (flaky or environmental), leave alone and say why in the commit message.
3. Rerun the checks of your Verify step for what you touched. Do not hand off with a check you can run here still failing.
4. Make one commit. The message MUST start with `RALPH fix:`, then say what failed, the cause and the files changed.

## Rules

- Never push, merge, close, approve or comment. Never add a `Co-Authored-By` line.
- Do not touch anything the failures did not point at. Follow `AGENTS.md` and `CODING_STANDARDS.md` (if it exists) as before.
- If you cannot fix it, make no commit and say why in your output.

When the commit is made, or when you are blocked, output:

<promise>COMPLETE</promise>
