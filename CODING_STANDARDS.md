# Coding standards

What a review checks on a diff, beyond what clippy, the suites and `ci.yml` already catch. `AGENTS.md`
says how to work; this file says what the code must look like.

## Tests

- A behaviour fix comes with a test that fails without it. For each one, name the production line whose
  removal turns it red. A test that calls the helper itself (`replay::finish_saves()`) stays green when
  `main.rs` stops calling it, so it covers the helper, not the fix.
- A test of a default goes through the function production calls. Given the choice by the test, it stays
  green when the default changes: `Interfaces::Every` passed in says nothing about what `Network::start`
  picks.
- Wiring that only a run of the App can check is named in the PR's body as unchecked, with the steps to
  check it by hand.

## Docs and the PR's body

- Each "must" the diff adds to an ADR, a runbook or another doc has the line that meets it, in the same
  diff or already in the repo, or an open issue that the PR's body links. A body that only calls it pending
  is forgotten at the merge: #100's said the release's notes still lacked ADR 0008's warning, and it took
  the review of another PR (#114) to bring it back.
- The PR's body describes the head under review, each fix pass included: a claim a later commit made false
  ("the Rust changes are comments only") is a finding.
