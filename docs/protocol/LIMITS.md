# Protocol limits

What `server/src/protocol.js` accepts and what the app keeps itself under. A message outside these
limits is dropped by the server; from the host page it is answered with `rejected` (below), except an
invalid `chat_send`, which gets no answer (Live chat, below).

## WebSocket

| What | Limit | Where |
|---|---|---|
| One message | 1 MiB (UTF-8 bytes); above it the socket closes with 1009 | `rooms.js` `MAX_PAYLOAD` |
| `hello` | first message, within 5 s; `secret` ≤ 128 chars; `host` optional boolean, from an app that takes the host feeds (app-host-window spec 3.3); `browser` optional, viewer only, 1–64 chars (kick-ban spec 3) | `rooms.js`, `protocol.js` |

## `POST /api/sessions` (app → control)

| Field | Limit | Who keeps it |
|---|---|---|
| `version` | `MAJOR.MINOR.PATCH`, digits only, ≤ 32 chars; missing, malformed or below `MIN_APP_VERSION` (when set) → 503 `update_required` | app sends its crate version (`session.rs`); server checks (`version.js`) |

## `inventory` (app → control)

| Field | Limit | Who keeps it |
|---|---|---|
| `monitors` | ≤ 16 | app takes the first 16; server checks |
| `windows` | ≤ 500 | app takes the first 500; server checks |
| `windows[].title` | ≤ 200 chars, control chars turned to spaces | app (`inventory.rs` `clean_title`) |
| `games` | optional, ≤ 16; `id` 1–32 chars (Discord's are numeric, `lol` is curated), `name` ≤ 64 code points (the app cuts at 64 chars), `exes` optional, ≤ 8 executable names (no paths) of ≤ 260 code points: the game sources the app offers now (issues #35, #94), ordered suggestion-first (the page's chip is `games[0]`), missing in older apps and on the Mac | app (`games.rs`: a curated table plus Discord's detectable list, cached trimmed); server checks |
| `apps` | ≤ 200 | app truncates to 200; server checks |
| `encoders[]` | `codec` in `av1`, `h265`, `h264`; `encoder` ≤ 32 chars | server checks |
| `encoders[].reconfigures` | optional boolean, missing is `false` (an older app, the Mac): the bitrate changes inside the running FFmpeg (live-bitrate spec section 6) | app sets it; server checks (ticket 08) |
| `microphone`, `processLoopback` | boolean | server checks |
| `microphones` | optional, ≤ 32 `{id, name}`, the active capture devices (Windows; issue #29) | app takes the first 32 (#59); server checks |
| `microphones[].id` | 1 to 256 chars (code points) | app skips a device with a longer id (#59); server checks |
| `microphones[].name` | ≤ 200 characters (code points), control chars turned to spaces; empty → `Microphone`, a repeat gets ` (2)` | app (`inventory.rs` `microphones_from`, `clean_title`) (#59); server checks, counting code points (`[...name].length`): `.length` counts an emoji as 2 and would drop the whole inventory |
| `direct` | optional boolean, `true` when the app can run its own MediaMTX | app sets it; server checks |

The largest realistic inventory (500 windows with 200-char non-ASCII titles, 200 apps) is about
0.5 MB, under the 1 MiB message limit.

## config (`configure` host → control → app, and `state.config`)

A `configure` the headless app takes on stdin (or the window sends) never passes live-control's `configProblem`: the app's `reconcile` keeps it in range.

| Field | Limit |
|---|---|
| `source` | `{type: "monitor", index: 0–15}`, `{type: "window", id: ≤ 32 chars}` or `{type: "game", id: 1–32 chars}` (issue #35) |
| `codec` | `auto`, `av1`, `h265`, `h264` |
| `resolution` | 1440, 1080, 720 |
| `fps` | 120, 90, 60, 30 (120 and 90 experimental, 2026-10-11; an older app reconciles them to 60) |
| `bitrateKbps` | integer, 1000–16000 (`public/bitrate.js` `MIN_KBPS`/`MAX_KBPS`) |
| `bitrateFromTable` | boolean, optional; missing is `false` (typed). Under auto, `true` makes the bitrate follow the table of the codec on air (spec 2026-10-08-auto-codec-by-audience 3) |
| `replay` | boolean, optional; missing is `false` (an older page or saved file). The app sets it off unless its inventory says `replay` (issue #48); changing it on air is a Restart |
| `transmit` | boolean, optional; missing is `true` (an older page or saved file). Off with `replay` on is Replay only (issue #49): no RTSP, no relay, the `state` says `replay`. The app sets it on unless its inventory says `replay`, refuses both off on air and a Start with both off; changing it on air is a Restart |
| `replayMinutes` | integer, 1–10, optional; missing is 5 (`public/form.js` `MAX_REPLAY_MINUTES`; the app's `replay::MAX_MINUTES`). A change needs no Restart |
| `replayHotkey` | string, optional; missing is `Ctrl+Alt+R`. Modifiers in the order `Ctrl+`, `Alt+`, `Shift+`, `Meta+` (Win or Cmd), at least one that isn't Shift, then `A`-`Z`, `0`-`9` or `F1`-`F12` (`hotkey-cases.json`, read by `public/form.js`'s tests and the app's `hotkey::parse`; server checks, the app falls to the default). A change needs no Restart |
| `lowerBitrate` | boolean, optional; missing is `true` (an older page or saved file). Auto-lower: the app lowers the bitrate on air while the upload can't keep up (live-bitrate spec, issue #1, section 6) |
| `microphone` | boolean |
| `microphoneDevice` | optional, `null` or 1 to 256 chars (code points): the chosen capture device's id; missing or `null` = Windows default (issue #29). The app's `reconcile` drops an empty or longer one (#59) |
| `exclusions` | ≤ 200 exe names (`public/form.js` `MAX_EXCLUSIONS`, as many as the app lists apps), each ≤ 260 chars |
| `transport` | optional, `server` or `direct`; missing = `server` |
| `advanced` | optional object (the host page's Advanced section, spec 2026-10-11-advanced-encoder 3); missing = every default. All five fields required inside; the page sends the whole object or none |
| `advanced.preset` | `p1`…`p7` (default `p4`) |
| `advanced.tune` | `ll` or `ull` (default `ll`) |
| `advanced.spatialAq` | boolean (default `false`) |
| `advanced.multipass` | `off`, `qres` or `fullres` (default `off`) |
| `advanced.keyframeSec` | integer 1–10 (default 2) |

## Replay (issue #48)

`save_replay` (host → control → app) has no fields. `replay_result` (app → control → hosts): `ok` boolean and `message` 1–300 chars, built by the app's `replay::result_line`, which cuts it to fit, without a path; the server checks and relays both fields, nothing is kept for a host page that joins later. `inventory.replay`: boolean, optional, missing is false (older apps, the Mac before #52), and the page hides its Replay section. `state.hotkeyTaken`: boolean, optional, missing is false: Replay is on and the OS refused `config.replayHotkey`; the page warns.

`choose_clips_folder` (host → control → app) has no fields: the page never sets a path, the app's native picker is the only way in besides `clips_dir` in `config.json`. The folder path never passes through live-control (ruling 3 of #45, issue #51): there is no `clips_folder` message, and a `clips_folder` from an app is dropped. `replay::MAX_FOLDER` (1024 UTF-16 units) stays as the app's own guard on a pick, with a result line without the path. The page shows its Choose folder row with the Replay section (`inventory.replay`).

## `state` (app → control)

| Field | Limit |
|---|---|
| `state` | `stopped`, `replay`, `streaming`, `restarting`, `error`. `replay` (issue #49) is off air for live-control and the Viewers, who get `waiting`; an older live-control rejects it, so it is deployed before an app that sends it |
| `message` | ≤ 2000 chars (the app cuts FFmpeg failures at 1500) |
| `warnings` | ≤ 20 items, each ≤ 300 chars |

## `stats` (app → control → hosts)

| Field | Limit |
|---|---|
| `encoder` | ≤ 32 chars |
| `fps` | finite number, 0–1000 |
| `dropped` | integer ≥ 0 |
| `speed` | optional, finite number, 0–100 (the 2 s step's `out_time_us` over its wall time, not FFmpeg's run-long `speed`; absent while the picture is still: a step in which a progress block brought no new frame, and the step after it) |
| `sentKbps` | optional, integer, 0–1 000 000 (the relay's upload; missing in Direct) |
| `sendWait` | optional, finite number, 0–1 (share of time the relay's writes were blocked; missing in Direct) |
| `encoderUse` | optional, finite number, 0–100 (the GPU video encoder's busiest engine; Windows only) |
| `encoderOthers` | optional, finite number, 0–100 (what other programs use of that engine) |
| `bitrateKbps` | optional, integer, 1000–16000: the bitrate on air; equal to `config.bitrateKbps` unless Auto-lower moved it (live-bitrate spec section 6) |

Dropped by the server unless the state is `streaming`. A host that joins gets the last one only if it
arrived less than 2 s ago (the page counts it fresh for `public/stats.js` `STATS_FRESH_MS` from its
own arrival). Viewers never get it.

## `playback` (viewer → control; spec 2026-10-11-live-diagnostics 4.2)

| Field | Limit |
|---|---|
| `fps` | optional, finite number, 0–1000 |
| `freezes` | optional, integer, 0–10 000 |
| `freezeMs` | optional, integer, 0–600 000 |
| `lost` | optional, integer, 0–10 000 000 |
| `jitterMs` | optional, finite number, 0–100 000 |
| `rttMs` | optional, finite number, 0–100 000 |
| `dropped` | optional, integer, 0–100 000 |
| `decodeMs` | optional, finite number, 0–10 000 |
| `bufferMs` | optional, finite number, 0–100 000 |
| `bufferTargetMs` | optional, finite number, 0–100 000 |
| `bufferMinMs` | optional, finite number, 0–100 000 |

Taken at most once per 5 s per viewer socket, and only while that viewer declared `watching`; the
rest are dropped without an answer. Never forwarded as is: hosts see the last minute's `freezes` and
`freezeMs` per tab in `viewers`.

The host `count` (control → host page or host app with `host: true`) always carries `server: { cpu, discarded }`:
`cpu` the VPS's CPU % over the last poll window, `discarded` the frames MediaMTX dropped toward this
session's readers in it (`null` in Direct); each `null` until two polls.
It also always carries `upstream` (freeze-causes spec 3.2): `null`, or when every viewer that
reported froze in the last 60 s and the host's side explains it, `{ kind: "server", discarded }`
(integer, frames discarded toward the viewers, the preview left out), `{ kind: "upload", blocked }`
(integer %, 25–100) or `{ kind: "encoder", fps, target }` (`fps` one decimal, `target` the config's
fps). Readers ignore a `kind` they don't know; the app keeps it as sent.

## Host thumbnail (spec 2026-10-09-host-thumbnail 3)

| What | Limit | Who keeps it |
|---|---|---|
| `thumbnail.source` | as `config.source` | app sends the config's; server checks |
| `thumbnail.jpeg` | standard base64 (`A–Z a–z 0–9 + /`, up to two `=` at the end), 1–262 144 chars (`protocol.js` `MAX_THUMBNAIL`) | app skips a larger image (`thumbnail.rs` `MAX_BASE64`); server checks |
| `thumbnail.minimized` | `true` only, never with `jpeg` | server checks |
| Rate | one a second, from a one-image slot (a slow upload skips images, never queues them) | app |
| Relay | hosts only, while `state` is `stopped` or `error`; a host with more than 256 KiB unsent skips it (`rooms.js` `THUMBNAIL_BACKLOG`); a joining host gets the last one if under 2 s old | server |
| `visible.visible` | boolean; never forwarded to the app | server checks |
| `hosts.open` | boolean, built by the server; to a joining app and when it flips | server |

## `capabilities` (viewer → control)

| Field | Limit |
|---|---|
| `codecs` | each in `av1`, `h265`, `h264` |
| `whepFailed` | boolean |
| `whepFailure` | optional, `codec` or `network`, only with `whepFailed: true` (the last failure's kind) |
| `name` | optional, ≤ 40 chars (`public/names.js` `MAX_NAME`); control and format characters, line and paragraph separators, other spaces and blank-looking letters turned to spaces and trimmed by the server; missing or blank becomes "Viewer"; the page sends it already cleaned and cut to 40 (blank → browser label) |
| `tab` | optional, 1–64 chars; the page sends a `crypto.randomUUID()` made once per page load; missing → `c1`, `c2`… from a per-session counter |
| `watching` | optional boolean, true while the page's WHEP connection is up; missing counts as false |

## `announce` (host page or app → control) and the Discord bot

Spec: `docs/superpowers/specs/2026-10-07-discord-announce-design.md`. An app with `host: true` sends `announce` and `discord_channel` too, and gets `announce_state` (app-host-window spec 3.3, 3.4).

| What | Limit | Who keeps it |
|---|---|---|
| `announce.mode` | `off`, `chat` (`public/announce-line.js` `ANNOUNCE_MODES`; discord-mentions spec) | server checks |
| `announce.remembered` | optional, boolean | server checks |
| Mentions per announce | ≤ 50 (a voice channel holds up to 99; 50 mentions keep the text far under Discord's 2000) | `live-discord` `plan` (`MAX_MENTIONS`) |
| Discord ID | digits, 17–20 chars | `/admin` checks; `live-control` (`DISCORD_ID`, the call poll; `parseMessage` for `discord_channel`, `checkCall` for `guildId`, `channelId` and the channel IDs, `channelsFor`) and `live-discord` (`validWhere`, `/where`; `validAnnounce` for `channels`) check it again |
| `/announce` wait | 15 s | `live-control` (`announceTimeoutMs`) |
| `/poke` wait | 3 s | `live-control` (`pokeTimeoutMs`) |
| Sync poll | every 10 s | `live-discord` |
| `discord_link.username` | only `null` (unlink); a username is refused. Linking is by Discord login (`/api/discord/login`) | server checks (`parseMessage`) |
| `/oauth` wait | 10 s | `live-control` (`oauthTimeoutMs`) |
| `/where` wait | 2 s | `live-control` (`whereTimeoutMs`) |
| Call status poll | every 5 s, while a host page is open, a host app is connected or a live with a Discord ID is on air | `live-control` (`callPollMs`) |
| `announce_state.call` channel and guild | 1–100 chars each (Discord's name limits), else `unknown` | `live-control` checks (`checkCall`) |
| `announce_state.call.channels` | ≤ 100 `{ id, name }`, `id` a Discord ID, `name` 1–100 chars; more or other is `unknown` (discord-text-channel spec) | `live-discord` sends at most 100 (`channels.js` `MAX_CHANNELS`); `live-control` checks (`checkCall`) |
| Saved text channels per Discord account | ≤ 50 servers | `live-control` (`setDiscordChannel` refuses the 51st, `channelsFor` sends the first 50); `live-discord` (`validAnnounce`, 400 above) |
| `discord_channel` | `guild` a Discord ID; `channel` a Discord ID or `null` | server checks (`parseMessage`) |
| Member refresh for the channel list | at most once per 60 s per server and broadcaster | `live-discord` (`gateway.js` `MEMBER_REFRESH_MS`) |
| Login `state` | one use, 10 min, ≤ 100 held | `live-control` (`loginTtlMs`, `MAX_LOGINS`) |
| Login `code` | ≤ 200 chars; `redirectUri` ≤ 300 | `live-control` (`MAX_CODE`, refused as `login_failed`), `live-discord` checks |

`announce_state` (control → host page, or host app with `host: true`) is described in the spec, section 4.1; fixture `announce_state.json`.
The loopback HTTP between `live-control` and `live-discord` has the fixtures `discord-announce.json`,
`discord-announce-result.json`, `discord-sessions.json`, `discord-oauth.json`,
`discord-oauth-result.json`, `discord-where.json` and `discord-where-result.json`. `discord_link`
(host page or host app → control) only unlinks the broadcaster's Discord (`username`: `null`); linking is by Discord
login (spec 3.5, security-hardening spec 4).
`announce_state.call` is the call the bot sees the broadcaster in (`docs/superpowers/specs/2026-10-09-discord-call-status-design.md`).
`discord_channel` (host page or host app → control, fixture `discord_channel.json`) picks the announce's text channel per server (`docs/superpowers/specs/2026-10-09-discord-text-channel-design.md`).

## `viewers` (control → host page, or host app with `host: true`)

One entry `{id, name, watching}` (plus optional `freezes`, integer, and `freezeMs`, integer ms: the last minute's freezes from the tab's `playback` reports; absent until one arrives) per `tab`, in order of first appearance; two sockets of one tab are
one entry. With `freezes` above 0, an entry may carry `cause` (freeze-causes spec 3.1): `{ kind: "pc", decodeMs }` (the window's worst, one decimal) or `{ kind: "network", lost }` (integer); readers ignore a `kind` they don't know. At most 20 entries (`maxViewerSockets`), names as `capabilities.name` after cleaning, or
the Discord username of a valid `viewer_discord` cookie, which also adds `discord: true` (absent
otherwise; `docs/superpowers/specs/2026-10-10-viewer-name-gate-design.md` 4.3). Sent when the list
changes (batched over 250 ms) and to a host page or host app that joins.

## Viewer `count` (control → viewer page)

`{type: "count", watching, viewers}`: `watching` is the reader count the host gets too; `viewers`
is who says they watch (`capabilities.watching`), one `{name}` per tab as in `viewers` above (same
names, same order, at most 20), the receiving socket's own tab marked `you: true`. Nothing else of
the host's list (no id, Discord mark or freezes). Sent with each count tick (2 s). The two can
differ for a tick: the number comes from MediaMTX, the names from the pages (Rafael, 2026-10-21).

## Kick and ban (kick-ban spec 3)

| What | Limit | Who keeps it |
|---|---|---|
| `kick` (host page → control) | `id` 1–64 chars (a `viewers` tab); `ban` boolean; never forwarded to the app | server checks |
| `unban` (host page → control) | `id` 1–64 chars (a `bans` entry) | server checks |
| `bans` (control → host page) | at most 100 entries (`MAX_BANS`, oldest dropped); `{id, name, at, discord?}`, never the IP or browser mark; not sent to the app | server |
| `kicked` (control → host page) | `ids` the tabs removed (the kicked one first), `name`, `ban`; only after a kick that removed a socket; not sent to the app | server |
| `removed` (control → viewer) | `banned` boolean; always followed by close 4403 | server |
| Server-mode WHEP `?token=` | the token of an open viewer socket, not being removed, that has sent `capabilities` with a `tab`; else the webhook denies (401) | server (`webhook.js`) |
| ids kept per tab | at most 8 per tab (a 9th cuts the oldest), at most 256 tabs | server (`removal.js`) |

## `audience` (control → app)

`codecs`: what every viewer with `capabilities` declares, a subset of `av1`, `h265`, `h264` in that
order (so at most 3), or `null` with no viewer known. Built by the server from validated
`capabilities`; the app takes only those three names. Sent to a joining app and when it changes
(spec 2026-10-08-auto-codec-by-audience 3).

## `rejected` (control → host)

`{ "type": "rejected", "message": "<why>" }` (`rejected.json`) answers a host message the server
refused (invalid config, wrong type for the role, invalid JSON). The message is for people and
the page shows it; nothing reaches the app. The one exception is an invalid `chat_send`: it gets no
answer, since the page redraws its settings form on a `rejected`.

## Live chat (spec 2026-10-14-live-chat)

`chat_send` (viewer or host page → control, `chat_send.json`): `text`, 1 to 300 UTF-16 code units
(`MAX_CHAT`, `public/chat.js`). The server cleans it (`cleanChat`: line breaks, control and format
characters and odd spaces become spaces, then trim; the zero-width joiners and tag characters of
emoji sequences stay) and drops it when blank, from a viewer that hasn't sent `capabilities` yet,
from a socket being closed, or past 5 per 5 s (`CHAT_BURST`, `CHAT_WINDOW_MS`) per IP for viewers
(their sockets share it, a reopened one too; with a call group, per IP per group) and per socket for host pages, with a `logLimited` line
without the text. The pages hold back the same 5 over 6 s (`CHAT_PAGE_WINDOW_MS`: they count send
times, the server arrival times). An invalid `chat_send` gets no answer, from a host page either (no
`rejected`: the host page redraws its settings form on one). The app's role can't send it and never
receives chat.

`chat` (control → every viewer and host socket of the session, or of every session of its call group, `chat.json`, `chat-host.json`):
`{ id, at, name, text }`, plus `host: true` (the host page's) or `discord: true` (a viewer's Discord
login), each absent when false, and on a viewer's message `tab` (its `viewers` id) to host sockets
only, never to viewers. `name` comes from the server, never from the message: the viewer's name as in
`viewers`, for the host their name in the server of their Discord call, from the bot's `/where`
(cleaned, at most 40, "Host" when not linked or in no call). The invite's name never: it is for `/admin` only (Rafael, 2026-10-20). `id` comes from one counter for the whole process (only increasing, unique across a group's sessions, continuing past the restored ones after a restart); `at` is the server's clock in ms.

`chat_history` (control → a joining viewer or host, after `hello_ok` and `state`,
`chat_history.json`): `messages`, the last 100 (`CHAT_HISTORY`) of the session, or of its call group
when it is in one, oldest first, each a `chat` without `type` (`tab` only to a host); `[]` when empty.
It is also sent again to every socket when a group forms or splits. Kept in memory and in the restart snapshot, so an
orderly restart of live-control keeps it.

## Call tabs (spec 2026-10-18-call-tabs)

`lives` (control → viewer sockets only, `lives.json`): `lives`, the lives in the viewer's Group (Discord call or Party),
`[{ id, name }]` oldest first, at most `MAX_LIVES` (8, `groups.js`) entries, `name` at most `MAX_NAME`
(40, `public/names.js`; the broadcaster's name in the call's server, from `/where`, cleaned; "Host" without one). `[]` when the live is alone. Sent to every viewer
socket after `hello_ok`, `state` and `chat_history` (in that order) and on every change of the group; host pages and the app never get it.
The server builds it, nothing parses it: the app (`app-core`) reads no viewer message.

## Party (spec #12)

Host page ⇄ control only: the app never gets these. Viewers keep `lives` (above): a Party's on-air
Lives are one Group with the Call group's (`groups.js` `union`), the same tabs and chat.

| What | Limit | Who keeps it |
|---|---|---|
| `party_request` (`party_request.json`) | `link` a string of at most 512 chars (`MAX_LINK`); anything that isn't a viewer link of this server (`PUBLIC_ORIGIN`, path `/<10 chars of [a-z2-7]>`, query and hash ignored) answers `party` with notice `bad_link`, not `rejected` | server checks |
| `party_answer` (`party_answer.json`) | `from` a session id (`[a-z2-7]{10}`), `accept` boolean | server checks |
| `party_cancel`, `party_leave` | no fields | server |
| Sent requests | one pending per Live (`pending`); one per pair: asking the Live that already asked you accepts its request | server (`party.js`) |
| After a decline or a cancel | the same Live may ask the same Live again after 1 minute (`PARTY_WAIT_MS`, `wait`): asking and cancelling in a loop rings the other Live's Chime at most once a minute | server (`party.js`) |
| Party size | the Group it makes, Call and Party together, at most `MAX_LIVES` (8, `full`), checked at the request and again at the accept | server (`party.js`) |

`party` (control → host sockets, `party.json`), after `hello_ok` and on every change of that Live's
Party, sent request or received ones: `members` the other Lives of the Party, `sent` the pending sent
request or null, `received` the requests waiting for this Live, each `{ id, name, link }`: `link` the
viewer link built by the server (never the pasted text), `name` the Broadcaster's Discord name or "Host",
never the Invite's. `notice` null or `{ kind, at }` (`at` the server's clock in ms): `kind` one of
`accepted`, `declined`, `left` (the asked Live ended), or a refusal `bad_link`, `own_live`, `no_live`,
`already_together`, `pending`, `wait`, `full`. The Party survives an orderly restart (the snapshot);
pending requests, declines and notices do not.

## Direct mode (control ⇄ app, `POST /<id>/direct`)

| What | Limit | Who keeps it |
|---|---|---|
| `POST /<id>/direct` body (SDP) | ≤ 65 536 bytes (UTF-8, as `readText` counts); more → 413 | server (`http.js`) |
| `POST /<id>/direct` `?token=` | one of the session's open viewer sockets that has sent `capabilities` with a `tab` (`hello_ok {token}`, 43 chars base64url, one per socket); else 403, empty body; `?preview=` skips it | server (`direct.js`) |
| `POST /<id>/direct`, `DELETE /<id>/direct/<session>` | together ≤ 120 a minute per client IP (`config.js` `directPerMinute`); more → 429, empty body | server (`http.js`) |
| `whep_offer` | `rid` ≤ 32 chars, made by the server; `sdp` as the body | server |
| `whep_answer` | `rid` ≤ 32; `status` integer 100–599; with 201: `sdp` ≤ 65 536, `session` and `id` 1–64 chars each of `[A-Za-z0-9-]` (the DELETE route's charset) | server checks |
| `whep_delete` | `session` 1–64 chars from the `Location` path (`[A-Za-z0-9-]`) | server |
| `readers` | `ready` boolean; `ids` ≤ 64 items of 1–64 chars; `bytesReceived` integer ≥ 0; every 2 s, stale after 6 s | app sends; server checks |
| Answer wait | 10 s (`directAnswerMs`), then 504; the app's socket closing meanwhile → 503 | server |

`session` is the secret at the end of MediaMTX's `Location` (DELETE only); `id` is MediaMTX's
`ID` header, the id its API lists. They differ (P1).

## Connections

| What | Limit | `config.js` |
|---|---|---|
| Viewer sockets per session | 20 | `maxViewerSockets` |
| Viewer sockets per session from one IP | 5 | `maxViewerSocketsPerIp` |
| Sockets without `hello` yet, all sessions | 50; more get HTTP 503 at the upgrade | `maxPendingSockets` |
| WHEP viewers per session (preview not counted) | 15 | `maxViewers` |

## Close codes

| Code | Meaning | Page |
|---|---|---|
| 1000 | session ended (after `ended`) | final |
| 4400 | no or invalid `hello` (e.g. host key over 128 chars) | host page falls back to viewer; viewer: final |
| 4401 | wrong token or key | host page falls back to viewer |
| 4403 | removed by the host (after `removed`): kicked or banned | viewer: final, no reconnect |
| 4404 | no such session | final |
| 4409 | app replaced by a newer connection | (app only) |
| 4429 | room full, or too many sockets from one IP | final |
| other (1001, 1006…) | network, Caddy reload, server going away | page reconnects with growing waits |
