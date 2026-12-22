# Coding standards

What a review checks on a diff, beyond what clippy, the suites and `ci.yml` already catch. `AGENTS.md`
says how to work; this file says what the code must look like.

## Tests

- A behaviour fix comes with a test that fails without it. For each one, name the production line whose
  removal turns it red. A test that calls the helper itself (`replay::finish_saves()`) stays green when
  `main.rs` and `window.rs` stop calling it, so it covers the helper, not the fix.
- A test of a default goes through the function production calls. Given the choice by the test, it stays
  green when the default changes: `Interfaces::Every` passed in says nothing about what `Network::start`
  picks.
- Wiring that only a run of the App can check is named in the PR's body as unchecked, with the steps to
  check it by hand.
