# Live6ix

Live screen sharing among friends with nothing hosted: the Broadcaster runs the App on a Windows PC, gets a link, and Viewers watch in a browser, the media going straight from that PC to each of them.

Terms carried over from live6ix keep their meaning unless noted. Decisions behind them: `docs/adr/` and the wayfinder map (issue #1).

## Language

### People, apps and pages

**Broadcaster**:
A person who streams with the App. Anyone, including non-technical people, with no configuration at all.
_Avoid_: streamer, host (for the person), user (alone)

**Viewer**:
A person watching a Live through its link in a browser, with no app and no account.
_Avoid_: watcher, client

**App**:
The Broadcaster's program, `live6ix-open.exe`, which carries its FFmpeg inside itself: it captures, encodes, serves the Viewers (the video too, with its own media server) and runs the Host page's server.
_Avoid_: client, server (for the whole)

**Card**:
The App's small window: status, the Reach, the viewer link, the button that opens the Host page, the last warning.
_Avoid_: app window, host window

**Host page**:
The page where the Broadcaster configures and runs the Live, served by the App on 127.0.0.1 only and opened in the default browser by the App.
_Avoid_: control page, dashboard

**Viewer page**:
The page a Viewer opens from the link: the Name gate, the player, the Live chat. Served by the App itself, or from the Rendezvous page when the App isn't reachable.
_Avoid_: player page

**End screen**:
What the Viewer page shows in place of the player once the Live has ended or the link leads to no Live.

### Lives and streams

**Live**:
Everything one viewer link carries, from Start of the App's session to End stream. A new link is a new Live.
_Avoid_: broadcast, session (in the UI), stream (for the whole)

**Stream**:
The media on air between Start (or Resume) and Pause; Pause keeps the Live and its link.

**On air**:
What the Stream carries while it runs (Effective codec, bitrate, sound) and how a change lands: on the air, as a Reconfigure, or through a Restart. The App decides it, never the page.

**Restart**:
FFmpeg stopping and starting again inside one Live (codec, Encode on, resolution, fps or Source change, and a bitrate change on an encoder that can't Reconfigure, the CPU's); Viewers reconnect on their own.

**Reconfigure**:
Changing the bitrate inside the running FFmpeg with no Restart.

**Ceiling**:
The bitrate on the Host page's field: what the Broadcaster wants and the top Auto-lower returns to.

**Auto-lower**:
The App lowering the bitrate under the Ceiling while the Broadcaster's upload can't keep up, and raising it back when it can. With no relay, its signal is the Viewer reports: most Viewers degrading at once. One lossy Viewer is that Viewer's network and doesn't count. On by default.
_Avoid_: adaptive bitrate. Differs from live6ix, where the signal was the relay's blocked writes.

**End stream**:
Ending the Live and quitting the App, so Viewers see the End screen rather than a drop.

### Capture and sound

**Inventory**: what the App reports it can capture and encode (monitors, windows, apps with sound, Approved encoders, microphones, process loopback, Replay), for the Host page's choices.

**Source**: what is captured: a monitor or a window. (Game Sources come after v1.)

**Box**: the 16:9 frame (2560×1440, 1920×1080 or 1280×720) a resolution names.

**Repeat**: a copy of the last picture sent while the Source shows no change, so frame rate and audio keep flowing.

**Exclusion**: an app whose sound stays out of the Stream (`Discord.exe` covers all of Discord's builds), only while the Source is a monitor.

**App sound**: the sound of the app that owns a window Source, the only sound it carries besides the microphone.

**Replay**, **Transmit**, **Replay buffer**, **Stretch**, **Clip**, **Overlap**: as in live6ix. The last minutes of what the App encodes, kept in memory and saved as an MP4 on the Broadcaster's PC.

### Codecs

**Auto**, **Effective codec**, **Approved encoder**, **Declared codecs**, **Audience**, **Codec advice**, **Bitrate from table**: as in live6ix. Auto picks AV1, then H.265, then H.264 from what the encoders of the side in use (**Encode on**) passed and what every Viewer's browser declares. A Bitrate from table follows the Effective codec whatever the choice was.

**Encode on**:
The Broadcaster's choice of GPU (the default) or CPU for the encode; capture and scaling stay on the GPU. The side in use is the chosen one when it has an Approved encoder, else the other. On the CPU the Stream is H.264, made by OpenH264, which can't Reconfigure, so there is no Auto-lower; the codec chosen before is kept for the GPU. Changing it on air is a Restart.
_Avoid_: hardware/software toggle, CPU mode

### Reach

**Reach**:
Who can get to this Live from where, as the Card and the Host page say it in plain words: "Friends anywhere can watch", "Friends anywhere can try; some networks may not connect", or "Only people on this Wi-Fi can watch".
_Avoid_: NAT type, connectivity (in the UI)

**Link secret**:
The 128-bit (130 in practice) random part of every viewer link, new for each Live. Without it the App answers nothing.
_Avoid_: token, password

**Path**:
How a Viewer's browser reaches the App. The App tries them in this order:
- the **Mapped** path: a port mapping on a public IPv4 through UPnP, NAT-PMP or PCP;
- the **IPv6** path: a global IPv6 address with an inbound pinhole;
- the **Punched** path: STUN hole punching through the Rendezvous.
_Avoid_: transport (there is only one), mode

**Rendezvous**:
What the Punched path uses when the App isn't reachable: the static Viewer page published from this repo on GitHub Pages, plus encrypted offers and answers over several public Nostr relays. It carries no media.
_Avoid_: signaling server, relay (for this)

**Link secret**:
The unguessable 128-bit value in the viewer link (path part for the App's own server, fragment for the Rendezvous) without which the App answers nothing.
_Avoid_: token, invite, password

### The room

**Room**, **Presence log**, **Chime**, **Kick**, **Freeze cause**, **Live chat**: as in live6ix, with no Group.

**Name gate**: the Viewer page's first screen, where a Viewer types a name. There is no login.

**Ban**: a Kick that keeps the person out for the rest of the Live, matched by IP or Browser mark only. Easy to dodge, accepted for v1.

**Browser mark**: the id a Viewer page keeps in the browser so a Ban survives a name change or reload.

### Releases

**Release zip**: what a GitHub release ships: the App and no other file; the App carries its licenses and notices. Unsigned.

**Update manifest**: the Ed25519-signed file, an asset of each release, that names the version and the zip's SHA-256; the App updates only from a manifest that verifies against its embedded key.

### Not used here

Invite, Admin page, Server mode, Direct mode, Transport, Party, Party request, Group, Call, Call group, Announce, Discord name, Guest (every Viewer types a name), Grace on a VPS: live6ix terms for things Live6ix doesn't have.
