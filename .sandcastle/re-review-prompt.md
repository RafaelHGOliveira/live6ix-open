# Context

## Pull request #{{PR}}

!`gh pr view {{PR}} --json title,body --jq '{title, body}'`

## Changes since your last review

!`git diff {{REVIEWED}}..HEAD 2>/dev/null || gh pr diff {{PR}}`

# Task

You reviewed pull request #{{PR}} (branch `{{BRANCH}}`, already checked out here) earlier in this session. Since then the implementer pushed fixes, and the PR body above has the new suite result from the host. This is a re-review, scoped to two questions only:

1. Was each blocker from your last review resolved? Check the code, not just the commit message.
2. Did the fix break anything: new bugs, a red suite, a broken repo rule, a test that no longer proves its behaviour?

Do not review untouched code again and do not raise new nits about it. You may rerun the checks you ran in the first review.

## Rules

- Do NOT edit files, commit, push, merge, approve or close anything.
- Post exactly one review with `gh pr review {{PR}} --comment --body-file <file>`.
- Start with a one-line verdict naming the commit you read (`git rev-parse --short HEAD`), in these words, which live6ix's `merge-guard` hook looks for: ``**ready to merge** at `<commit>` `` (no blockers left) or ``**needs changes** at `<commit>` `` (at least one blocker). Then `### Blockers`: each blocker still unresolved (keep the id it had in your last review) or introduced by the fix, with `file:line`, what is wrong and a concrete fix. Then `### Nits`: optional points for the owner; nobody fixes them automatically. Say plainly when a section is empty.

When the review is posted, output the blockers as JSON between `<verdict>` and `</verdict>` tags, with `"repeat": true` on every blocker you already raised in your last review that is still not resolved, for example `<verdict>{"blockers":[{"id":"B1","summary":"one line","repeat":true}]}</verdict>` (an empty list when there are none), then:

<promise>COMPLETE</promise>
