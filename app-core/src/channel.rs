//! The Punched path's peer (issues #33 and #76): each Viewer's one WebRTC connection to the App
//! carries a data channel and the media together, from the media hub's UDP port (`media`). The
//! Viewer's offer comes over the Rendezvous (`reach::Asked`) with a data channel and a video and
//! an audio m-line; the hub answers it with a peer whose candidates are the host ones, the
//! server-reflexive one from the same public STUN servers as the Reach checks and the Path's
//! public address. **[NAT assumption]**
//!
//! The channel carries the Viewer socket's JSON messages unchanged, one per data-channel message,
//! and joins the same room as the socket's Viewers (`room::Room`): one room, one 15-Viewer limit,
//! one chat, one Presence log, the same bans. Where the socket closes with a code, the channel gets
//! the matching final message first (`removed` on Kick or Ban, `ended` at End stream), then `close`
//! with that code (close.json), then the peer goes. A Ban by IP matches the address the channel's
//! ICE selected.
//!
//! The media goes to the same peer once its Viewer is in the room past the Name gate, which is what
//! the socket's WHEP token used to prove: no token, no second ICE connection. A Kick or a Ban
//! closes the peer, media and all.
use crate::media::{CONNECT_WAIT, Handle};
use crate::reach::{Answer, Asked};
use crate::room::{self, Out, Refused, Room, Seat};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};
use str0m::channel::ChannelId;
use str0m::{Event, IceConnectionState, Rtc};
use tokio::sync::mpsc;

/// How long the final messages have to leave before the peer goes.
const CLOSE_WAIT: Duration = Duration::from_secs(1);

/// Messages kept of a Viewer that speaks before the room answered its `hello`: the page waits for its
/// `hello_ok`. More closes it with `BUSY`.
const EARLY: usize = 8;

/// What a peer's data channel does in the room: from `ChannelOpen` to the `close` message.
pub struct Link {
    /// Its key in the messages to it (`outs`).
    key: u64,
    born: Instant,
    channel: Option<ChannelId>,
    opened: Option<Instant>,
    place: Place,
    /// Pinged by the room: the next datagram from the peer is the answer.
    pinged: bool,
    /// After its final message: when it goes.
    closing: Option<Instant>,
}

/// Where a link's Viewer stands with the room.
enum Place {
    /// No `hello` yet.
    Outside,
    /// Its `hello` is with the room, which may take seconds to answer (`Room::join`); what it says meanwhile.
    Joining(Vec<String>),
    /// In: it leaves with the peer.
    In(Seat),
}

/// What a link hears through the hub's loop, from the task that waits on the room for it.
pub(crate) enum Heard {
    /// The answer to its `hello`.
    Joined(Result<Seat, Refused>),
    Room(Out),
    /// The room's queue for it ended.
    Behind,
}

impl Link {
    pub fn new(key: u64) -> Link {
        Link { key, born: Instant::now(), channel: None, opened: None, place: Place::Outside, pinged: false, closing: None }
    }

    pub fn key(&self) -> u64 {
        self.key
    }

    /// Whether its Viewer is in the room past the Name gate (`Seat::admitted`): the media may flow.
    pub fn admitted(&self) -> bool {
        matches!(&self.place, Place::In(seat) if seat.admitted())
    }

    /// A datagram came from the peer.
    pub fn alive(&mut self) {
        if std::mem::take(&mut self.pinged)
            && let Place::In(seat) = &self.place
        {
            seat.alive();
        }
    }

    fn send(&mut self, rtc: &mut Rtc, text: &str) {
        if let Some(mut channel) = self.channel.and_then(|id| rtc.channel(id)) {
            let _ = channel.write(false, text.as_bytes());
        }
    }

    /// The final `close` with the socket's code, then the peer goes.
    fn close(&mut self, rtc: &mut Rtc, code: u16) {
        if self.closing.is_none() {
            self.send(rtc, &serde_json::json!({ "type": "close", "code": code }).to_string());
            self.closing = Some(Instant::now() + CLOSE_WAIT);
        }
    }

