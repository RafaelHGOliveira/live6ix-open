# Protocol limits

What `server/src/protocol.js` accepts and what the app keeps itself under. A message outside these
limits is dropped by the server; from the host page it is answered with `rejected` (below), except an
invalid `chat_send`, which gets no answer (Live chat, below).

## WebSocket

| What | Limit | Where |
|---|---|---|
| One message | 1 MiB (UTF-8 bytes); above it the socket closes with 1009 | `rooms.js` `MAX_PAYLOAD` |
| `hello` | first message, within 5 s; `secret` ≤ 128 chars; `browser` optional, viewer only, 1–64 chars (kick-ban spec 3) | `rooms.js`, `protocol.js` |

## The App's local listener (issue #26)

The App serves the Host page itself, with no live-control: `app-core/src/local.rs`, on 127.0.0.1 only.

| What | How |
|---|---|
| Address | `http://127.0.0.1:<port>/<page>#<key>`: `page` is 10 chars of `[a-z2-7]`, `key` 64 hex chars, both fresh per run; the files are under `/static/`, the control socket is `/api/ws/<page>` |
| Requests | only with `Host: 127.0.0.1:<port>`, else 404; a WebSocket whose `Origin` is another page's gets 403 |
| `hello` | the first message, within 5 s, `role: "host"` with the key as `secret`; anything else closes with 4401. Then `hello_ok`, the last `inventory`, `state`, `count` and `viewers`, and every message as it comes |
| host → App | `configure`, `start`, `stop`, `refresh_inventory`, `save_replay`, `choose_clips_folder`, `visible`, `quit`. A `configure` that doesn't parse gets `rejected`; any other message is ignored. `visible` is combined over every Host page (a page is visible from its `hello`): the session hears visible while any page is, and only when that changes |
| App → host | `inventory`, `state` (with `connected: true`: the App is the server), `count`, `viewers`, `stats`, `thumbnail`, `replay_result`; at End stream, `ended` with `reason: "app_closed"`, then close 1000 |
| One message | 1 MiB |
| App → host, also | `link` (`link.json`): the LAN viewer link, for the link field and its Copy; kept for a page that joins later |

## The App's network listener (issue #27)

The App serves the Viewers itself: `app-core/src/network.rs`, on every IPv4 interface, port 8190 (taken: any free one).

