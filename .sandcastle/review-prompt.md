# Context

## Pull request #{{PR}}

!`gh pr view {{PR}} --json title,body,headRefName,files --jq '{title, body, branch: .headRefName, files: [.files[].path]}'`

## Issue

!`gh issue view {{ISSUE}} --json number,title,body --jq '{number, title, body}' 2>/dev/null || echo "(no linked issue found)"`

## Diff

!`gh pr diff {{PR}}`

# Task

You are a senior reviewer. Review pull request #{{PR}} (branch `{{BRANCH}}`, already checked out here) before the owner decides whether to merge it. The PR body has the plan the implementer worked from (your spec) and the host suite result. You see only the issue, the plan, the diff, the code and the tests, not how the implementer worked: judge what is in front of you.

1. Read the linked issue (`gh issue view <N>`) and the ADRs it cites under `docs/adr/`, so you judge the change against what was asked.
2. Read `AGENTS.md` (and the `AGENTS.md` of each directory the diff touches), `GLOSSARY.md` and `CODING_STANDARDS.md` (where they exist), which is what a review checks here, and check the change follows them.
3. Read the changed files in full, not just the diff. Look for:
   - bugs and edge cases, and a contract (a protocol, a file format, a trait) changed on one side only
   - Windows-only code that does not build on Linux: read its call sites as a compiler would
   - behaviour the issue asked for that is missing, or extra behaviour it did not ask for
   - tests that don't actually prove the behaviour, or that break a repo rule (a fix without a failing test), and reformatted neighbour lines
   - the "Suite" section of the PR body: if it failed, explain the likely cause; and what the change needs that the Linux suite cannot run (the Windows `.exe`, anything that needs Windows), so the owner knows what to check by hand
4. You may run the suite's checks (the `SUITE` in `.sandcastle/main.mts`). Never deploy or touch the running services on this VPS.

## Rules

- Do NOT edit files, commit, push, merge, approve or close anything.
- Post exactly one review with `gh pr review {{PR}} --comment --body-file <file>`.
- Start with a one-line verdict naming the commit you read (`git rev-parse --short HEAD`), in these words, which live6ix's `merge-guard` hook looks for: ``**ready to merge** at `<commit>` `` (no blockers) or ``**needs changes** at `<commit>` `` (at least one blocker). Then two sections, most severe first in each, every finding with `file:line`, what is wrong and a concrete fix:
  - `### Blockers`: what must change before merging (bugs, missing acceptance criteria, broken repo rules, tests that do not prove the behaviour, a red suite caused by this PR). Give each an id: `B1`, `B2`...
  - `### Nits`: optional improvements and style. They stay on the PR for the owner; nobody fixes them automatically.
  Say plainly when a section is empty. No praise, no summary of the diff.

When the review is posted, output the blockers as JSON between `<verdict>` and `</verdict>` tags, for example `<verdict>{"blockers":[{"id":"B1","summary":"one line"}]}</verdict>` (an empty list when there are none), then:

<promise>COMPLETE</promise>