    fn take(&mut self, rtc: &mut Rtc, remote: Option<SocketAddr>, room: &Room, outs: &mpsc::UnboundedSender<(u64, Heard)>, text: &str) {
        if self.closing.is_some() {
            return;
        }
        match &mut self.place {
            Place::Outside => {}
            Place::Joining(early) if early.len() < EARLY => return early.push(text.to_string()),
            Place::In(seat) if seat.take(text) => return,
            Place::Joining(_) | Place::In(_) => return self.close(rtc, room::BUSY),
        }
        let Some(browser) = room::viewer_hello(text) else { return self.close(rtc, room::NO_HELLO) };
        self.place = Place::Joining(Vec::new());
        let (tx, mut rx) = mpsc::channel(room::QUEUE);
        let ip = remote.map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |r| r.ip());
        let (key, outs, room) = (self.key, outs.clone(), room.clone());
        // Apart from the hub's loop, which has every other Viewer to serve. A peer that went meanwhile takes
        // no seat: nobody hears `Joined`, and the seat in it is dropped.
        tokio::spawn(async move {
            let joined = room.join(tx, ip, browser).await;
            if outs.send((key, Heard::Joined(joined))).is_err() {
                return;
            }
            while let Some(out) = rx.recv().await {
                if outs.send((key, Heard::Room(out))).is_err() {
                    return;
                }
            }
            let _ = outs.send((key, Heard::Behind));
        });
    }

    /// The room's answer, then what it sends: as the socket sends it, the closes as final messages.
    pub(crate) fn hear(&mut self, rtc: &mut Rtc, heard: Heard) {
        if self.closing.is_some() {
            return;
        }
        match heard {
            Heard::Joined(Ok(seat)) => {
                let taken = match &self.place {
                    Place::Joining(early) => early.iter().all(|text| seat.take(text)),
                    _ => true,
                };
                self.place = Place::In(seat);
                if !taken {
                    self.close(rtc, room::BUSY);
                }
            }
            Heard::Joined(Err(Refused::Banned)) => self.out(rtc, Out::Removed(true)),
            Heard::Joined(Err(Refused::Full)) => self.close(rtc, room::FULL),
            Heard::Room(out) => self.out(rtc, out),
            Heard::Behind => self.close(rtc, room::BUSY),
        }
    }

    fn out(&mut self, rtc: &mut Rtc, out: Out) {
        match out {
            Out::Text(text) => self.send(rtc, &text),
            // One byte that is no message: the page drops it (rendezvous.js `channelControl` reads JSON
            // only), and its browser acknowledges it. str0m sends nothing for an empty one.
            Out::Ping => {
                self.pinged = true;
                if let Some(mut channel) = self.channel.and_then(|id| rtc.channel(id)) {
                    let _ = channel.write(true, &[0]);
                }
            }
            Out::Removed(banned) => {
                self.send(rtc, &serde_json::json!({ "type": "removed", "banned": banned }).to_string());
                self.close(rtc, room::REMOVED);
            }
            Out::End => {
                self.send(rtc, r#"{"type":"ended","reason":"app_closed"}"#);
                self.close(rtc, 1000);
            }
        }
    }

    /// An event of the peer that isn't the media's.
    pub(crate) fn event(&mut self, rtc: &mut Rtc, event: Event, remote: Option<SocketAddr>, room: &Room, outs: &mpsc::UnboundedSender<(u64, Heard)>) {
        match event {
            Event::ChannelOpen(id, _) if self.channel.is_none() => {
                self.channel = Some(id);
                self.opened = Some(Instant::now());
            }
            Event::ChannelData(data) if Some(data.id) == self.channel && !data.binary => {
                if let Ok(text) = std::str::from_utf8(&data.data) {
                    let text = text.to_string();
                    self.take(rtc, remote, room, outs, &text);
                }
            }
            Event::ChannelClose(id) if Some(id) == self.channel => rtc.disconnect(),
            Event::IceConnectionStateChange(IceConnectionState::Disconnected) => rtc.disconnect(),
            _ => {}
        }
    }

    /// Whether the peer should go now: dead, done closing, never connected, or silent past its `hello`.
    pub fn over(&mut self, rtc: &mut Rtc, now: Instant) -> bool {
        if self.closing.is_some_and(|at| now >= at) {
            rtc.disconnect();
        }
        if self.opened.is_none() && now.duration_since(self.born) > CONNECT_WAIT {
            rtc.disconnect();
        }
        if matches!(self.place, Place::Outside) && self.opened.is_some_and(|at| now.duration_since(at) > room::HELLO_WAIT) {
            self.close(rtc, room::NO_HELLO);
        }
        !rtc.is_alive()
    }

    /// When `over` next has something to check: the end of its closing, else its `hello`'s deadline
    /// while its channel is open and it hasn't said it, else the connection's while it isn't open.
    /// None once it did: only str0m's own timers wake it then. A deadline `over` already acted
    /// on is never given again, so the loop doesn't spin on one in the past.
    pub fn deadline(&self) -> Option<Instant> {
        match (self.closing, self.opened, &self.place) {
            (Some(at), _, _) => Some(at),
            (None, _, Place::Joining(_) | Place::In(_)) => None,
            (None, Some(opened), Place::Outside) => Some(opened + room::HELLO_WAIT),
            (None, None, Place::Outside) => Some(self.born + CONNECT_WAIT),
        }
    }
}

