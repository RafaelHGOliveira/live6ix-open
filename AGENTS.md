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

## Sandcastle loop

- `.sandcastle/` is the issue-to-PR agent loop for issues labelled `Sandcastle`, set up as in live6ix and run on the VPS (`main.mts` header: implementer, reviewer and fixer all Opus at effort medium (`SANDCASTLE_EFFORT` in `/etc/vps-agents/sandcastle/live6ix-local.conf`), no separate planning step; the host suite is Linux-only, the PR body names what it cannot test). It never merges or deploys.
- It runs as the systemd unit `sandcastle@live6ix-local` (vps-agents repo), which runs `.sandcastle/loop.sh` from the VPS clone. Stop it through the unit, never with `pkill`. It needs `.sandcastle/.env` (gitignored; keys in `.sandcastle/.env.example`), `gh` logged in and the npm packages of `main.mts`, installed untracked (`npm install --no-save`; `package.json` is in `.git/info/exclude`). `SANDCASTLE_DRYRUN=1 npx tsx .sandcastle/main.mts` prints the ticket it would pick and stops.
- The suite (`SUITE` in `main.mts`) is only a docs check while the repo has no code; each build/test step is added there as the code lands, and the Verify steps of the prompts with it. Every suite step, across all Sandcastle loops on the VPS, runs under `/run/lock/sandcastle-suite.lock`.
- `Sandcastle` queues a ticket. Only Rafael applies it, and only on an issue already `ready-for-agent` (`docs/agents/triage-labels.md`). The loop removes it, with a comment on the issue, when the agent made no commit or opening the PR failed; adding it back retries.
- Resume a branch: `SANDCASTLE_BRANCH=<branch> [SANDCASTLE_BASE=<base>] npx tsx .sandcastle/main.mts`; only rerun the suite: add `SANDCASTLE_RETEST=1`. A stacked PR is merged bottom-up, deleting each branch on merge.
