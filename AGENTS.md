# live6ix-local

- `AGENTS.md` holds the project instructions; `CLAUDE.md` is only `@AGENTS.md`. Edit `AGENTS.md` only.
- Planning phase: there is no code yet. Where the effort stands is the GitHub issue labelled `wayfinder:map` and its sub-issues (decision tickets). Don't build anything before the map reaches its destination (a decided v1 spec), unless Rafael asks.
- The original product is the private repo `RafaelHGOliveira/live6ix`. Read it for context, but don't copy its code or history here until the license and reuse ticket on the map is closed.
- Commit messages in English, with no `Co-Authored-By` line of any agent.

## Agent skills

### Issue tracker

GitHub Issues of `RafaelHGOliveira/live6ix-local` through `gh`, with sub-issues and native dependencies for blocking. See `docs/agents/issue-tracker.md`.

### Triage labels

Default vocabulary (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`) as GitHub labels. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: `GLOSSARY.md` + `docs/adr/` at the root, created lazily. See `docs/agents/domain.md`.
