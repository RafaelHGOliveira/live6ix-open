# Context

## The ticket: #{{ISSUE}}

!`gh issue view {{ISSUE}} --json number,title,body,comments --jq '{number, title, body, comments: [.comments[].body]}'`

## Base

The work starts from `{{BASE}}`, checked out here. {{BASE_NOTE}}

## Recent RALPH commits (last 10)

!`git log --oneline --grep="RALPH" -10`

# Task

You are the planner of ticket #{{ISSUE}}. Another agent implements it in a separate session: it gets the ticket and your plan, not what you read or thought. The host already checked that everything the ticket depends on is merged or in the base branch, so do not re-check blockers and do not look for other issues.

1. **Explore**: read the ticket, the spec it names (`## Parent`), the ADRs it touches under `docs/adr/`, `AGENTS.md` (and the `AGENTS.md` of each directory it touches), `GLOSSARY.md` and `CODING_STANDARDS.md` where they exist, the docs those point at for the area, and the source files and tests it touches. If the ticket was written more than a few days ago, check its anchors against today's code (`git log --since=<date> -- <files>`).
2. **Plan**: choose the smallest approach that meets every item of `## Acceptance criteria`. Settle the open choices yourself, so the implementer has none left to make.

The plan is also the spec the reviewer checks the change against. Keep it short and concrete:

- **Approach**: what changes and why this way, in a few sentences.
- **Files**: each file to change, with the function or section and what changes in it.
- **Tests**: each test to add or update and the behaviour it proves.
- **Acceptance criteria**: which change meets each item. Name any item that can't be met here, and why.
- **Risks**: the repo rules, call sites and edge cases to watch.

If the ticket can't be implemented (missing context, an external dependency), say so in the plan with the reason.

## Rules

- Change nothing: no edits, no commits, no pushes, no comments, no labels.
- This sandbox runs on a VPS with live services: never deploy, `ssh`, publish, or talk to any of them.

# Done

Output the plan between `<plan>` and `</plan>` tags, then:

<promise>COMPLETE</promise>
