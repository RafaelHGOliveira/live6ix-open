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
| App → host, also | `link` (`link.json`): the link to send, the internet Path's when one holds, else the LAN's; and `reach` (`reach*.json`), who can watch with its links. Both are kept for a page that joins later. The Host page's link field and Copy follow `reach` only: empty while the checks run (`reach-checking.json`, issue #63) |

## The App's network listener (issue #27)

The App serves the Viewers itself: `app-core/src/network.rs`, on every IPv4 interface, port 8190 (taken: any free one).

| What | How |
|---|---|
| Link | `http://<LAN address>:<port>/<secret>`. The Link secret is 26 chars of `[a-z2-7]` (130 bits from the OS's CSPRNG), new for each Live, compared in constant time |
| Routes | `GET /<secret>` the Viewer page (its `/static/` references rewritten to `/<secret>/static/`), `GET /<secret>/static/<file>`, `POST /<secret>/direct` and `DELETE /<secret>/direct/<session>` (WHEP), `GET /api/ws/<secret>` (the Viewer socket). Anything else, a wrong or missing secret, or another method: 404 with an empty body. The page, as the Host page, carries a Content-Security-Policy (`local::policy`): its own files and socket only, nothing inline. The Rendezvous page's is a `<meta>` naming its relays (`scripts/build-rendezvous.mjs`) |
| WHEP | the offer (≤ 65 536 bytes, more → 413) goes to the App's media hub (`app-core/src/media/`, str0m in RTP mode, one UDP port for every Path, 8189 first); a 201 comes back with `Location: /<secret>/direct/<session>` (the session 26 chars of `[a-z2-7]`), with an empty body for any other status: 404 while nothing is on air, 400 for an offer it can't take or that lacks the codec on air (the page tells Auto's Audience), 503 past 60 peers. `?token=` must be an open Viewer socket's (`hello_ok.token`) that has passed the Name gate (sent `capabilities`) and isn't being removed, else 403 with an empty body (the page tries again); a 201 for a socket kicked meanwhile is cut and answered 403 (issue #28). A tab's sessions end 20 s after its last Viewer socket (`room::ALONE`), unless a socket of the same tab passes the Name gate meanwhile (a reconnection) |
| Connections | 640 at once, IPv4 and IPv6 together, 160 from one IPv4 address or one IPv6 /64 (`network::CONNECTIONS`, `CONNECTIONS_PER_IP`; 15 Viewers behind one address open about 105): one more is closed unanswered. A request whole, body included, within 15 s of the connection's start or of the last answer, and an answer read at least a little every 15 s (`network::REQUEST_WAIT`), else the connection closes. Neither applies once it is the Viewer socket (`app-core/src/door.rs`) |
| Signaling | `POST /<secret>/direct`, `DELETE /<secret>/direct/<session>` and `GET /api/ws/<secret>` together: 120 a minute per client IP (`room::SIGNALING`, live6ix's `directPerMinute`); more → 429 with an empty body |
| `hello` | the first message, within 5 s, `role: "viewer"`, `browser` (the Browser mark) optional, 1–64 chars (longer: none); anything else closes with 4400. A ban matching the IP or the mark: `removed {banned: true}`, close 4403. The Live already holding 15 Viewers (`room::MAX_VIEWERS`, live6ix's `maxViewers`): close 4429, which the Viewer page says in plain words ("This live is full: 15 viewers at most."), unless a Viewer with the same mark, on the socket or the data channel, doesn't answer a ping within 3 s (`room::PROBE`): the page changed network and takes its place. Else `hello_ok` with `token` (43 chars base64url, one per socket, for WHEP), the Viewer `state`, `chat_history` (as to a viewer, below), the Viewer `count` |
| Life | the App pings every Viewer socket each 20 s, which a browser answers by itself; one with nothing read from it for 50 s is dropped and leaves the room (`network::PING`, `SILENT`). One that sends more than 100 messages in 10 s (`room::MESSAGES`), or has 256 of the App's waiting (`QUEUE`), closes with 1013, on the data channel too: the page comes back by itself and gets the `state` and the chat again |
| viewer → App | `capabilities` (below): the Name gate passed; every socket's last one is the room (`Command::Room`): Auto's Audience is what all of them declare (none: nothing restricts), and the host gets `count` and `viewers` from it. The socket's tab is its first `capabilities`' (a later one can't move it). `playback` while it declares `watching` (below). `chat_send` (Live chat, below). Anything else is ignored, and everything from a socket being removed |
| App → viewer | `state` (`state-viewer.json`): `streaming` with `codec`, `restarting` while it starts or Restarts, `waiting` otherwise (stopped, Replay only, error); sent when it changes. `count` (Viewer `count`, below) when the room changes. `chat` (below). `removed` then close 4403 on a Kick or Ban. At End stream, `ended` with `reason: "app_closed"`, then close 1000 |
| host → App, room | `kick`, `unban` and `chat_send` from a Host page (local listener) go straight to the room (`app-core/src/room/`), never to the session; `chat`, `bans` and `kicked` come from it to every Host page. A Host page that joins gets `bans` (`[]` without any) and `chat_history` after the kept messages |

## The Punched path (issue #33)

When no earlier Path holds, the link leads to the Rendezvous page (the Viewer page built static by `scripts/build-rendezvous.mjs`, on this repo's GitHub Pages) and the page signals to the App over public Nostr relays: `app-core/src/reach/punched.rs` and `server/public/rendezvous.js`. The room then rides a data channel to the App's own peer (`app-core/src/channel.rs`).

| What | How |
|---|---|
| Link | `<Rendezvous page>#<secret>.<room key>` (`reach-punched.json`): the Link secret as on the other Paths, the room key 44 chars of base64url: the public half of the App's secp256k1 keypair for the Live, compressed (33 bytes, the first `02`). The private half never leaves the App. The page takes both out of the address bar at once and keeps them only in the tab (`sessionStorage`). The links up to version 2 had 43 chars, a key that opened every Viewer's offer to any link holder: the page joins nothing with one and says to update the App |
| Relays | `server/public/rendezvous.json`'s list (the App's and the published page's), all at once; `config.json`'s `relays` and `rendezvous` override the App's, `--relays` the build's. The Path holds while at least one relay took the App's subscription (EOSE), after one STUN server answered. The App pings each every 30 s and connects again after 75 s with nothing read (`punched::BEAT`) |
| Events | kind 25050 (ephemeral: relays keep nothing), each signed (BIP-340) by an ephemeral key, new for each App run and each page. An offer carries the tag `["x", <room tag>]` (hex SHA-256 of `live6ix rendezvous tag:` and the key), an answer `["p", <the page's key>]`. The content is the payload sealed with AES-256-GCM: base64url of a fresh 12-byte nonce, the ciphertext and the tag (`rendezvous-sealed.json`) |
| Sealing key | one for each page, both ways: SHA-256 of `live6ix rendezvous seal:`, the x of the point the page's ephemeral key (its events' `pubkey`) and the room's agree on (secp256k1 ECDH), the page's x-only public key and the room's. Only the App and that page can compute it, so another Viewer with the same link can't read an offer, whose SDP has its Viewer's IP address, nor answer it in the App's place |
| Payload | offer `{v: 3, type: "offer", id, secret, data?}`: `data` the connection's one SDP offer, a data channel and a `recvonly` audio and video m-line (issue #76; version 1 had a second, media offer with a WHEP token). Answer `{v: 3, type: "answer", id, data?}`. Another `v`: the answer carries only the App's `v`, and the page says "This live runs another version of Live6ix" |
| Size | an event's content ≤ 131 072 chars (`punched::MAX_CONTENT`), longer dropped unopened; an SDP ≤ 65 536 bytes, as WHEP's |
| Offers | 120 new offers a minute from every Viewer together (`punched::OFFERS`: the relays hide the addresses); an `id` ≤ 64 chars, answered at most once and its answer sent again when the page resends it under the same event key, at most once every 2 s (`punched::ANSWER_AGAIN`; kept 2 minutes, 256 at most). Another event key's offer with the same `id` gets nothing. One that doesn't open under its page's sealing key (a copy taken off a relay and sent under another event key, too) or names another Link secret gets no reply and reaches neither the peer nor WHEP |
| Resend | the page seals and sends its offer again every 3 s (`RESEND_MS`) until the answer comes, for 15 s |
| Peer | the media hub's UDP port (8189, taken: any free one), the same as the other Paths': a host candidate on each LAN address, the server-reflexive one from the STUN servers (asked every 25 s) and the Path's public address; at most 30 peers at once (`media::MAX_PUNCHED`) of the hub's 60 (`media::MAX_PEERS`), so the other Paths always have 30; one offer more takes the place of the oldest that hasn't connected, and gets the empty answer when all have. No IPv6 candidate when the hub has no IPv6 socket on that port. The page's mDNS candidates are dropped. The media flows to the peer, from a keyframe, once its Viewer is in the room past the Name gate (no WHEP token), and stops with a Kick, a Ban or the End. A Restart (a new codec too) goes on in the same peer: the payload type follows the codec on air and the RTP timestamps go on from where they were |
| Data channel | one label `room`, text messages only: the Viewer socket's, unchanged, under its limits (`hello` within 5 s of the channel opening, 15 Viewers in the one room). The App's ping, only when the same browser asks to come in and the Live is full (`hello`, above), is a binary message of one zero byte: the page drops it and the browser acknowledges it. A peer that is gone leaves the room when its ICE gives up, some 25 s later. Where the socket would close with a code, the channel gets `close` (`close.json`) with that code after the final message (`removed`, `ended`), then closes; a peer not open within 30 s goes |

## `inventory` (app → control)

| Field | Limit | Who keeps it |
|---|---|---|
| `monitors` | ≤ 16 | app takes the first 16; server checks |
| `windows` | ≤ 500 | app takes the first 500; server checks |
| `windows[].title` | ≤ 200 chars, control chars turned to spaces | app (`inventory.rs` `clean_title`) |
| `apps` | ≤ 200 | app truncates to 200; server checks |
| `encoders[]` | `codec` in `av1`, `h265`, `h264`; `encoder` ≤ 32 chars | server checks |
| `encoders[].reconfigures` | optional boolean, missing is `false` (an older app): the bitrate changes inside the running FFmpeg (live-bitrate spec section 6) | app sets it; server checks (ticket 08) |
| `encoders[].cpu` | optional boolean, missing is `false`: this encoder runs on the CPU (issue #135). The App says it, so neither the page nor the core guesses from a name | app sets it |
| `encodeOn` | optional boolean, missing is `false`: the App takes `config.encodeOn`, so the page shows its field. This App always sends `true` | app sets it |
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
| `codec` | `auto`, `av1`, `h265`, `h264`: the Broadcaster's choice, kept while the side in use can't make it (`encodeOn`) |
| `encodeOn` | `gpu` or `cpu`, optional; missing is `gpu` (an older saved file), and `gpu` isn't written (issue #135); anything else is `rejected`. The side in use is the chosen one when it has an approved encoder, else the other; a `codec` it can't make resolves as Auto does (`encode-on-cases.json`, read by the page's and the core's tests). A change on air is a Restart |
| `resolution` | 1440, 1080, 720 |
| `fps` | 120, 90, 60, 30 (120 and 90 experimental, 2026-10-11; an older app reconciles them to 60) |
| `bitrateKbps` | integer, 1000–16000 (`public/bitrate.js` `MIN_KBPS`/`MAX_KBPS`) |
| `bitrateFromTable` | boolean, optional; missing is `false` (typed). `true` makes the bitrate follow the table of the codec on air, what Auto (spec 2026-10-08-auto-codec-by-audience 3) or `encodeOn` resolved to |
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
`freezeMs` per tab in `viewers`, with the Freeze cause (`app-core/src/causes.rs`, issue #28).

The host `count` (control → host page or host app with `host: true`) carries `upstream`
(freeze-causes spec 3.2): absent or `null`, or when every tab's last report (within 6 s) froze and the
host's side explains it, `{ kind: "upload", blocked }` (integer %, 25–100) or
`{ kind: "encoder", fps, target }` (`fps` one decimal, `target` the config's
fps), judged on the transmitter's samples since the oldest of those reports began, under what is on
air now. Readers ignore a `kind` they don't know. The App names it itself (`causes.rs`, issue #28);
with no relay, live6ix's `server` kind (the relay's discards) is never sent.

In the same `count`, `bestCommon` is one of the codecs of the side in use (Encode on, issue #135), while
`blocked` lists both sides': the page predicts a change of side with it.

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
| `whepFailure` | optional, `codec`, `network` or `path`, only with `whepFailed: true` (the last failure's kind; `path`: a WHEP request that never got an answer for a reason other than the codec, which the host's advice lists with `network` but which never makes the Viewer `unreachable`) |
| `name` | optional, ≤ 40 chars (`public/names.js` `MAX_NAME`); control and format characters, line and paragraph separators, other spaces and blank-looking letters turned to spaces and trimmed by the server (`name-cases.json`, read by the tests of `public/names.js` and of the App's `clean_name`); missing or blank becomes "Viewer"; the page sends it already cleaned and cut to 40 (blank → browser label) |
| `tab` | optional, 1–64 chars; the page sends a `crypto.randomUUID()` made once per page load; missing → `c1`, `c2`… from a per-session counter |
| `watching` | optional boolean, true while the page's WHEP connection is up; missing counts as false |

## `viewers` (control → host page, or host app with `host: true`)

One entry `{id, name, watching, state}` (`state`, issue #34: `"watching"` while a socket of the tab plays; else `"unreachable"` when a socket's last `capabilities` says `whepFailed` with `whepFailure: "network"`, which the Viewer page sends when its connection reaches `failed` or isn't `connected` 15 s after the WHEP answer, and which the Host page shows as "couldn't connect directly"; else `"connecting"`) (plus optional `freezes`, integer, and `freezeMs`, integer ms: the last minute's freezes from the tab's `playback` reports; absent until one with `freezes` arrives) per `tab`, in order of first appearance; two sockets of one tab are
one entry. With `freezes` above 0, an entry may carry `cause` (freeze-causes spec 3.1), judged only on the minute's reports under what is on air now (the config and the codec): `{ kind: "pc", decodeMs }` (the window's worst, one decimal, rounded above one frame's time `1000 / config.fps`, and frames dropped) or else `{ kind: "network", lost }` (integer, above 0); readers ignore a `kind` they don't know. At most 20 entries (`maxViewerSockets`), names as `capabilities.name` after cleaning. Sent when the list
changes (batched over 250 ms) and to a host page or host app that joins.

## Viewer `count` (control → viewer page)

`{type: "count", watching, viewers}`: `watching` is the reader count the host gets too; `viewers`
is who says they watch (`capabilities.watching`), one `{name}` per tab as in `viewers` above (same
names, same order, at most 20), the receiving socket's own tab marked `you: true`. Nothing else of
the host's list (no id or freezes). Sent with each count tick (2 s). The two can
differ for a tick: the number comes from the room's sockets, the names from the pages (Rafael, 2026-10-21).

## Kick and ban (kick-ban spec 3)

The App runs them itself (`app-core/src/room/`, issue #28). A Kick takes every socket of the
tab out now (`removed`, close 4403, its WHEP sessions cut in the media hub, its token dead), and a reload
brings the Viewer back. A Ban does the same and keeps out, for the rest of the Live, any new socket
from the same IP or with the same Browser mark; it also takes the same Browser mark's other open tabs,
while a socket already in that shares only the IP stays (a home network shares one). **A Ban is easy
to dodge:** another network (mobile data instead of the Wi-Fi) together with another browser or a
private window gets past it. Accepted for v1; the Host page's room card says so.

| What | Limit | Who keeps it |
|---|---|---|
| `kick` (host page → App) | `id` 1–64 chars (a `viewers` tab); `ban` boolean; anything else ignored. A tab with neither a socket nor a WHEP session left does nothing | `room/` |
| `unban` (host page → App) | `id` 1–64 chars (a `bans` entry); an unknown one does nothing | `room/` |
| `bans` (App → host page) | at most 100 entries (`room::MAX_BANS`, oldest dropped); `{id, name, at}`, never the IP or browser mark | `room/` |
| `kicked` (App → host page) | `ids` the tabs removed (the kicked one first), `name`, `ban`; only after a kick that removed a socket or a WHEP session | `room/` |
| `removed` (App → viewer) | `banned` boolean; always followed by close 4403 | `room/` |
| WHEP sessions kept per tab | at most 2 per tab (a 3rd cuts the oldest), so 15 Viewers hold 30 of the hub's 60 peers at most; at most 256 tabs (one more cuts the least recent one's) | `room/` |

## `rejected` (control → host)

`{ "type": "rejected", "message": "<why>" }` (`rejected.json`) answers a host message the server
refused (invalid config, wrong type for the role, invalid JSON). The message is for people and
the page shows it; nothing reaches the app. The one exception is an invalid `chat_send`: it gets no
answer, since the page redraws its settings form on a `rejected`.

## Live chat (spec 2026-10-14-live-chat)

The App holds the chat itself, in memory for the Live (`app-core/src/room/`, issue #28), and keeps
the limits below, the Viewers' and the Host pages'. The Host page's name is "Host" (no login). Nothing of it is written to disk.

`chat_send` (viewer or host page → control, `chat_send.json`): `text`, 1 to 300 UTF-16 code units
(`MAX_CHAT`, `public/chat.js`). The server cleans it (`cleanChat`: line breaks, control and format
characters and odd spaces become spaces, then trim; the zero-width joiners and tag characters of
emoji sequences stay) and drops it when blank, from a viewer that hasn't sent `capabilities` yet,
from a socket being closed, or past 5 per 5 s (`CHAT_BURST`, `CHAT_WINDOW_MS`) per IP for viewers
(their sockets share it, a reopened one too) and per socket for host pages, without a word. The pages hold back the same 5 over 6 s (`CHAT_PAGE_WINDOW_MS`: they count send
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
`chat` without `type` (`tab` only to a host); `[]` when empty. In the App it is kept in memory only:
it ends with the Live.

## WHEP (`POST /<id>/direct`)

| What | Limit | Who keeps it |
|---|---|---|
| `POST /<id>/direct` body (SDP) | ≤ 65 536 bytes (UTF-8, as `readText` counts); more → 413 | server (`http.js`) |
| `POST /<id>/direct` `?token=` | one of the session's open viewer sockets that has sent `capabilities` with a `tab` (`hello_ok {token}`, 43 chars base64url, one per socket); else 403, empty body; `?preview=` skips it | server (`direct.js`) |
| `POST /<id>/direct`, `DELETE /<id>/direct/<session>` | together ≤ 120 a minute per client IP (`config.js` `directPerMinute`); more → 429, empty body | server (`http.js`) |

`<session>` is the id at the end of the App's `Location`.

## Connections

| What | Limit | `config.js` |
|---|---|---|
| Viewer sockets per session | 20 | `maxViewerSockets` |
| Viewer sockets per session from one IP | 5 | `maxViewerSocketsPerIp` |
| Sockets without `hello` yet, all sessions | 50; more get HTTP 503 at the upgrade | `maxPendingSockets` |
| WHEP viewers per session (preview not counted) | 15 | `maxViewers` |

In the App (issue #28) one limit replaces these: 15 Viewer sockets per Live past `hello`
(`room::MAX_VIEWERS`), the 16th closed with 4429; WHEP needs one of their tokens.

## Close codes

| Code | Meaning | Page |
|---|---|---|
| 1000 | session ended (after `ended`) | final |
| 4400 | no or invalid `hello` (e.g. host key over 128 chars) | host page falls back to viewer; viewer: final |
| 4401 | wrong token or key | host page falls back to viewer |
| 4403 | removed by the host (after `removed`): kicked or banned | viewer: final, no reconnect |
| 4404 | no such session | final |
| 4429 | room full (in the App: the Live holds 15 Viewers), or too many sockets from one IP | final: "This live is full: 15 viewers at most." |
| other (1001, 1006…) | network, Caddy reload, server going away | page reconnects with growing waits |
