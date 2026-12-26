# Releasing Live6ix

The release procedure (ADR 0004, issue #39). It runs on Rafael's PC only, and the update key never leaves it. GitHub Actions builds `ffmpeg.exe` (`.github/workflows/ffmpeg-windows.yml`) and can build the App (`.github/workflows/app-windows.yml`), and never sees the key or this procedure.

`scripts/release.mjs` does this, in order (the numbers are its own; the steps to follow are in "A release, step by step"):

2. fetch the CI-built `ffmpeg.exe` with its Corresponding Source;
3. check every SHA-256, and that the App carries that `ffmpeg.exe` inside itself;
4. assemble the Release zip (`scripts/release-zip.mjs`): the App alone;
5. sign the Update manifest, `version-windows.json`, into the work folder;
6. upload (issue #64):
   - `ffmpeg-source.tar` to FFmpeg's own source release, `ffmpeg-<app/ffmpeg/release.txt>-<the tar's SHA-256, first 12 digits>`. This release is a pre-release, so it never becomes Latest. The hash in its tag gives each FFmpeg build its own release, so a new build (a new patch, a new toolchain) never meets the tar an older zip points to. The script creates it when it's missing, and otherwise checks that it already carries the same tar;
   - the zip alone to a draft of the release `v<version>`, the only one of that tag;
7. once Rafael has checked that draft, `publish` makes it public, with its tag at the commit the App was built from, and `announce` commits the manifest as the only file of the `updates` branch.

A Live6ix release carries only its zip, next to GitHub's own "Source code" archives. The App reads the manifest from the `updates` branch at `https://raw.githubusercontent.com/RafaelHGOliveira/live6ix-open/updates/version-windows.json`. Pages has no part in it and serves only the Rendezvous page. raw.githubusercontent.com caches a file for about 5 minutes, so an announcement reaches the Apps within a few minutes. Publishing and announcing are separate steps. Nothing is announced before its zip is public, and a draft never removes the manifest the Apps read.

The zip holds the App alone. Its licenses, the third-party notices and `FFMPEG-SOURCE.txt`, which names the source release and the tar's SHA-256, are inside the App, which unpacks them to `%LOCALAPPDATA%\Live6ix\notices` when it opens (up to v0.8.3 they were in the zip too). The release's notes link the licenses and the source release, and with nothing beside the exe in the zip they are the directions next to the download: **keep those links when you edit the notes.** `ffmpeg.exe` is LGPL v2.1 or later (ADR 0005), and the source may sit on another release for two reasons. LGPL v2.1, section 4, takes source offered from the same place as the object code, and the zip and the source release are both releases of this repository. And "or later" lets Live6ix convey `ffmpeg.exe` under LGPL v3, which carries GPL version 3, section 6(d): the source on another server when clear directions to it sit next to the object code, for as long as the object code is offered. **Keep each FFmpeg source release for as long as any release that points to it is offered.** Never delete it, nor its tar, while a Live6ix release whose zip, App or notes name it is still up. v0.6.0 is the exception: its zip points to the `ffmpeg-source.tar` on its own release.

From the release after v0.7.0 on, the zip holds one program, `live6ix-open.exe`, which carries `ffmpeg.exe` inside itself (ADR 0007, issue #78): the App must be built with `LIVE6IX_EMBED_FFMPEG` (step 3 below). The Apps up to 0.7.0 can't update themselves to such a zip. Those of 0.6.1 to 0.7.0 take an `ffmpeg.exe` out of the zip too (0.6.1 a `mediamtx.exe` as well), refuse a zip without it ("Couldn't update (ffmpeg.exe is not in the zip)") and stay as they were; 0.6.0 looks for the App as `Live6ix.exe` and already couldn't take 0.6.1. Their Broadcaster downloads the new zip by hand. v0.7.0's own zip was the bridge from 0.6.x, with a `mediamtx.exe` that was a short text placeholder; no later zip carries one.

The script refuses to sign when:

- `--whats-new` is missing, or its file is missing or empty;
- any hash differs from its pin: `ffmpeg.exe` against its artifact's `ffmpeg.exe.sha256` and `app/ffmpeg/ffmpeg.exe.sha256`; `ffmpeg-source.tar` against its `.sha256` and `app/ffmpeg/ffmpeg-source.tar.sha256`, wherever the artifacts come from (`--run` or `--ffmpeg-exe` and `--ffmpeg-source`);
- `app/ffmpeg/ffmpeg-source.tar.sha256` still holds its placeholder (step 2 says how to fill it);
- the `--app` exe doesn't carry the pinned `ffmpeg.exe` inside itself (a build without `LIVE6IX_EMBED_FFMPEG`, or made before the pin changed): `app/build.rs` leaves the hash of what it embedded in the exe, as text, and the script looks for the pin there;
- the `--app` exe doesn't ask Windows for administrator rights, as a release build does (`app/build.rs`, ADR 0009);
- with `--app-run`, GitHub doesn't attest that `app-windows.yml` built that exe on `main` from the commit checked out here;
- the zip holds any file but the App, or an App that differs from the one checked;
- the key's public half isn't the one the App verifies with, or the `--app` exe doesn't hold it (an App built with a dry run's test key);
- the key is `UPDATE_KEY`'s own and its file has no passphrase, an empty one, or a second key in it ("Storing it", below).

It refuses to upload when the source release already exists but doesn't carry the `ffmpeg-source.tar` just checked, or isn't a published pre-release. Both pins, the exe's and the tar's, come from the same CI run, and the FFmpeg build is reproducible.

`publish` refuses, and publishes nothing, when:

- the manifest isn't signed with `UPDATE_KEY`'s own key, or the release doesn't carry the zip it names, as for `announce` below;
- the release doesn't exist or is already published, or the tag has more than one release (it prints their addresses);
- nothing says which commit the App was built from. A draft made with `--app-run` has it as its target, because GitHub attested it, and `publish` has GitHub attest it again for the App inside the zip. An exe given with `--app` could come from any checkout, so its draft records none: give `--commit <sha>`, and answer for it;
- that commit isn't on `main`, isn't at this version, or isn't the draft's target when both are given;
- the tag `v<version>` already exists at another commit (GitHub would leave it there), or the Latest release is newer;
- `main` has commits after that one. It lists them, and goes on only with `--not-included <main's tip>`, which it prints: commits that land later stop it again;
- a github.com link in the notes won't open, or couldn't be checked. At times GitHub refuses `/commits/` pages to whoever has no account (429): wait some minutes, or link `/compare/<from>...<to>` or `/commit/<sha>` instead. The tag doesn't exist yet, so a file linked at `v<version>` is looked up with git at that commit; the others are asked for over HTTP. The part of a link after `#` isn't checked.

`announce` refuses, and writes nothing, when:

- the manifest isn't signed with `UPDATE_KEY`'s own key (a dry run's never is);
- the release `v<version>` doesn't exist or is still a draft;
- the release doesn't carry the zip the manifest names, with GitHub's SHA-256 and the size the manifest gives (a zip rebuilt after signing);
- the release carries a `version-windows.json` (`--attach-manifest`) that isn't this manifest;
- the `updates` branch already announces a newer version;
- the zip doesn't download without an account, or isn't the one the manifest names.

It reads the branch's head, checks the manifest at that commit, and moves the branch only by a fast forward from it. If anything moved the branch in between (another `announce`), GitHub refuses and nothing changes: run it again. It fails, and never says "Announced", when GitHub doesn't confirm the branch is at the new commit. After "Announced" it waits until the address the Apps read gives this manifest (8 minutes at most). If it fails there, the version is announced all the same, and it says what that address gave.

## What you need

- Windows with the App's Rust toolchain (`cargo build` in `app/`), Node 22 or later, and [GitHub CLI](https://cli.github.com) logged in to an account that can create releases on `RafaelHGOliveira/live6ix-open` (`gh auth login`).
- PowerShell 7 (`pwsh`), for the stored passphrase and `scripts/release-window.ps1`.
- `openssl`, which comes with Git for Windows (`C:\Program Files\Git\usr\bin\openssl.exe`), to make the key.
- The update key (below), and its passphrase.

## The update key

The App trusts an update only when its manifest is signed by the Live6ix Local Ed25519 key. The key is made for Live6ix Local only, never live6ix's. Its public half is in the App (`UPDATE_KEY` in `app-core/src/update.rs`). Its private half exists only on Rafael's PC and in his backups.

### Making it (once, #40)

In PowerShell, in a folder outside the repo:

```powershell
& "C:\Program Files\Git\usr\bin\openssl.exe" genpkey -algorithm ed25519 -aes-256-cbc -out live6ix-update-key.pem
node <repo>\scripts\release.mjs public-key --key live6ix-update-key.pem
```

`openssl` asks for a passphrase twice: choose a long one and keep it in your password manager. The second command asks for it too, and prints the public half, 64 hex digits. Put that public half in `app-core/src/update.rs`, in place of `PLACEHOLDER_KEY` on `UPDATE_KEY`'s `None =>` arm, and commit that. Until then, a release build of the App fails on purpose with "UPDATE_KEY is the placeholder".

### Storing it

- Keep `live6ix-update-key.pem` outside the repo. `.gitignore` drops `*.pem` anyway, but don't rely on that.
- Never put it, or its passphrase, in a GitHub secret, a CI job, a cloud drive that syncs in the clear, a chat or an email. Nothing in CI reads it, and nothing should.
- Make two offline backups of the encrypted `.pem`, for example two USB drives kept in different places, and keep the passphrase in your password manager. The file is useless without the passphrase, and the passphrase is useless without the file.
- To sign without typing it, the passphrase can also be in Windows Credential Manager on the PC that signs, as it is on Rafael's since 2026-12-24: a generic credential named `live6ix-open/update-key`, with the passphrase as its password (Control Panel → Credential Manager → Windows Credentials → **Add a generic credential**; any user name). The cost: every program that runs in that Windows account can read it, and then needs only the `.pem` to sign an update. So a signature still waits for Rafael's word for that release, and nothing but `scripts/release.mjs` reads the credential. Never run `scripts/stored-passphrase.ps1` by hand: it writes the passphrase out. To go back to typing it: `cmdkey /delete:live6ix-open/update-key`. `release.mjs public-key` always asks.
- The script refuses to sign with a `.pem` that has no passphrase, an empty one, or a second key in it (the dry run's test key aside). To give it one, in the key's folder (after "Making it" too: `genpkey` makes a passphrase much faster to guess, with 2048 iterations instead of 600000):

  ```powershell
  & "C:\Program Files\Git\usr\bin\openssl.exe" pkcs8 -topk8 -v2 aes-256-cbc -iter 600000 -in live6ix-update-key.pem -out live6ix-update-key.new.pem
  node <repo>\scripts\release.mjs public-key --key live6ix-update-key.new.pem
  ```

  Use a passphrase without accents: some builds of `openssl` read those differently from Node. The second command must ask for the passphrase and print `UPDATE_KEY`'s 64 hex digits. Then put the new file in the old one's place, and in place of every backup made without a passphrase. The key itself is the same, so the Apps notice nothing. A deleted copy may still be recovered from a USB drive or an SSD: if a copy without a passphrase ever left your hands or was synced, treat the key as leaked (below).

### Losing it

**If the key is lost, every installed App is stranded on its version.** The Apps out there accept updates signed by that key only. Without it, no new version can reach them by themselves: every Broadcaster has to find out, download the new zip and extract it by hand. A new key needs a new App, which only a manual download brings. The same holds if the passphrase is lost.

If the key leaks, whoever has it can sign an update that every App installs. Make a new key, release a version with the new public half at once, and tell Broadcasters to download it by hand.

## A release, step by step

1. **Version.** Set `version` in `app/Cargo.toml` (for example `0.6.0`), run `cargo build` in `app/` so `app/Cargo.lock` follows, and merge that to `main`. The release is tagged `v<version>`.
2. **FFmpeg.** While the pins in `app/ffmpeg/` haven't changed, the build is the last release's: reuse its artifacts, kept in the main checkout as `build\ffmpeg-<the exe pin's first 8 digits>\` (`ffmpeg-exe\` and `ffmpeg-source\`), and go to step 3. The script checks both hashes again. If that folder is gone, make a new build as below: it is reproducible, so it matches the same pins.

   For a new build, run the FFmpeg workflow on `main`: `gh workflow run ffmpeg-windows.yml -R RafaelHGOliveira/live6ix-open`. Then take its run id from `gh run list -R RafaelHGOliveira/live6ix-open -w ffmpeg-windows`. Its artifacts are kept for 7 days. Its `ffmpeg.exe` must match `app/ffmpeg/ffmpeg.exe.sha256`, and its `ffmpeg-source.tar` must match `app/ffmpeg/ffmpeg-source.tar.sha256`. If the build changed on purpose, update those pins and `app/ffmpeg/LICENSE.txt`, a copy of the artifact's `LICENSE.txt` (and the notices, `node scripts/third-party-notices.mjs`) in a PR first. Each pin's value is the first word of the artifact's own `.sha256` (`gh run download <run id> -R RafaelHGOliveira/live6ix-open -n ffmpeg-source`).

   Keep a new build for the releases after it: download it into the main checkout's `build\ffmpeg-<8 digits>\`.

   ```powershell
   gh run download <run id> -R RafaelHGOliveira/live6ix-open -n ffmpeg-exe -n ffmpeg-source -D <main checkout>\build\ffmpeg-<8 digits>
   ```
3. **Build the App** with that `ffmpeg.exe` inside it (issue #77), from a clean checkout of `main`. Name the exe in `LIVE6IX_EMBED_FFMPEG` (a full path; its `LICENSE.txt` stays beside it), then build in `app/`:

   ```powershell
   $ff = "<main checkout>\build\ffmpeg-<8 digits>"
   $env:LIVE6IX_EMBED_FFMPEG = "$ff\ffmpeg-exe\ffmpeg.exe"
   cargo build --release --locked     # in app\
   ```

   The build stops unless that `ffmpeg.exe` is the one `app/ffmpeg/ffmpeg.exe.sha256` pins and its `LICENSE.txt` is `app/ffmpeg/LICENSE.txt`. The App is `app\target\release\live6ix-open.exe`, the only program the release ships. Without the variable nothing is embedded, and step 4 refuses that App.

   **Or let GitHub build it**, which leaves the PC free:

   ```powershell
   gh workflow run app-windows.yml -R RafaelHGOliveira/live6ix-open --ref main     # after a new FFmpeg pin: -f ffmpeg_run=<its run id>
   gh run list -R RafaelHGOliveira/live6ix-open -w app-windows -e workflow_dispatch -b main -L 1     # its run id; wait for success
   ```

   In step 4, give `--app-run <run id>` in place of `--app`, from a checkout of the commit the run built. The script downloads the exe into `build\release-<version>\app-run\` and checks its attestation. The artifact is kept for 7 days. A dry run can't use it: that exe holds the real key's public half, not a test key's.
4. **Run the script** from the repo's root. First write what changed for whoever uses the App, in English, into a Markdown file outside the checkout: the notes carry it under "What's new", and nothing is signed without it. Run without `--whats-new`, the script lists the commits since the Latest release and stops.

   ```powershell
   $ff = "<main checkout>\build\ffmpeg-<8 digits>"
   node scripts/release.mjs --app app\target\release\live6ix-open.exe --ffmpeg-exe "$ff\ffmpeg-exe" --ffmpeg-source "$ff\ffmpeg-source" --whats-new <file>.md --key <path>\live6ix-update-key.pem
   ```

   An agent runs it only when Rafael says so for that release. The passphrase comes from Windows Credential Manager when it is there and opens the key ("Storing it", above), and nothing is asked. Otherwise it is asked on a terminal, which an agent doesn't have: the script stops with "there is no terminal to ask its passphrase". The agent then runs `pwsh -NoProfile -File scripts\release-window.ps1` with the same arguments after it, in the background: that opens a window where Rafael types the passphrase, and exits with the script's code once it is done. The passphrase goes nowhere else. The window closes on success; the zip's SHA-256 is in `build\release-<version>\version-windows.json`.

   If it stops with "has no passphrase", give the key file one first ("Storing it", above): trying again in the window changes nothing until then.

   It stops before asking the passphrase when `v<version>` already has a draft, for example one whose upload failed: GitHub would keep both, and nothing could tell which one gets published. To sign again, copy the notes if you edited them, run `gh release delete v<version> -R RafaelHGOliveira/live6ix-open --yes`, then run the script. When `v<version>` is already published, don't delete it: a new build takes a new version (step 1).

   It opens the key, checks both FFmpeg artifacts and that the App carries that `ffmpeg.exe`, assembles and signs into `build\release-<version>\`, and prints the SHA-256 of the zip and of `ffmpeg-source.tar`. Then it creates or checks the source release `ffmpeg-<version of FFmpeg>-<hash>`, and creates the **draft** release `v<version>` with the zip. The signed manifest stays in `build\release-<version>\version-windows.json` for step 7. Keep that folder. With `--no-upload` it stops before the uploads and prints what it would do instead. `--run <run id>` downloads the artifacts again, into the work folder, in place of `--ffmpeg-exe` and `--ffmpeg-source`.
5. **Check the draft** on GitHub: one asset, `Live6ix-<version>.zip`, and the notes, which say what's new, link the licenses (at the tag, so those links open once it is published: step 6 checks them first) and the source release, and tell whoever updates from 0.8.4 to close the App and open it again (ADR 0009). Check that the source release `ffmpeg-<version of FFmpeg>-<hash>` is a pre-release carrying `ffmpeg-source.tar`.

   Then run the checks of the zip, from the repo's root. An agent can, with nobody playing on this PC: for about a minute of it the main monitor is recorded. No window opens, no UAC or Firewall prompt comes up, and it writes only to a temporary folder:

   ```powershell
   node scripts/check-release.mjs build\release-<version>     # ends with "ok"
   ```

   If any of the four fails, don't publish. Each prints `pass` or `FAIL`:

   - **package**: the manifest is signed with `UPDATE_KEY`'s own key and names this zip, which holds `live6ix-open.exe` alone, of this version, asking for administrator rights;
   - **first run**: that App runs by itself, with no FFmpeg around, from a folder whose path has a space and an accent. Its `inventory` lists the PC's encoders, a GPU's among them (read the line it prints: none of this PC's should be missing), and it unpacks the pinned `ffmpeg.exe` and the five notices;
   - **update** (issue #92, `app/tests/update-e2e.mjs`): the App already out there updates itself to this one. It downloads the zip of the newest release before this one, runs that App with `SCREEN_SHARE_UPDATES` naming a local server that gives it the signed manifest and the zip of the work folder, and checks that it swapped its `live6ix-open.exe` for the zip's, restarted into it, and left nothing else behind. If this one fails, every installed App would be stranded on its version. To update from an older release, run that script by itself with the version after the folder (0.8.0 at the oldest);
   - **Clip** (`app/tests/clip-close-e2e.mjs`): a Clip saved as the App closes comes out whole. It closes the App by the Host page's **End stream**, on air and with Replay alone.

   All of it runs without administrator rights (`RunAsInvoker`), so it doesn't show that 0.8.4 can't restart into a version that asks for them (ADR 0009).

   The rest is Rafael's: download the zip on a clean Windows PC (or a new user account), extract it into a folder whose path has a space and an accent, and run it through the first-run steps of the README. The window's X is a check by hand too: with Replay on for half a minute, save a Clip, close the window at once, and play the Clip to its end.
6. **Publish** the draft, as Latest, from the repo's root. An agent does it only when Rafael says so:

   ```powershell
   node scripts/release.mjs publish --version <version>     # after --app in step 4: --commit <the commit you built>
   ```

   It refuses for the reasons above, and nothing is public then. If the release has to be built or signed again, delete the draft first (step 4). Read its list of commits left out of the release before you add `--not-included`: the notes must promise none of them. Don't publish on GitHub's page or with `gh api` instead: a `PATCH` of the draft without `tag_name` resets its tag to `untagged-…`, and without `target_commitish` the tag can land on whatever `main` is at.

   The zip is now public, but no App hears of it yet. Publishing also deploys the Rendezvous page (`.github/workflows/rendezvous-pages.yml`), which the Punched path's links open. Don't announce before the new page is up: an App whose payload version (`punched::VERSION`) is newer than the page's gives links that page can't use. The command waits for that run (25 minutes at most) and for the page to have the version (11 more), then says when to announce.

   If it fails after "Published", the release is public and the command can't run again: it says what is left to check. By hand, that is:

   ```powershell
   gh run list -R RafaelHGOliveira/live6ix-open -w rendezvous-pages -L 1     # completed, success
   (Invoke-WebRequest https://rafaelhgoliveira.github.io/live6ix-open/static/rendezvous.js).Content -match 'const VERSION = (\d+);'; $Matches[1]     # punched::VERSION
   ```

   When that version changed since the previous release, wait 10 minutes more: browsers may keep the old page that long (`max-age=600`). Then announce at once, because the new page takes no Viewer to a Punched link of an App still on the old version. For the same reason, never run that workflow by hand between the merge of such a change and its release.
7. **Announce** it from the repo's root:

   ```powershell
   node scripts/release.mjs announce --version <version>
   ```

   It signs nothing, so it needs neither the key nor its passphrase. It reads `build\release-<version>\version-windows.json` (`--manifest <file>` names another one). It checks the manifest's signature against `UPDATE_KEY`'s own key, and checks that the published release carries the very zip the manifest names. It downloads that zip as an App would and checks its hash. Then it commits the manifest to the `updates` branch, creating the branch the first time, and waits, usually up to about 5 minutes, until raw.githubusercontent.com stops giving this PC the previous manifest from its cache (another region's may keep it a few minutes more). The Apps of 0.6.1 and later offer the update at their next launch after that. In those of 0.6.1 to 0.7.0 the **Update** then fails and changes nothing (above): only the Apps after 0.7.0 take it.

## A dry run, with a test key and a draft release

Do this before the first real release, and again whenever this procedure changes. Nothing in it touches the real key.

1. **A test key**, in a temporary folder:

   ```powershell
   $t = New-Item -ItemType Directory "$env:TEMP\live6ix-dry-run"
   openssl genpkey -algorithm ed25519 -out "$t\test-key.pem"
   node scripts/release.mjs public-key --key "$t\test-key.pem"
   ```

   This test key has no passphrase. It is thrown away in step 7.
2. **Build the App with the test key's public half**, which replaces `UPDATE_KEY` at build time, at a version that will never be released for real: set `version = "0.0.1"` in `app/Cargo.toml`, locally, never committed. It carries FFmpeg as a release does (step 3 of a release, with a copy of the kept artifacts, since step 3 below edits one):

   ```powershell
   Copy-Item -Recurse "<main checkout>\build\ffmpeg-<8 digits>" "$t\ci"
   $env:LIVE6IX_EMBED_FFMPEG = "$t\ci\ffmpeg-exe\ffmpeg.exe"
   $env:LIVE6IX_UPDATE_KEY = "<the 64 hex digits>"
   cargo build --release     # in app\
   ```

   Keep `LIVE6IX_UPDATE_KEY` set in this terminal: the script checks the key against it.
3. **Run the script without uploading** (it takes the version, 0.0.1, from `app/Cargo.toml`):

   ```powershell
   Set-Content "$t\whats-new.md" "A dry run."
   node scripts/release.mjs --app app\target\release\live6ix-open.exe --ffmpeg-exe "$t\ci\ffmpeg-exe" --ffmpeg-source "$t\ci\ffmpeg-source" --whats-new "$t\whats-new.md" --key "$t\test-key.pem" --work "$t\work" --no-upload
   ```

   Check that it printed every hash and wrote `Live6ix-0.0.1.zip` and `version-windows.json` in `$t\work`, and that the zip holds `live6ix-open.exe` alone. Then check that it refuses: edit one byte of `$t\ci\ffmpeg-exe\ffmpeg.exe.sha256` and run it again. It must stop with "ffmpeg.exe is … says …" and sign nothing. Put the byte back.
4. **A draft release**: run step 3's command again without `--no-upload`. Check the draft `v0.0.1` on GitHub, with the zip alone. The key isn't `UPDATE_KEY`'s own, so the script treats the run as a dry run: it uses the local tar only and never creates or changes the FFmpeg source release, and it uploads only as a `0.0.x`, a tag no real release has. Delete the draft when you're done. Never run `announce` for a dry run. It would refuse anyway, because the manifest isn't signed with `UPDATE_KEY`'s key.
5. **The update, locally** (optional): build an older App with `version = "0.0.0"`, the same `LIVE6IX_UPDATE_KEY` and the same `LIVE6IX_EMBED_FFMPEG`, and put its `live6ix-open.exe` alone in a new folder. Serve `$t\work` on `http://127.0.0.1:8000` with the paths the App asks for:

   ```powershell
   node -e "const fs=require('fs'),p=require('path');require('http').createServer((q,s)=>fs.createReadStream(p.join(process.argv[1],p.basename(q.url))).on('error',()=>{s.statusCode=404;s.end()}).pipe(s)).listen(8000)" "$t\work"
   ```

   Then open the old App with `$env:SCREEN_SHARE_UPDATES = "http://127.0.0.1:8000"`. The Card offers 0.0.1. **Update** swaps `live6ix-open.exe` and restarts. Check that the folder holds nothing else, at most its `.old`, and that the new exe has no Mark of the Web: `Get-Item <file> -Stream Zone.Identifier` finds nothing.
6. **Delete the draft**: `gh release delete v0.0.1 -R RafaelHGOliveira/live6ix-open --yes`. A draft creates no tag, so no tag is left to delete.
7. **Throw the test key away**: `Remove-Item -Recurse $t`, then `Remove-Item Env:LIVE6IX_UPDATE_KEY, Env:LIVE6IX_EMBED_FFMPEG`, and put `app/Cargo.toml`'s version back (`git checkout app/Cargo.toml app/Cargo.lock`). Then rebuild before any real release: an App built with the test key must never ship.
