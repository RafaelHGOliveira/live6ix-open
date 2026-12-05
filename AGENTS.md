# live6ix-open

- `AGENTS.md` holds the project instructions; `CLAUDE.md` is only `@AGENTS.md`. Edit `AGENTS.md` only.
- The decisions are the GitHub issue labelled `wayfinder:map` and its sub-issues. The v1 spec is issue #22, and its sub-issues are the tickets.
- The original product is the private repo `RafaelHGOliveira/live6ix`. Its kept parts came here as one snapshot of live6ix `eba96c1` with no history (#23). Read it for context, but copy nothing more of it without a ticket. Nothing of its infrastructure comes along. `bash scripts/scan-live6ix.sh` must stay clean: no live6ix host, key, certificate, invite, token or personal path.
- Commit messages in English, with no `Co-Authored-By` line of any agent.

## Map

- `app-core/` is the shared core, as in live6ix (crate `screen-share-core`). It builds and tests on Linux: `cargo test --locked` and `cargo clippy --locked --all-targets -- -D warnings` inside `app-core/`. Never run `cargo fmt`: the code isn't rustfmt-formatted.
- `app/` is the Windows App. It builds only on Windows. `app/ffmpeg/` is its FFmpeg, built from pinned upstream sources by `.github/workflows/ffmpeg-windows.yml` (by hand only), whose artifacts are the exe and its Corresponding Source.
- `server/public/` holds the Host and Viewer pages, and `server/test/` their tests (`node --test server/test/*.test.js`). live-control itself didn't come along.
- `docs/protocol/` is the WebSocket contract: fixtures the core and the page tests read.
- The App serves the Host page itself on 127.0.0.1 (`app-core/src/local.rs`, which builds `server/public/` in: a new page file goes in its `FILES`). `app/tests/host-page-e2e.mjs` drives the real App over it, on Windows only.
- The App serves the Viewers on every interface (`app-core/src/network.rs`, issue #27): the Viewer page, WHEP proxied to its MediaMTX and the Viewer socket, all under the Link secret. `app-core/src/room.rs` turns the Viewers' `capabilities` into Auto's Audience and the host's `count` and `viewers`. `app-core/src/reports.rs` turns their `playback` reports (every 2 s) into Auto-lower's signal (issue #29), and `app-core/src/causes.rs` into the Freeze cause. `network.rs` also runs the room (issue #28): the Live chat in memory, Kick and Ban, 15 Viewers, per-address rate limits; the Host page's `kick`, `unban` and `chat_send` reach it through the session. `app/tests/viewer-e2e.mjs` watches the real App with headless Chromium, on Windows only.
- `app-core/src/reach/` is the Reach module (issue #30): ports and the Link secret in; the Reach, the links and `stop` out. Its checks (STUN, the router's WAN over UPnP IGD or NAT-PMP, global IPv6) run at launch and on a network change; its tests run against the loopback stand-ins in `reach/stand_ins.rs`, which the Paths (#31, #32, #33) reuse. The STUN servers come from `config.json`'s `stun_servers`, never the Host page. Each Reach text and its one next step live together in `reach::Scope` (`text`, `step`; issue #34): the Card, the Host page and the docs quote them word for word, and none mentions the router or UPnP. The Mapped path (`reach/mapped.rs`, #31) maps both ports over UPnP IGD, NAT-PMP, then PCP, tested against `stand_ins::router`; `Reach::follow` drops MediaMTX's mapping while MediaMTX doesn't run, and `stop` (or a drop) removes the rest. Only when it fails, the IPv6 path (#32) opens pinholes for both ports on the global IPv6 address over UPnP IGDv2, then PCP over IPv6 (held by the same `mapped::Held`); the network listener also binds IPv6.
- The Punched path (issue #33), when both fail and STUN answered: `reach/punched.rs` is the Rendezvous, offers and answers sealed with the room key (AES-256-GCM) in ephemeral Nostr events (kind 25050) over the relays of `config.json`'s `relays` (default: `server/public/rendezvous.json`, which the page reads too); `stand_ins::relay` is a local relay. `app-core/src/channel.rs` answers with str0m on one UDP port (8191): the data channel carries the Viewer socket's messages into the same room (`network::Room`), and media offers go to WHEP with the token it hands out. The link is the Rendezvous page plus `#<Link secret>.<room key>`; the page is the Viewer page built static by `scripts/build-rendezvous.mjs` (`server/public/rendezvous.js` does its signaling) and published to GitHub Pages by `.github/workflows/rendezvous-pages.yml`, by hand or on a release only. `SCREEN_SHARE_PUNCHED=1` leaves only that path; `app/tests/rendezvous-e2e.mjs` uses it, on Windows only.
- `app/mediamtx.json` is the one pin of the MediaMTX release (version, official Windows asset, SHA-256): the notices, the zip and the release read it.
- Defaults that pointed at live6ix's VPS are placeholders that resolve nowhere (`server.invalid`). The TLS relay is gone (#25), and the update key is a placeholder whose private half is gone.
- Commit messages in English, with no `Co-Authored-By` line of any agent.

## Agent skills

### Issue tracker

GitHub Issues of `RafaelHGOliveira/live6ix-open` through `gh`, with sub-issues and native dependencies for blocking. See `docs/agents/issue-tracker.md`.

### Triage labels

Default vocabulary (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`) as GitHub labels. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: `GLOSSARY.md` + `docs/adr/` at the root, created lazily. See `docs/agents/domain.md`.

## Sandcastle loop

- `.sandcastle/` is the issue-to-PR agent loop for issues labelled `Sandcastle`, set up as in live6ix and run on the VPS (`main.mts` header: implementer, reviewer and fixer all Opus at effort high (`SANDCASTLE_EFFORT` in `/etc/vps-agents/sandcastle/live6ix-local.conf`), no separate planning step; the host suite is Linux-only, the PR body names what it cannot test). It never merges or deploys.
- It runs as the systemd unit `sandcastle@live6ix-local` (vps-agents repo), which runs `.sandcastle/loop.sh` from the VPS clone. Stop it through the unit, never with `pkill`. It needs the agents' tokens in `.sandcastle/secrets.env` (mode 600, gitignored; keys in `.sandcastle/secrets.env.example`), `gh` logged in and the npm packages of `main.mts`, installed untracked (`npm install --no-save`; `package.json` is in `.git/info/exclude`). `SANDCASTLE_DRYRUN=1 npx tsx .sandcastle/main.mts` prints the ticket it would pick and stops.
- The tokens never go in `.sandcastle/.env`, nor in `bwrap()`'s or `claudeCode()`'s `env`: Sandcastle puts each of those variables on a command line (`bwrap --setenv`, `export`), which `ps` and `systemctl status` show (#53). `.sandcastle/sandbox.mts` mounts `secrets.env` read-only and `.sandcastle/bin/claude`, first on the sandbox's `PATH`, loads it into claude's environment; it refuses to start an agent while `.env` defines a token. `.sandcastle/sandbox.test.mts` checks it on the real sandbox (`node --import tsx --test .sandcastle/*.test.mts` from the VPS clone). Models are named by alias (`opus`), never by pinned id.
- The suite (`SUITE` in `main.mts`): the whitespace check, the live6ix scan, the page tests, the core's clippy and tests, and `.sandcastle/`'s own test when the diff touches `.sandcastle/`. A new build/test step goes there, with `NOT_ON_LINUX` and the Verify steps of the prompts. Every suite step, across all Sandcastle loops on the VPS, runs under `/run/lock/sandcastle-suite.lock`.
- `Sandcastle` queues a ticket. Only Rafael applies it, and only on an issue already `ready-for-agent` (`docs/agents/triage-labels.md`). The loop removes it, with a comment on the issue, when the agent made no commit or opening the PR failed; adding it back retries.
- Resume a branch: `SANDCASTLE_BRANCH=<branch> [SANDCASTLE_BASE=<base>] npx tsx .sandcastle/main.mts`; only rerun the suite: add `SANDCASTLE_RETEST=1`. A stacked PR is merged bottom-up, deleting each branch on merge.