| What | How |
|---|---|
| Link | `http://<LAN address>:<port>/<secret>`. The Link secret is 26 chars of `[a-z2-7]` (130 bits from the OS's CSPRNG), new for each Live, compared in constant time |
| Routes | `GET /<secret>` the Viewer page (its `/static/` references rewritten to `/<secret>/static/`), `GET /<secret>/static/<file>`, `POST /<secret>/direct` and `DELETE /<secret>/direct/<session>` (WHEP), `GET /api/ws/<secret>` (the Viewer socket). Anything else, a wrong or missing secret, or another method: 404 with an empty body |
| WHEP | the offer (≤ 65 536 bytes, more → 413) goes to MediaMTX's WHEP on 127.0.0.1 with its read secret; a 201 comes back with `Location: /<secret>/direct/<session>`, any other status as MediaMTX gave it, with an empty body; 404 while no MediaMTX runs. `?token=` is ignored |
| `hello` | the first message, within 5 s, `role: "viewer"`; anything else closes with 4400. Then `hello_ok`, the Viewer `state`, the Viewer `count`. A 21st socket closes with 4429 |
| viewer → App | `capabilities` (below): every socket's last one is the room (`Command::Room`): Auto's Audience is what all of them declare (none: nothing restricts), and the host gets `count` and `viewers` from it. Anything else is ignored |
| App → viewer | `state` (`state-viewer.json`): `streaming` with `codec`, `restarting` while it starts or Restarts, `waiting` otherwise (stopped, Replay only, error); sent when it changes. `count` (Viewer `count`, below) when the room changes. At End stream, `ended` with `reason: "app_closed"`, then close 1000 |

## `inventory` (app → control)

| Field | Limit | Who keeps it |
|---|---|---|
| `monitors` | ≤ 16 | app takes the first 16; server checks |
| `windows` | ≤ 500 | app takes the first 500; server checks |
| `windows[].title` | ≤ 200 chars, control chars turned to spaces | app (`inventory.rs` `clean_title`) |
| `apps` | ≤ 200 | app truncates to 200; server checks |
| `encoders[]` | `codec` in `av1`, `h265`, `h264`; `encoder` ≤ 32 chars | server checks |
| `encoders[].reconfigures` | optional boolean, missing is `false` (an older app): the bitrate changes inside the running FFmpeg (live-bitrate spec section 6) | app sets it; server checks (ticket 08) |
| `microphone`, `processLoopback` | boolean | server checks |
| `microphones` | optional, ≤ 32 `{id, name}`, the active capture devices (Windows; issue #29) | app takes the first 32 (#59); server checks |
| `microphones[].id` | 1 to 256 chars (code points) | app skips a device with a longer id (#59); server checks |
| `microphones[].name` | ≤ 200 characters (code points), control chars turned to spaces; empty → `Microphone`, a repeat gets ` (2)` | app (`inventory.rs` `microphones_from`, `clean_title`) (#59); server checks, counting code points (`[...name].length`): `.length` counts an emoji as 2 and would drop the whole inventory |

The largest realistic inventory (500 windows with 200-char non-ASCII titles, 200 apps) is about
0.5 MB, under the 1 MiB message limit.

## config (`configure` host → control → app, and `state.config`)

A `configure` the headless app takes on stdin (or the window sends) never passes live-control's `configProblem`: the app's `reconcile` keeps it in range.

| Field | Limit |
|---|---|
| `source` | `{type: "monitor", index: 0–15}` or `{type: "window", id: ≤ 32 chars}` |
| `codec` | `auto`, `av1`, `h265`, `h264` |
| `resolution` | 1440, 1080, 720 |
| `fps` | 120, 90, 60, 30 (120 and 90 experimental, 2026-10-11; an older app reconciles them to 60) |
| `bitrateKbps` | integer, 1000–16000 (`public/bitrate.js` `MIN_KBPS`/`MAX_KBPS`) |
| `bitrateFromTable` | boolean, optional; missing is `false` (typed). Under auto, `true` makes the bitrate follow the table of the codec on air (spec 2026-10-08-auto-codec-by-audience 3) |
| `replay` | boolean, optional; missing is `false` (an older page or saved file). The app sets it off unless its inventory says `replay` (issue #48); changing it on air is a Restart |
| `transmit` | boolean, optional; missing is `true` (an older page or saved file). Off with `replay` on is Replay only (issue #49): no RTSP, the `state` says `replay`. The app sets it on unless its inventory says `replay`, refuses both off on air and a Start with both off; changing it on air is a Restart |
| `replayMinutes` | integer, 1–10, optional; missing is 5 (`public/form.js` `MAX_REPLAY_MINUTES`; the app's `replay::MAX_MINUTES`). A change needs no Restart |
| `replayHotkey` | string, optional; missing is `Ctrl+Alt+R`. Modifiers in the order `Ctrl+`, `Alt+`, `Shift+`, `Meta+` (Win or Cmd), at least one that isn't Shift, then `A`-`Z`, `0`-`9` or `F1`-`F12` (`hotkey-cases.json`, read by `public/form.js`'s tests and the app's `hotkey::parse`; server checks, the app falls to the default). A change needs no Restart |
| `lowerBitrate` | boolean, optional; missing is `true` (an older page or saved file). Auto-lower: the app lowers the bitrate on air while the upload can't keep up (live-bitrate spec, issue #1, section 6) |
| `microphone` | boolean |
| `microphoneDevice` | optional, `null` or 1 to 256 chars (code points): the chosen capture device's id; missing or `null` = Windows default (issue #29). The app's `reconcile` drops an empty or longer one (#59) |
| `exclusions` | ≤ 200 exe names (`public/form.js` `MAX_EXCLUSIONS`, as many as the app lists apps), each ≤ 260 chars |
| `advanced` | optional object (the host page's Advanced section, spec 2026-10-11-advanced-encoder 3); missing = every default. All five fields required inside; the page sends the whole object or none |
| `advanced.preset` | `p1`…`p7` (default `p4`) |
| `advanced.tune` | `ll` or `ull` (default `ll`) |
| `advanced.spatialAq` | boolean (default `false`) |
| `advanced.multipass` | `off`, `qres` or `fullres` (default `off`) |
| `advanced.keyframeSec` | integer 1–10 (default 2) |

## Replay (issue #48)

`save_replay` (host → control → app) has no fields. `replay_result` (app → control → hosts): `ok` boolean and `message` 1–300 chars, built by the app's `replay::result_line`, which cuts it to fit, without a path; the server checks and relays both fields, nothing is kept for a host page that joins later. `inventory.replay`: boolean, optional, missing is false (older apps), and the page hides its Replay section. `state.hotkeyTaken`: boolean, optional, missing is false: Replay is on and the OS refused `config.replayHotkey`; the page warns.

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
| `sentKbps` | optional, integer, 0–1 000 000 (the upload; missing while nothing measures it) |
| `sendWait` | optional, finite number, 0–1 (share of time the upload was blocked; missing while nothing measures it) |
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
| `packets` | optional, integer, 0–10 000 000: video packets received in the window (issue #29) |
| `jitterMs` | optional, finite number, 0–100 000 |
| `rttMs` | optional, finite number, 0–100 000 |
| `dropped` | optional, integer, 0–100 000 |
| `frames` | optional, integer, 0–100 000: video frames received in the window (issue #29) |
| `decodeMs` | optional, finite number, 0–10 000 |
| `bufferMs` | optional, finite number, 0–100 000 |
| `bufferTargetMs` | optional, finite number, 0–100 000 |
| `bufferMinMs` | optional, finite number, 0–100 000 |

Sent every 2 s while the viewer's WHEP plays, each over the 2 s since the last (issue #29). The App
takes it only from a socket whose last `capabilities` declared `watching`, and keeps each socket's
last one: Auto-lower counts the sockets that reported within 6 s (`app-core/src/reports.rs`). Never forwarded as is: hosts see the last minute's `freezes` and
`freezeMs` per tab in `viewers`.

The host `count` (control → host page or host app with `host: true`) always carries `upstream`
(freeze-causes spec 3.2): `null`, or when every viewer that reported froze in the last 60 s and the
host's side explains it, `{ kind: "upload", blocked }` (integer %, 25–100) or
`{ kind: "encoder", fps, target }` (`fps` one decimal, `target` the config's
fps). Readers ignore a `kind` they don't know; the app keeps it as sent.

## Host thumbnail (spec 2026-10-09-host-thumbnail 3)

| What | Limit | Who keeps it |
|---|---|---|
| `thumbnail.source` | as `config.source` | app sends the config's; server checks |
| `thumbnail.jpeg` | standard base64 (`A–Z a–z 0–9 + /`, up to two `=` at the end), 1–262 144 chars (`protocol.js` `MAX_THUMBNAIL`) | app skips a larger image (`thumbnail.rs` `MAX_BASE64`); server checks |
| `thumbnail.minimized` | `true` only, never with `jpeg` | server checks |
| Rate | one a second, from a one-image slot (a slow upload skips images, never queues them) | app |
| Relay | hosts only, while `state` is `stopped` or `error`; a host with more than 256 KiB unsent skips it (`rooms.js` `THUMBNAIL_BACKLOG`); a joining host gets the last one if under 2 s old | server |
| `visible.visible` | boolean; never forwarded as is: combined over every Host page (the App's local listener, above) | server checks |

## `capabilities` (viewer → control)

| Field | Limit |
|---|---|
| `codecs` | each in `av1`, `h265`, `h264` |
| `whepFailed` | boolean |
| `whepFailure` | optional, `codec` or `network`, only with `whepFailed: true` (the last failure's kind) |
| `name` | optional, ≤ 40 chars (`public/names.js` `MAX_NAME`); control and format characters, line and paragraph separators, other spaces and blank-looking letters turned to spaces and trimmed by the server; missing or blank becomes "Viewer"; the page sends it already cleaned and cut to 40 (blank → browser label) |
| `tab` | optional, 1–64 chars; the page sends a `crypto.randomUUID()` made once per page load; missing → `c1`, `c2`… from a per-session counter |
| `watching` | optional boolean, true while the page's WHEP connection is up; missing counts as false |

## `viewers` (control → host page, or host app with `host: true`)

One entry `{id, name, watching}` (plus optional `freezes`, integer, and `freezeMs`, integer ms: the last minute's freezes from the tab's `playback` reports; absent until one arrives) per `tab`, in order of first appearance; two sockets of one tab are
one entry. With `freezes` above 0, an entry may carry `cause` (freeze-causes spec 3.1): `{ kind: "pc", decodeMs }` (the window's worst, one decimal) or `{ kind: "network", lost }` (integer); readers ignore a `kind` they don't know. At most 20 entries (`maxViewerSockets`), names as `capabilities.name` after cleaning. Sent when the list
changes (batched over 250 ms) and to a host page or host app that joins.

## Viewer `count` (control → viewer page)

`{type: "count", watching, viewers}`: `watching` is the reader count the host gets too; `viewers`
is who says they watch (`capabilities.watching`), one `{name}` per tab as in `viewers` above (same
names, same order, at most 20), the receiving socket's own tab marked `you: true`. Nothing else of
the host's list (no id or freezes). Sent with each count tick (2 s). The two can
differ for a tick: the number comes from MediaMTX, the names from the pages (Rafael, 2026-10-21).

## Kick and ban (kick-ban spec 3)

| What | Limit | Who keeps it |
|---|---|---|
| `kick` (host page → control) | `id` 1–64 chars (a `viewers` tab); `ban` boolean; never forwarded to the app | server checks |
| `unban` (host page → control) | `id` 1–64 chars (a `bans` entry) | server checks |
| `bans` (control → host page) | at most 100 entries (`MAX_BANS`, oldest dropped); `{id, name, at}`, never the IP or browser mark; not sent to the app | server |
| `kicked` (control → host page) | `ids` the tabs removed (the kicked one first), `name`, `ban`; only after a kick that removed a socket; not sent to the app | server |
| `removed` (control → viewer) | `banned` boolean; always followed by close 4403 | server |
| ids kept per tab | at most 8 per tab (a 9th cuts the oldest), at most 256 tabs | server (`removal.js`) |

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
(their sockets share it, a reopened one too) and per socket for host pages, with a `logLimited` line
without the text. The pages hold back the same 5 over 6 s (`CHAT_PAGE_WINDOW_MS`: they count send
times, the server arrival times). An invalid `chat_send` gets no answer, from a host page either (no
`rejected`: the host page redraws its settings form on one). The app's role can't send it and never
receives chat.

`chat` (control → every viewer and host socket of the session, `chat.json`, `chat-host.json`):
`{ id, at, name, text }`, plus `host: true` (the host page's), absent when false, and on a viewer's
message `tab` (its `viewers` id) to host sockets only, never to viewers. `name` comes from the server,
never from the message: the viewer's name as in `viewers`, "Host" for the host. `id` comes from one
counter for the whole process (only increasing, continuing past the restored ones after a restart);
`at` is the server's clock in ms.

`chat_history` (control → a joining viewer or host, after `hello_ok` and `state`,
`chat_history.json`): `messages`, the last 100 (`CHAT_HISTORY`) of the session, oldest first, each a
`chat` without `type` (`tab` only to a host); `[]` when empty. Kept in memory and in the restart snapshot, so an
orderly restart of live-control keeps it.

## WHEP (`POST /<id>/direct`)

| What | Limit | Who keeps it |
|---|---|---|
| `POST /<id>/direct` body (SDP) | ≤ 65 536 bytes (UTF-8, as `readText` counts); more → 413 | server (`http.js`) |
| `POST /<id>/direct` `?token=` | one of the session's open viewer sockets that has sent `capabilities` with a `tab` (`hello_ok {token}`, 43 chars base64url, one per socket); else 403, empty body; `?preview=` skips it | server (`direct.js`) |
| `POST /<id>/direct`, `DELETE /<id>/direct/<session>` | together ≤ 120 a minute per client IP (`config.js` `directPerMinute`); more → 429, empty body | server (`http.js`) |

`<session>` is the secret at the end of MediaMTX's `Location`.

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
| 4429 | room full, or too many sockets from one IP | final |
| other (1001, 1006…) | network, Caddy reload, server going away | page reconnects with growing waits |
