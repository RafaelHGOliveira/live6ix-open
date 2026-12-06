# Contributing to Live6ix

Contributions are welcome: bug reports, fixes, tests, docs and features. For anything larger than a small fix, open an issue first, so we can agree on the approach before you spend time on it.

## The CLA

Live6ix is source-available, not open source ([PolyForm Noncommercial 1.0.0](LICENSE.md) with an [additional permission](ADDITIONAL-PERMISSION.md)), and its author, Rafael Oliveira, is the only one who licenses and sells it. So before a pull request can be merged, every author of its commits signs the [Contributor License Agreement](CLA.md), once. In plain words:

- you keep the copyright in your work and can still use it however you like;
- Rafael may use, change, relicense and sell it as part of Live6ix or anything else, under any terms, commercial ones included;
- you get no payment, royalty or ownership, and if Live6ix or a license to it is ever sold, Rafael alone receives the proceeds;
- you are credited: your name stays on your commits in this repository, so GitHub lists you among its contributors.

Read [CLA.md](CLA.md) itself: it is the agreement, and this list is only a summary.

To sign, open your pull request. The CLA Assistant bot comments on it; reply with this exact comment:

> I have read the CLA Document and I hereby sign the CLA

with nothing else in the comment. The bot records your GitHub user name in this repository and the check turns green. If it stays red after you signed, comment `recheck`. Commit with an email address linked to your GitHub account, or the bot can't tell who wrote the commits.

## Making a change

- Read [AGENTS.md](AGENTS.md): it maps the code and lists the checks.
- Keep a change to one thing, with a test that proves it.
- Run the checks for what you touched before you push:
  - `git diff --check 4b825dc642cb6eb9a060e54bf8d69288fbee4904 HEAD` and `bash scripts/scan-live6ix.sh`;
  - `node --test server/test/*.test.js` for the pages;
  - `cargo clippy --locked --all-targets -- -D warnings` and `cargo test --locked` inside `app-core/`;
  - `node scripts/third-party-notices.mjs --check` after a change to a dependency, a pin or `README.md` (AGENTS.md lists them).
- The App in `app/` builds only on Windows. Say in the pull request what you could not build or run.
- Don't run `cargo fmt`: the code isn't rustfmt-formatted.
- Write commit messages in English.