/// Answers each of the Punched path's offers (`reach::Settings::offers`) from the media hub: the
/// Viewer's one offer, data channel and media, gets the peer's answer. Ends with `offers`.
pub async fn serve(media: Handle, mut offers: mpsc::UnboundedReceiver<Asked>) {
    while let Some(Asked { offer, reply }) = offers.recv().await {
        let media = media.clone();
        tokio::spawn(async move {
            let data = match offer.data {
                Some(sdp) => media.punch(sdp).await,
                None => None,
            };
            let _ = reply.send(Answer { data });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::Command;
    use crate::media::tests::{Client, Ffmpeg, Offer as ViewerOffer, Wants, WAIT, delta_frame, key_frame, pts};
    use crate::media::{Ingest, MAX_PEERS, MAX_PUNCHED, Media, Settings};
    use crate::network::Network;
    use crate::protocol::Codec;
    use crate::reach::stand_ins;
    use crate::reports::Report;
    use futures_util::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use tokio_tungstenite::tungstenite;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{}/../docs/protocol/{name}.json", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    /// A test Viewer on the Punched path: its own str0m peer on loopback, which sends one offer over
    /// the Rendezvous, a data channel and the media in it, and then speaks the Viewer socket's
    /// messages over the channel.
    async fn join(relay: &str, link: &str) -> (Client, String) {
        let (secret, key) = fragment(link);
        let offer = ViewerOffer::new(Wants::both()).await;
        let payload = json!({ "v": crate::reach::punched::VERSION, "type": "offer", "id": crate::local::base32(16), "secret": secret, "data": offer.sdp });
        let answer = crate::reach::punched::ask(&[relay.to_string()], &key, payload, Duration::from_millis(500), WAIT).await.expect("the App answered");
        let sdp = answer["data"].as_str().expect("an answer to the one offer").to_string();
        (offer.answered(&sdp), sdp)
    }

    /// The Link secret and the room key, out of a Punched link's fragment.
    fn fragment(link: &str) -> (String, crate::reach::RoomKey) {
        let (_, fragment) = link.split_once('#').unwrap();
        let (secret, key) = fragment.split_once('.').unwrap();
        (secret.to_string(), crate::reach::RoomKey::from_text(key).unwrap())
    }

    type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

    async fn socket_next(ws: &mut Ws, want: impl Fn(&Value) -> bool) -> Value {
        loop {
            match tokio::time::timeout(WAIT, ws.next()).await.expect("a message in time") {
                Some(Ok(tungstenite::Message::Text(t))) => {
                    let m: Value = serde_json::from_str(&t).unwrap();
                    if want(&m) {
                        return m;
                    }
                }
                Some(Ok(_)) => {}
                other => panic!("the socket ended: {other:?}"),
            }
        }
    }

    /// Everything on loopback: the network listener (its room), the media hub with the Punched
    /// path's peers, a local relay and the Reach module on stand-ins that leave only the Punched
    /// path; its link.
    struct Live {
        network: Network,
        room: Room,
        commands: mpsc::UnboundedReceiver<Command>,
        relay: stand_ins::FakeRelay,
        link: String,
        ffmpeg: crate::transmitter::Publish,
        media: Media,
        _reach: crate::reach::Reach,
    }

    async fn live() -> Live {
        live_with(room::Limits::default()).await
    }

    /// `live`, with the room's waits.
    async fn live_with(waits: room::Limits) -> Live {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let (commands_tx, commands) = mpsc::unbounded_channel();
        let room = Room::limited(mpsc::unbounded_channel().1, commands_tx.clone(), waits);
        let network = Network::start(0, room.clone()).await.unwrap();
        let ingest = Ingest::bind().unwrap();
        let ffmpeg = ingest.ports();
        let media = Media::start(Settings::loopback(), ingest, Some(room.clone()), commands_tx).unwrap();
        room.set_media(media.handle());
        let (offers, asked) = mpsc::unbounded_channel();
        tokio::spawn(serve(media.handle(), asked));
        let relay = stand_ins::relay().await;
        let router = stand_ins::router(Ipv4Addr::new(100, 72, 1, 9), stand_ins::Speaks::default()).await;
        let stun = vec![stand_ins::stun(std::net::SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 7), 40000)).await];
        let settings = crate::reach::Settings {
            stun,
            ssdp: router.ssdp,
            gateway: Some(router.gateway),
            router: |_| None,
            pcp6: "[::1]:9".parse().unwrap(),
            ipv6: || None,
            wait: Duration::from_millis(1500),
            every: Duration::from_secs(60),
            lease: crate::reach::LEASE,
            recheck: crate::reach::RECHECK,
            retry: crate::reach::RETRY,
            lan: || Ipv4Addr::LOCALHOST,
            relays: vec![relay.url.clone()],
            rendezvous: "http://127.0.0.1:9/rendezvous/".into(),
            offers: Some(offers),
        };
        let ports = crate::reach::Ports { network: network.port(), udp: media.port(), ipv6: false };
        let reach = crate::reach::Reach::start(ports, network.secret().into(), settings);
        let mut state = reach.state();
        let state = tokio::time::timeout(WAIT, state.wait_for(|s| s.checks.is_some())).await.unwrap().unwrap().clone();
        assert_eq!(state.text, "Friends anywhere can try; some networks may not connect");
        let link = state.link().unwrap().to_string();
        assert!(link.starts_with(&format!("http://127.0.0.1:9/rendezvous/#{}.", network.secret())), "{link}");
        Live { network, room, commands, relay, link, ffmpeg, media, _reach: reach }
    }

    impl Live {
        async fn command(&mut self, want: impl Fn(&Command) -> bool) -> Command {
            loop {
                let c = tokio::time::timeout(WAIT, self.commands.recv()).await.expect("a command in time").unwrap();
                if want(&c) {
                    return c;
                }
            }
        }

        /// A Viewer through the data channel, past `hello`: it and its answer.
        async fn viewer(&self, browser: &str) -> (Client, String) {
            let (mut viewer, answer) = join(&self.relay.url, &self.link).await;
            viewer.send(&fixture("hello-viewer").replace("5f0c6a1e-3b7d-4c2a-9e8f-1a2b3c4d5e6f", browser));
            let hello_ok = viewer.next().await;
            assert_eq!(hello_ok["type"], "hello_ok", "{hello_ok}");
            (viewer, answer)
        }

        /// Frames of `codec`, a keyframe first, at 30 fps, with the Opus beside them.
        async fn play(&self, video: &mut Ffmpeg, audio: &mut Ffmpeg, from_ms: u64, frames: u64, key: bool) {
            for i in 0..frames {
                let ms = from_ms + i * 33;
                let frame = if key && i == 0 { key_frame(Codec::H264) } else { delta_frame(Codec::H264) };
                for (n, payload) in frame.iter().enumerate() {
                    video.send(ms, n + 1 == frame.len(), payload);
                }
                audio.send(ms, false, &[0xfc, 7, 7]);
                tokio::time::sleep(Duration::from_millis(33)).await;
            }
        }
    }

    #[tokio::test]
    async fn a_viewer_on_the_punched_path_joins_the_room_chats_reports_and_is_kicked_through_the_data_channel() {
        let mut live = live().await;
        let (mut viewer, _) = live.viewer("8f14e45f-0000-467f-a8f8-1ad2ab1d2e4c").await;
        assert_eq!(viewer.next().await, json!({ "type": "state", "state": "waiting" }));
        assert_eq!(viewer.next().await, json!({ "type": "chat_history", "messages": [] }));
        assert_eq!(viewer.next().await, json!({ "type": "count", "watching": 0, "viewers": [] }));

        // The Name gate: its capabilities reach Auto's Audience, as on the socket.
        viewer.send(&fixture("capabilities"));
        let Command::Room(room) = live.command(|c| matches!(c, Command::Room(_))).await else { unreachable!() };
        assert_eq!((room.len(), room[0].name.as_str()), (1, "Dalua"));
        assert_eq!(viewer.next().await, json!({ "type": "count", "watching": 1, "viewers": [{ "name": "Dalua", "you": true }] }));

        // Its playback reports reach Auto-lower.
        viewer.send(&fixture("playback"));
        let Command::Report { tab, report, .. } = live.command(|c| matches!(c, Command::Report { .. })).await else { unreachable!() };
        assert_eq!((tab.as_str(), report), ("1b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed", Report::parse(&fixture("playback")).unwrap()));

        // Chat both ways with a Viewer on the socket, in one room.
        let (secret, _) = fragment(&live.link);
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{}/api/ws/{secret}", live.network.port())).await.unwrap();
        ws.send(tungstenite::Message::Text(fixture("hello-viewer").replace("5f0c6a1e-3b7d", "00000000-3b7d").into())).await.unwrap();
        socket_next(&mut ws, |m| m["type"] == "hello_ok").await;
        ws.send(tungstenite::Message::Text(fixture("capabilities").replace("Dalua", "tavinho").replace("1b9d6bcd", "7c0e2f4a").into())).await.unwrap();
        let count = viewer.until(|m| m["type"] == "count" && m["watching"] == 2).await;
        assert_eq!(count["viewers"], json!([{ "name": "Dalua", "you": true }, { "name": "tavinho" }]), "one room for both transports");
        viewer.send(r#"{"type":"chat_send","text":"oi from the punched path"}"#);
        let heard = socket_next(&mut ws, |m| m["type"] == "chat").await;
        assert_eq!((heard["name"].as_str(), heard["text"].as_str()), (Some("Dalua"), Some("oi from the punched path")));
        ws.send(tungstenite::Message::Text(r#"{"type":"chat_send","text":"oi from the socket"}"#.into())).await.unwrap();
        let heard = viewer.until(|m| m["type"] == "chat" && m["name"] == "tavinho").await;
        assert_eq!(heard["text"], "oi from the socket");

        // Kick: `removed`, then the close the socket would get, then the channel goes; out of the room.
        live.room.host_joins(drop).kick("1b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed", false);
        assert_eq!(viewer.until(|m| m["type"] == "removed").await, json!({ "type": "removed", "banned": false }));
        assert_eq!(viewer.next().await, json!({ "type": "close", "code": 4403 }));
        socket_next(&mut ws, |m| m["type"] == "count" && m["viewers"] == json!([{ "name": "tavinho", "you": true }])).await;
    }

    /// The one connection carries the media too (issue #76): nothing before the Viewer is past the
    /// Name gate, the stream from a keyframe on after it, a PLI of its own reaches FFmpeg's control,
    /// a Kick cuts the media with the peer, and a Restart leaves the peer, its room and its
    /// timeline where they were.
    #[tokio::test]
    async fn the_media_and_the_data_channel_share_one_peer_and_the_media_waits_for_the_name_gate() {
        let mut live = live().await;
        let handle = live.media.handle();
        handle.on_air(Some(Codec::H264));
        let (mut viewer, answer) = live.viewer("8f14e45f-2222-467f-a8f8-1ad2ab1d2e4c").await;
        assert!(answer.contains("m=application") && answer.contains("m=video") && answer.contains("m=audio"), "one answer with all three: {answer}");
        let (h264, opus) = (pts(&answer, "H264/90000"), pts(&answer, "opus/48000/2")[0]);
        assert!(!h264.is_empty());
        let (mut video, mut audio) = (Ffmpeg::video(live.ffmpeg, 0x1000), Ffmpeg::audio(live.ffmpeg, 0x2000));
        // Joined (its `hello` let it in) but not past the Name gate: no media.
        live.play(&mut video, &mut audio, 0, 4, true).await;
        assert!(viewer.packets_for(Duration::from_millis(300)).await.is_empty(), "no media before the Name gate");
        // Past it: from the next keyframe.
        viewer.send(&fixture("capabilities"));
        viewer.until(|m| m["type"] == "count" && m["watching"] == 1).await;
        live.command(|c| matches!(c, Command::Keyframe)).await;
        live.play(&mut video, &mut audio, 132, 3, false).await;
        live.play(&mut video, &mut audio, 231, 1, true).await;
        live.play(&mut video, &mut audio, 264, 3, false).await;
        let got = viewer.packets_for(Duration::from_millis(500)).await;
        let vids: Vec<&crate::media::tests::Rx> = got.iter().filter(|p| h264.contains(&p.pt)).collect();
        assert_eq!(vids.first().map(|p| p.payload.clone()), Some(vec![0x67, 1, 2, 3]), "from the keyframe's start, not the deltas before it");
        assert_eq!(vids.len(), key_frame(Codec::H264).len() + 3);
        assert!(got.iter().any(|p| p.pt == opus), "and the sound");
        // Its own PLI reaches the session as a keyframe request, one a second at most.
        while live.commands.try_recv().is_ok() {}
        tokio::time::sleep(Duration::from_millis(1100)).await;
        viewer.pli();
        live.command(|c| matches!(c, Command::Keyframe)).await;

        // A Restart: the media stops and starts again with a timestamp base of FFmpeg's own; the peer, its room
        // and its timeline stay.
        let last = vids.last().unwrap().ts;
        handle.on_air(None);
        tokio::time::sleep(Duration::from_millis(900)).await;
        while live.commands.try_recv().is_ok() {}
        handle.on_air(Some(Codec::H264));
        // The new run's first keyframe went before the hub knew its codec: another is asked for.
        live.command(|c| matches!(c, Command::Keyframe)).await;
        let (mut video, mut audio) = (Ffmpeg::video(live.ffmpeg, 0x7000_0000), Ffmpeg::audio(live.ffmpeg, 0x4000_0000));
        live.play(&mut video, &mut audio, 0, 2, false).await;
        live.play(&mut video, &mut audio, 66, 1, true).await;
        live.play(&mut video, &mut audio, 99, 2, false).await;
        let after: Vec<crate::media::tests::Rx> = viewer.packets_for(Duration::from_millis(500)).await.into_iter().filter(|p| h264.contains(&p.pt)).collect();
        assert_eq!(after.first().map(|p| p.payload.clone()), Some(vec![0x67, 1, 2, 3]), "it waits for the new stream's keyframe");
        let jump = after[0].ts.wrapping_sub(last);
        assert!((1..90_000 * 6).contains(&jump), "the timeline goes on after the Restart ({jump} ticks later), not a new base");
        viewer.send(r#"{"type":"chat_send","text":"still here"}"#);
        assert_eq!(viewer.until(|m| m["type"] == "chat").await["text"], "still here", "the room is the same");

        // Kick: the peer goes, media with it.
        live.room.host_joins(drop).kick("1b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed", false);
        assert_eq!(viewer.until(|m| m["type"] == "removed").await, json!({ "type": "removed", "banned": false }));
        tokio::time::sleep(Duration::from_millis(1300)).await;
        live.play(&mut video, &mut audio, 200, 2, true).await;
        let rest = viewer.packets_for(Duration::from_millis(300)).await;
        assert!(rest.is_empty(), "a kicked Viewer gets no more media: {} packets", rest.len());
    }

    #[tokio::test]
    async fn end_stream_ends_a_punched_viewer_and_a_ban_keeps_it_out() {
        let mut live = live().await;
        let (mut viewer, _) = live.viewer("8f14e45f-1111-467f-a8f8-1ad2ab1d2e4c").await;
        viewer.send(&fixture("capabilities"));
        live.command(|c| matches!(c, Command::Room(r) if r.len() == 1)).await;
        let (tell, mut told) = mpsc::unbounded_channel();
        let host = live.room.host_joins(move |text| drop(tell.send(text)));
        host.kick("1b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed", true);
        assert_eq!(viewer.until(|m| m["type"] == "removed").await, json!({ "type": "removed", "banned": true }));
        assert_eq!(viewer.next().await, json!({ "type": "close", "code": 4403 }));
        // The same browser again: banned before it joins.
        let (mut again, _) = join(&live.relay.url, &live.link).await;
        again.send(&fixture("hello-viewer").replace("5f0c6a1e-3b7d-4c2a-9e8f-1a2b3c4d5e6f", "8f14e45f-1111-467f-a8f8-1ad2ab1d2e4c"));
        assert_eq!(again.next().await, json!({ "type": "removed", "banned": true }));
        assert_eq!(again.next().await, json!({ "type": "close", "code": 4403 }));
        // Another browser from loopback: the Ban by IP holds it out too (loopback is one address).
        let (mut other, _) = join(&live.relay.url, &live.link).await;
        other.send(&fixture("hello-viewer").replace("5f0c6a1e-3b7d-4c2a-9e8f-1a2b3c4d5e6f", "aaaaaaaa-2222-467f-a8f8-1ad2ab1d2e4c"));
        assert_eq!(other.next().await["type"], "removed", "the IP its channel's ICE selected is banned");
        let ban = std::iter::from_fn(|| told.try_recv().ok()).find_map(|m| serde_json::from_str::<Value>(&m).unwrap()["bans"][0]["id"].as_str().map(String::from)).expect("the ban");
        host.unban(&ban);
        let (mut last, _) = live.viewer("aaaaaaaa-3333-467f-a8f8-1ad2ab1d2e4c").await;
        last.until(|m| m["type"] == "count").await;
        live.network.end().await;
        assert_eq!(last.until(|m| m["type"] == "ended").await, serde_json::from_str::<Value>(&fixture("ended")).unwrap());
        assert_eq!(last.next().await, serde_json::from_str::<Value>(&fixture("close")).unwrap(), "close.json: the End's code");
    }

    #[tokio::test]
    async fn no_hello_first_closes_with_4400_and_the_16th_viewer_with_4429() {
        let live = live().await;
        let (mut rude, _) = join(&live.relay.url, &live.link).await;
        rude.send(r#"{"type":"chat_send","text":"hi"}"#);
        assert_eq!(rude.next().await, json!({ "type": "close", "code": 4400 }));
        let mut viewers = Vec::new();
        for i in 0..room::MAX_VIEWERS {
            let (secret, _) = fragment(&live.link);
            let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{}/api/ws/{secret}", live.network.port())).await.unwrap();
            ws.send(tungstenite::Message::Text(fixture("hello-viewer").replace("5f0c6a1e-3b7d", &format!("{i:08}-3b7d")).into())).await.unwrap();
            socket_next(&mut ws, |m| m["type"] == "hello_ok").await;
            viewers.push(ws);
        }
        let (mut sixteenth, _) = join(&live.relay.url, &live.link).await;
        sixteenth.send(&fixture("hello-viewer"));
        assert_eq!(sixteenth.next().await, json!({ "type": "close", "code": 4429 }), "one limit for both transports");
    }

    /// The room's own rule, as on the socket: `room::tests` has who gets a place. A peer that is gone holds
    /// its place until its ICE gives up, over 20 s later, and `FULL` is final to the page.
    #[tokio::test]
    async fn a_page_back_from_another_network_takes_its_dead_peer_s_place_in_a_full_live_and_not_a_live_one_s() {
        let live = live_with(room::Limits { probe: Duration::from_millis(1500), ..Default::default() }).await;
        let mut others = Vec::new();
        for _ in 2..room::MAX_VIEWERS {
            let (out, heard) = mpsc::channel(room::QUEUE);
            others.push((live.room.join(out, IpAddr::V4(Ipv4Addr::LOCALHOST), None).await.unwrap(), heard));
        }
        let (gone, _) = live.viewer("8f14e45f-6666-467f-a8f8-1ad2ab1d2e4c").await;
        let (mut there, _) = live.viewer("8f14e45f-7777-467f-a8f8-1ad2ab1d2e4c").await;
        drop(gone);
        let (mut back, _) = live.viewer("8f14e45f-6666-467f-a8f8-1ad2ab1d2e4c").await;
        // What it says before the room answers waits, as on the socket: here its `hello_ok` came first.
        back.send(&fixture("capabilities"));
        back.until(|m| m["type"] == "count" && m["watching"] == 1).await;
        let (mut second, _) = join(&live.relay.url, &live.link).await;
        second.send(&fixture("hello-viewer").replace("5f0c6a1e-3b7d-4c2a-9e8f-1a2b3c4d5e6f", "8f14e45f-7777-467f-a8f8-1ad2ab1d2e4c"));
        assert_eq!(second.next().await, json!({ "type": "close", "code": 4429 }), "a second tab of a browser whose first is there, saying nothing");
        there.until(|m| *m == json!({ "binary": [0] })).await;
        there.send(&fixture("capabilities").replace("1b9d6bcd", "7c0e2f4a"));
        there.until(|m| m["type"] == "count" && m["watching"] == 2).await;
    }

    /// Two messages at once, the second before the room answered the first: both count, as on the socket.
    #[tokio::test]
    async fn what_a_viewer_says_while_the_room_decides_waits_for_its_seat() {
        let mut live = live().await;
        let (mut viewer, _) = join(&live.relay.url, &live.link).await;
        viewer.send(&fixture("hello-viewer"));
        viewer.send(&fixture("capabilities"));
        live.command(|c| matches!(c, Command::Room(room) if room.len() == 1)).await;
        assert_eq!(viewer.next().await["type"], "hello_ok");
    }

    #[tokio::test]
    async fn a_viewer_that_sends_too_much_gets_the_socket_s_close_and_leaves_the_room() {
        let mut live = live().await;
        let (mut viewer, _) = live.viewer("8f14e45f-4444-467f-a8f8-1ad2ab1d2e4c").await;
        for n in 0..=100 {
            viewer.send(&fixture("capabilities").replace("Dalua", &format!("n{n}")));
        }
        assert_eq!(viewer.until(|m| m["type"] == "close").await["code"], room::BUSY);
        live.command(|c| matches!(c, Command::Room(room) if room.is_empty())).await;
    }

    /// A panic in the hub's loop takes its peers with it (`media::supervise`), and their Viewers out of the
    /// room: they would count, and hold back Auto's Audience, for the rest of the Live.
    #[tokio::test]
    async fn a_hub_that_starts_over_leaves_no_viewer_behind_in_the_room() {
        let mut live = live().await;
        let (viewer, _) = live.viewer("8f14e45f-5555-467f-a8f8-1ad2ab1d2e4c").await;
        viewer.send(&fixture("capabilities"));
        live.command(|c| matches!(c, Command::Room(room) if room.len() == 1)).await;
        live.media.handle().boom();
        live.command(|c| matches!(c, Command::Room(room) if room.is_empty())).await;
    }

    /// An open, joined Viewer that says nothing: past its `hello`'s deadline, the loop wakes only
    /// for str0m's own timers and the Viewer's datagrams, never in a busy loop.
    #[tokio::test]
    async fn an_idle_joined_viewer_leaves_the_loop_asleep() {
        let live = live().await;
        let (mut viewer, _) = live.viewer("8f14e45f-4444-467f-a8f8-1ad2ab1d2e4c").await;
        viewer.send(&fixture("capabilities"));
        viewer.until(|m| m["type"] == "count" && m["watching"] == 1).await;
        tokio::time::sleep(room::HELLO_WAIT + Duration::from_secs(1)).await;
        let before = live.media.turns.load(std::sync::atomic::Ordering::Relaxed);
        tokio::time::sleep(Duration::from_secs(2)).await;
        let turns = live.media.turns.load(std::sync::atomic::Ordering::Relaxed) - before;
        assert!(turns < 100, "{turns} turns in 2 s of an idle Viewer");
        viewer.send(r#"{"type":"chat_send","text":"still here"}"#);
        assert_eq!(viewer.until(|m| m["type"] == "chat").await["text"], "still here", "and it still serves the Viewer");
    }

    #[tokio::test]
    async fn an_offer_the_hub_cant_take_gets_no_answer_and_a_duplicate_makes_no_second_peer() {
        let live = live().await;
        let handle = live.media.handle();
        assert_eq!(handle.punch("not an sdp".into()).await, None);
        let (secret, key) = fragment(&live.link);
        let offer = ViewerOffer::new(Wants::both()).await;
        let payload = json!({ "v": crate::reach::punched::VERSION, "type": "offer", "id": "same-offer", "secret": secret, "data": offer.sdp });
        let page = crate::reach::punched::Keys::new();
        let ask = || crate::reach::punched::ask_as(&page, std::slice::from_ref(&live.relay.url), &key, payload.clone(), Duration::from_millis(300), WAIT);
        let first = ask().await.unwrap();
        let again = ask().await.unwrap();
        assert_eq!(first["data"], again["data"], "the same answer, for the same offer");
    }

    /// Offers that never connect fill the Punched path's share of the hub's peers and no more: the
    /// Viewers of the other Paths still get in, up to `MAX_PEERS`, and so does a Punched one, in the place
    /// of the oldest that never connected and never in that of a Viewer who did.
    #[tokio::test]
    async fn punched_offers_that_never_connect_keep_nobody_out() {
        let live = live().await;
        let handle = live.media.handle();
        handle.on_air(Some(Codec::H264));
        let (mut before, _) = live.viewer("8f14e45f-5555-467f-a8f8-1ad2ab1d2e4c").await;
        let punched = ViewerOffer::new(Wants::both()).await.sdp;
        for n in 1..=MAX_PUNCHED * 2 {
            assert!(handle.punch(punched.clone()).await.is_some(), "Punched offer {n}");
        }
        assert_eq!(handle.punch("not an sdp".into()).await, None, "which takes no place");
        let (_after, _) = live.viewer("8f14e45f-6666-467f-a8f8-1ad2ab1d2e4c").await;
        before.send(&fixture("capabilities"));
        before.until(|m| m["type"] == "count" && m["watching"] == 1).await;
        let whep = ViewerOffer::new(Wants::media()).await.sdp;
        for n in 1..=MAX_PEERS - MAX_PUNCHED {
            assert!(handle.offer(whep.clone()).await.is_ok(), "WHEP peer {n}");
        }
        assert_eq!(handle.offer(whep).await.unwrap_err(), 503, "and the hub's own limit holds");
    }
}
