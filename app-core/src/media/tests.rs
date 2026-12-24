//! The hub's tests: str0m in RTP mode stands in for the Viewer's browser, over loopback UDP, and a
//! few threads of synthetic RTP stand in for FFmpeg's `rtp` muxer.
use super::*;
use serde_json::Value;
use std::time::SystemTime;
use str0m::change::SdpPendingOffer;
use str0m::channel::ChannelId;
use str0m::format::{Codec as Format, FormatParams};
use str0m::media::{Direction, Frequency, KeyframeRequestKind, MediaKind};
use str0m::rtp::Ssrc;
use str0m::{Event, Output, Rtc};

pub(crate) const WAIT: Duration = Duration::from_secs(10);

/// One RTP packet the client got.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Rx {
    pub pt: u8,
    pub seq: u16,
    pub ts: u32,
    pub marker: bool,
    pub payload: Vec<u8>,
}

/// A sender report the client got: the stream's clock rate, the wall clock (seconds since the epoch)
/// and the RTP timestamp that stand for the same instant.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sr {
    pub hz: u32,
    pub ntp: f64,
    pub rtp: u64,
}

/// What a test asks the client to do.
enum Do {
    Text(String),
    Keyframe,
}

/// The browser's side of a connection before the answer: the offer.
pub(crate) struct Offer {
    rtc: Rtc,
    pending: SdpPendingOffer,
    socket: UdpSocket,
    local: SocketAddr,
    pub sdp: String,
}

/// What the offer carries.
#[derive(Clone, Copy)]
pub(crate) struct Wants {
    pub data: bool,
    pub media: bool,
    /// The AV1 `level-idx` this browser offers (Chromium's is 5, Firefox's 9); none: no AV1.
    pub av1_level: Option<u8>,
    /// H.264 and H.265 offered.
    pub others: bool,
    /// Where it listens.
    pub ip: IpAddr,
}

impl Wants {
    pub(crate) fn media() -> Wants {
        Wants { data: false, media: true, av1_level: Some(5), others: true, ip: IpAddr::V4(Ipv4Addr::LOCALHOST) }
    }

    pub(crate) fn both() -> Wants {
        Wants { data: true, ..Wants::media() }
    }
}

impl Offer {
    pub(crate) async fn new(wants: Wants) -> Offer {
        let socket = UdpSocket::bind((wants.ip, 0)).await.unwrap();
        let local = socket.local_addr().unwrap();
        let mut config = Rtc::builder().set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags())).set_rtp_mode(true).clear_codecs().enable_opus(true, false);
        if wants.others {
            config = config.enable_h264(true).enable_h265(true);
        }
        if let Some(level) = wants.av1_level {
            config.codec_config().add_config(96.into(), Some(97.into()), Format::Av1, Frequency::NINETY_KHZ, None, FormatParams { profile: Some(0), level_idx: Some(level), tier: Some(0), ..Default::default() });
        }
        let mut rtc = config.build(Instant::now());
        rtc.add_local_candidate(Candidate::host(local, "udp").unwrap());
        let mut change = rtc.sdp_api();
        if wants.data {
            change.add_channel("room".into());
        }
        if wants.media {
            change.add_media(MediaKind::Audio, Direction::RecvOnly, None, None, None);
            change.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
        }
        let (offer, pending) = change.apply().unwrap();
        Offer { rtc, pending, socket, local, sdp: offer.to_sdp_string() }
    }

    /// The answer applied: the connection runs on its own task.
    pub(crate) fn answered(mut self, answer: &str) -> Client {
        let answer = str0m::change::SdpAnswer::from_sdp_string(answer).expect("an answer SDP");
        self.rtc.sdp_api().accept_answer(self.pending, answer).expect("the answer fits the offer");
        let (to, mut commands) = mpsc::unbounded_channel::<Do>();
        let (incoming, from) = mpsc::unbounded_channel();
        let (media, rtp) = mpsc::unbounded_channel();
        let (reports, srs) = mpsc::unbounded_channel();
        let (up, connected) = tokio::sync::watch::channel(false);
        let Offer { mut rtc, socket, local, .. } = self;
        let task = tokio::spawn(async move {
            let mut buf = vec![0u8; DATAGRAM];
            let mut open: Option<ChannelId> = None;
            let mut queued: Vec<String> = Vec::new();
            let mut video: Option<Ssrc> = None;
            let mut keyframe = false;
            loop {
                let wake = loop {
                    match rtc.poll_output() {
                        Ok(Output::Timeout(at)) => break at,
                        Ok(Output::Transmit(t)) => {
                            let _ = socket.send_to(&t.contents, t.destination).await;
                        }
                        Ok(Output::Event(Event::Connected)) => {
                            up.send_replace(true);
                        }
                        Ok(Output::Event(Event::ChannelOpen(id, _))) => open = Some(id),
                        // The App's ping, which the page drops (it isn't JSON).
                        Ok(Output::Event(Event::ChannelData(d))) if d.binary => {
                            let _ = incoming.send(serde_json::json!({ "binary": d.data }));
                        }
                        Ok(Output::Event(Event::ChannelData(d))) => {
                            let _ = incoming.send(serde_json::from_slice::<Value>(&d.data).unwrap());
                        }
                        Ok(Output::Event(Event::ChannelClose(_))) => {
                            let _ = incoming.send(serde_json::json!({ "channel": "closed" }));
                        }
                        Ok(Output::Event(Event::RtpPacket(p))) => {
                            let h = &p.header;
                            // The video's payload types are the ones above Opus's in these tests' offers.
                            if p.time.denom() == 90_000 {
                                video = Some(h.ssrc);
                            }
                            let _ = media.send(Rx { pt: *h.payload_type, seq: h.sequence_number, ts: h.timestamp, marker: h.marker, payload: p.payload.to_vec() });
                        }
                        Ok(Output::Event(Event::SenderFeedback(f))) => {
                            let ntp = f.sender_info.ntp_time.duration_since(SystemTime::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
                            let _ = reports.send(Sr { hz: f.sender_info.rtp_time.denom(), ntp, rtp: f.sender_info.rtp_time.numer() });
                        }
                        Ok(Output::Event(_)) => {}
                        Err(_) => return,
                    }
                };
                if let Some(id) = open {
                    for text in queued.drain(..) {
                        rtc.channel(id).unwrap().write(false, text.as_bytes()).unwrap();
                    }
                }
                if keyframe && let Some(ssrc) = video && let Some(rx) = rtc.direct_api().stream_rx(&ssrc) {
                    rx.request_keyframe(KeyframeRequestKind::Pli);
                    keyframe = false;
                }
                tokio::select! {
                    received = socket.recv_from(&mut buf) => {
                        let Ok((n, source)) = received else { continue };
                        let Ok(contents) = buf[..n].try_into() else { continue };
                        let _ = rtc.handle_input(Input::Receive(Instant::now(), Receive { proto: Protocol::Udp, source, destination: local, contents }));
                    }
                    command = commands.recv() => match command {
                        Some(Do::Text(text)) => queued.push(text),
                        Some(Do::Keyframe) => keyframe = true,
                        None => return,
                    },
                    _ = tokio::time::sleep_until(tokio::time::Instant::from_std(wake)) => {}
                }
                let _ = rtc.handle_input(Input::Timeout(Instant::now()));
            }
        });
        Client { to, from, rtp, srs, connected, task }
    }
}

/// The browser's side once connected.
pub(crate) struct Client {
    to: mpsc::UnboundedSender<Do>,
    pub from: mpsc::UnboundedReceiver<Value>,
    pub rtp: mpsc::UnboundedReceiver<Rx>,
    pub srs: mpsc::UnboundedReceiver<Sr>,
    connected: tokio::sync::watch::Receiver<bool>,
    task: JoinHandle<()>,
}

impl Drop for Client {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Client {
    pub(crate) fn send(&self, text: &str) {
        let _ = self.to.send(Do::Text(text.to_string()));
    }

    /// A PLI for its video.
    pub(crate) fn pli(&self) {
        let _ = self.to.send(Do::Keyframe);
    }

    pub(crate) async fn connected(&mut self) {
        tokio::time::timeout(WAIT, self.connected.wait_for(|up| *up)).await.expect("connected in time").unwrap();
    }

    pub(crate) async fn next(&mut self) -> Value {
        tokio::time::timeout(WAIT, self.from.recv()).await.expect("a message in time").expect("the peer runs")
    }

    pub(crate) async fn until(&mut self, want: impl Fn(&Value) -> bool) -> Value {
        loop {
            let m = self.next().await;
            if want(&m) {
                return m;
            }
        }
    }

    /// Packets for `how_long`, as they come.
    pub(crate) async fn packets_for(&mut self, how_long: Duration) -> Vec<Rx> {
        let mut all = Vec::new();
        let end = tokio::time::Instant::now() + how_long;
        while let Ok(Some(p)) = tokio::time::timeout_at(end, self.rtp.recv()).await {
            all.push(p);
        }
        all
    }
}

/// The payload types an SDP maps to `codec` (`a=rtpmap:<pt> <codec>`), in its order.
pub(crate) fn pts(sdp: &str, codec: &str) -> Vec<u8> {
    sdp.lines().filter_map(|l| l.strip_prefix("a=rtpmap:")).filter_map(|r| r.split_once(' ')).filter(|(_, c)| c.trim().eq_ignore_ascii_case(codec)).filter_map(|(pt, _)| pt.parse().ok()).collect()
}

/// What FFmpeg's `rtp` muxer sends, synthesized: one stream per UDP port, each with the random
/// timestamp base of its own.
pub(crate) struct Ffmpeg {
    socket: std::net::UdpSocket,
    to: SocketAddr,
    seq: u16,
    base: u32,
    hz: u32,
}

impl Ffmpeg {
    pub(crate) fn video(ports: crate::transmitter::Publish, base: u32) -> Ffmpeg {
        Ffmpeg { socket: std::net::UdpSocket::bind("127.0.0.1:0").unwrap(), to: (Ipv4Addr::LOCALHOST, ports.video).into(), seq: 7, base, hz: 90_000 }
    }

    pub(crate) fn audio(ports: crate::transmitter::Publish, base: u32) -> Ffmpeg {
        Ffmpeg { socket: std::net::UdpSocket::bind("127.0.0.1:0").unwrap(), to: (Ipv4Addr::LOCALHOST, ports.audio).into(), seq: 9, base, hz: 48_000 }
    }

    /// One packet at `ms` of media time.
    pub(crate) fn send(&mut self, ms: u64, marker: bool, payload: &[u8]) {
        let ts = self.base.wrapping_add((ms * u64::from(self.hz) / 1000) as u32);
        let mut p = vec![0x80, 96 | if marker { 0x80 } else { 0 }];
        p.extend(self.seq.to_be_bytes());
        p.extend(ts.to_be_bytes());
        p.extend(0xFF00_0001u32.to_be_bytes());
        p.extend(payload);
        self.seq = self.seq.wrapping_add(1);
        self.socket.send_to(&p, self.to).unwrap();
    }
}

/// A keyframe's packets of `codec`, then the delta frame's, as payloads.
pub(crate) fn key_frame(codec: Codec) -> Vec<Vec<u8>> {
    match codec {
        Codec::H264 => vec![vec![0x67, 1, 2, 3], vec![0x68, 4, 5], vec![0x65, 9, 9, 9, 9]],
        Codec::H265 => vec![vec![0x40, 1, 1], vec![0x42, 1, 2], vec![0x26, 1, 9, 9, 9]],
        Codec::Av1 => vec![vec![0x18, 0x0a, 1, 2], vec![0x10, 0x32, 9, 9, 9]],
    }
}

pub(crate) fn delta_frame(codec: Codec) -> Vec<Vec<u8>> {
    match codec {
        Codec::H264 => vec![vec![0x41, 7, 7, 7]],
        Codec::H265 => vec![vec![0x02, 1, 7, 7]],
        Codec::Av1 => vec![vec![0x10, 0x32, 7, 7]],
    }
}

/// The hub on loopback and where FFmpeg would send.
pub(crate) struct Hub {
    pub media: Media,
    pub ports: crate::transmitter::Publish,
    pub commands: mpsc::UnboundedReceiver<Command>,
}

pub(crate) fn hub_with(settings: Settings, room: Option<Room>) -> Hub {
    let ingest = Ingest::bind().unwrap();
    let ports = ingest.ports();
    let (commands_tx, commands) = mpsc::unbounded_channel();
    let media = Media::start(settings, ingest, room, commands_tx).unwrap();
    Hub { media, ports, commands }
}

pub(crate) fn hub() -> Hub {
    hub_with(Settings::loopback(), None)
}

impl Hub {
    /// How many keyframe requests are waiting.
    fn keyframes(&mut self) -> usize {
        let mut n = 0;
        while let Ok(command) = self.commands.try_recv() {
            assert_eq!(command, Command::Keyframe);
            n += 1;
        }
        n
    }

    /// A Viewer over WHEP, connected.
    async fn viewer(&self, wants: Wants) -> (Client, Session) {
        let offer = Offer::new(wants).await;
        let session = self.media.handle().offer(offer.sdp.clone()).await.expect("an answer");
        let mut client = offer.answered(&session.sdp);
        client.connected().await;
        (client, session)
    }
}

/// Frames of `codec` every 33 ms of media time for `frames` frames, a keyframe first when `key`;
/// 20 ms Opus packets beside them. Real time, so the packets come as FFmpeg's would.
async fn play(video: &mut Ffmpeg, audio: &mut Ffmpeg, codec: Codec, from_ms: u64, frames: u64, key: bool) {
    for i in 0..frames {
        let ms = from_ms + i * 33;
        let frame = if key && i == 0 { key_frame(codec) } else { delta_frame(codec) };
        for (n, payload) in frame.iter().enumerate() {
            video.send(ms, n + 1 == frame.len(), payload);
        }
        audio.send(ms, false, &[0xfc, 0xff, 0xfe]);
        tokio::time::sleep(Duration::from_millis(33)).await;
    }
}

#[tokio::test]
async fn a_whep_viewer_gets_the_stream_from_a_keyframe_on_with_audio() {
    let mut hub = hub();
    let handle = hub.media.handle();
    let (mut video, mut audio) = (Ffmpeg::video(hub.ports, 0xdead_0000), Ffmpeg::audio(hub.ports, 0x1234_5678));
    assert_eq!(handle.offer(Offer::new(Wants::media()).await.sdp).await.unwrap_err(), 404, "nothing on air yet");
    handle.on_air(Some(Codec::H264));
    let (mut client, session) = hub.viewer(Wants::media()).await;
    assert!(valid_session(&session.id));
    let (h264, opus) = (pts(&session.sdp, "H264/90000"), pts(&session.sdp, "opus/48000/2"));
    assert!(!h264.is_empty() && opus.len() == 1, "{}", session.sdp);
    assert!(hub.keyframes() >= 1, "it joined: a keyframe is asked for");
    // Frames with no keyframe: the Viewer waits. Then the keyframe, and the frames after it.
    play(&mut video, &mut audio, Codec::H264, 0, 4, false).await;
    play(&mut video, &mut audio, Codec::H264, 132, 1, true).await;
    play(&mut video, &mut audio, Codec::H264, 165, 4, false).await;
    let got = client.packets_for(Duration::from_millis(700)).await;
    let video_packets: Vec<&Rx> = got.iter().filter(|p| h264.contains(&p.pt)).collect();
    let audio_packets: Vec<&Rx> = got.iter().filter(|p| p.pt == opus[0]).collect();
    assert_eq!(video_packets.first().map(|p| p.payload.clone()), Some(vec![0x67, 1, 2, 3]), "it starts at the keyframe's first packet: {video_packets:?}");
    assert_eq!(video_packets.len(), 3 + 4, "the keyframe's three packets and the four frames after it, none before");
    assert!(video_packets.windows(2).all(|w| w[1].seq == w[0].seq.wrapping_add(1)), "its own sequence numbers, in order");
    assert_eq!(video_packets.iter().filter(|p| p.marker).count(), 1 + 4, "each frame's last packet keeps its marker");
    assert!(audio_packets.len() >= 6, "the Opus flows: {}", audio_packets.len());
    assert!(audio_packets.iter().all(|p| p.payload == [0xfc, 0xff, 0xfe]));
}

#[tokio::test]
async fn an_offer_the_hub_cant_serve_is_refused_with_the_status_the_page_knows() {
    let hub = hub();
    let handle = hub.media.handle();
    assert_eq!(handle.offer("not an sdp".into()).await.unwrap_err(), 404, "nothing on air: 404 first");
    handle.on_air(Some(Codec::H265));
    assert_eq!(handle.offer("not an sdp".into()).await.unwrap_err(), 400);
    // A browser that decodes H.264 but not H.265: the page tells Auto's Audience (`failed`).
    let h264_only = Wants { others: false, av1_level: Some(5), ..Wants::media() };
    assert_eq!(handle.offer(Offer::new(h264_only).await.sdp).await.unwrap_err(), 400, "no H.265 in the offer");
    handle.on_air(Some(Codec::Av1));
    assert!(handle.offer(Offer::new(h264_only).await.sdp).await.is_ok(), "AV1 is in it");
    handle.on_air(None);
    assert_eq!(handle.offer(Offer::new(Wants::media()).await.sdp).await.unwrap_err(), 404, "the stream stopped");
}

#[tokio::test]
async fn a_session_ends_when_the_viewer_hangs_up_and_when_the_stream_changes() {
    let hub = hub();
    let handle = hub.media.handle();
    handle.on_air(Some(Codec::H264));
    let (mut a, session) = hub.viewer(Wants::media()).await;
    handle.close(&session.id);
    // A closed session sends nothing more, and a dead peer's datagrams are not answered.
    tokio::time::sleep(Duration::from_millis(300)).await;
    while a.rtp.try_recv().is_ok() {}
    let (mut b, _) = hub.viewer(Wants::media()).await;
    handle.on_air(Some(Codec::Av1));
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut video = Ffmpeg::video(hub.ports, 5);
    for payload in key_frame(Codec::Av1) {
        video.send(0, true, &payload);
    }
    assert!(b.packets_for(Duration::from_millis(500)).await.is_empty(), "a WHEP session of the stream before gets nothing of the new one");
}

#[tokio::test]
async fn av1_is_registered_with_each_offers_own_level_so_firefox_s_nine_is_accepted() {
    let hub = hub();
    let handle = hub.media.handle();
    handle.on_air(Some(Codec::Av1));
    for level in [5u8, 9, 13] {
        let offer = Offer::new(Wants { av1_level: Some(level), others: false, ..Wants::media() }).await;
        assert!(offer.sdp.contains(&format!("level-idx={level}")), "{}", offer.sdp);
        let session = handle.offer(offer.sdp.clone()).await.unwrap_or_else(|s| panic!("level {level}: {s}\n{}", offer.sdp));
        assert!(!pts(&session.sdp, "AV1/90000").is_empty(), "level {level}: the answer has AV1:\n{}", session.sdp);
        assert!(session.sdp.contains(&format!("level-idx={level}")), "answered with the offer's level: {}", session.sdp);
    }
}

/// An offer in the shape Firefox gives (SDP of a `recvonly` video and audio, AV1 at level 9, no
/// H.265), whatever the browser's other lines: the hub answers with AV1 and the same level.
#[tokio::test]
async fn a_literal_firefox_offer_with_av1_level_9_gets_an_av1_answer() {
    let hub = hub();
    let handle = hub.media.handle();
    handle.on_air(Some(Codec::Av1));
    let fingerprint = ["AB"; 32].join(":");
    let offer = format!(
        "v=0\r\no=mozilla...THIS_IS_SDPARTA-99.0 7421369018250304451 0 IN IP4 0.0.0.0\r\ns=-\r\nt=0 0\r\na=fingerprint:sha-256 {fingerprint}\r\na=group:BUNDLE 0 1\r\na=ice-options:trickle\r\na=msid-semantic:WMS *\r\n\
         m=audio 9 UDP/TLS/RTP/SAVPF 109 9 0 8 101\r\nc=IN IP4 0.0.0.0\r\na=recvonly\r\na=extmap:1 urn:ietf:params:rtp-hdrext:ssrc-audio-level\r\na=extmap:2/recvonly urn:ietf:params:rtp-hdrext:csrc-audio-level\r\na=extmap:3 urn:ietf:params:rtp-hdrext:sdes:mid\r\na=fmtp:109 maxplaybackrate=48000;stereo=1;useinbandfec=1\r\na=fmtp:101 0-15\r\na=ice-pwd:0123456789abcdef0123456789abcdef\r\na=ice-ufrag:abcd1234\r\na=mid:0\r\na=rtcp-mux\r\na=rtpmap:109 opus/48000/2\r\na=rtpmap:9 G722/8000/1\r\na=rtpmap:0 PCMU/8000\r\na=rtpmap:8 PCMA/8000\r\na=rtpmap:101 telephone-event/8000\r\na=setup:actpass\r\n\
         m=video 9 UDP/TLS/RTP/SAVPF 120 124 121 125 126 127 97 98 123 122 45 46\r\nc=IN IP4 0.0.0.0\r\na=recvonly\r\na=extmap:3 urn:ietf:params:rtp-hdrext:sdes:mid\r\na=extmap:4 http://www.webrtc.org/experiments/rtp-hdrext/abs-send-time\r\na=fmtp:126 profile-level-id=42e01f;level-asymmetry-allowed=1;packetization-mode=1\r\na=fmtp:97 profile-level-id=42e01f;level-asymmetry-allowed=1\r\na=fmtp:120 max-fs=12288;max-fr=60\r\na=fmtp:124 apt=120\r\na=fmtp:121 max-fs=12288;max-fr=60\r\na=fmtp:125 apt=121\r\na=fmtp:127 apt=126\r\na=fmtp:98 apt=97\r\na=fmtp:123 profile-id=0\r\na=fmtp:122 apt=123\r\na=fmtp:45 level-idx=9;profile=0;tier=0\r\na=fmtp:46 apt=45\r\na=ice-pwd:0123456789abcdef0123456789abcdef\r\na=ice-ufrag:abcd1234\r\na=mid:1\r\na=rtcp-fb:120 nack\r\na=rtcp-fb:120 nack pli\r\na=rtcp-fb:120 ccm fir\r\na=rtcp-fb:126 nack\r\na=rtcp-fb:126 nack pli\r\na=rtcp-fb:45 nack\r\na=rtcp-fb:45 nack pli\r\na=rtcp-mux\r\na=rtpmap:120 VP8/90000\r\na=rtpmap:124 rtx/90000\r\na=rtpmap:121 VP9/90000\r\na=rtpmap:125 rtx/90000\r\na=rtpmap:126 H264/90000\r\na=rtpmap:127 rtx/90000\r\na=rtpmap:97 H264/90000\r\na=rtpmap:98 rtx/90000\r\na=rtpmap:123 VP9/90000\r\na=rtpmap:122 rtx/90000\r\na=rtpmap:45 AV1/90000\r\na=rtpmap:46 rtx/90000\r\na=setup:actpass\r\n"
    );
    let session = handle.offer(offer).await.unwrap_or_else(|s| panic!("status {s}"));
    assert_eq!(pts(&session.sdp, "AV1/90000"), [45], "{}", session.sdp);
    assert!(session.sdp.contains("level-idx=9"), "{}", session.sdp);
    assert!(session.sdp.lines().any(|l| l.starts_with("m=video") && !l.starts_with("m=video 0 ")), "{}", session.sdp);
}

#[tokio::test]
async fn h265_and_av1_streams_reach_a_viewer_unchanged_from_their_keyframe_starts() {
    for codec in [Codec::H265, Codec::Av1] {
        let hub = hub();
        let handle = hub.media.handle();
        handle.on_air(Some(codec));
        let (mut client, session) = hub.viewer(Wants::media()).await;
        let wanted = pts(&session.sdp, if codec == Codec::H265 { "H265/90000" } else { "AV1/90000" });
        assert_eq!(wanted.len(), 1, "{codec:?}: {}", session.sdp);
        let (mut video, mut audio) = (Ffmpeg::video(hub.ports, 1), Ffmpeg::audio(hub.ports, 2));
        play(&mut video, &mut audio, codec, 0, 3, false).await;
        play(&mut video, &mut audio, codec, 99, 1, true).await;
        play(&mut video, &mut audio, codec, 132, 2, false).await;
        let got: Vec<Rx> = client.packets_for(Duration::from_millis(600)).await.into_iter().filter(|p| p.pt == wanted[0]).collect();
        let key = key_frame(codec);
        assert_eq!(got.first().map(|p| &p.payload), Some(&key[0]), "{codec:?} starts at the keyframe");
        assert_eq!(got.len(), key.len() + 2, "{codec:?}: its packets as they came, none before the keyframe");
        assert_eq!(got.iter().map(|p| p.payload.clone()).collect::<Vec<_>>(), [key.clone(), delta_frame(codec), delta_frame(codec)].concat(), "{codec:?}");
    }
}

#[tokio::test]
async fn keyframe_requests_are_one_a_second_however_many_viewers_ask() {
    let mut hub = hub();
    let handle = hub.media.handle();
    handle.on_air(Some(Codec::H264));
    // When each keyframe is asked, on a thread of its own: how long the joins take depends on what else
    // the PC does, so the test measures the second instead of taking it for granted.
    let mut commands = std::mem::replace(&mut hub.commands, mpsc::unbounded_channel().1);
    let times = Arc::new(std::sync::Mutex::new(Vec::<(Instant, Command)>::new()));
    let kept = times.clone();
    std::thread::spawn(move || {
        while let Some(command) = commands.blocking_recv() {
            kept.lock().unwrap().push((Instant::now(), command));
        }
    });
    // Three Viewers join at once, and PLIs come besides: one keyframe now, one when the second is over.
    let mut viewers = Vec::new();
    for _ in 0..3 {
        viewers.push(hub.viewer(Wants::media()).await.0);
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    viewers[0].pli();
    viewers[1].pli();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let (video, mut audio) = (Ffmpeg::video(hub.ports, 1), Ffmpeg::audio(hub.ports, 1));
    let mut video = video;
    // The PLI needs the video's SSRC: a packet reaches the client before it can ask.
    play(&mut video, &mut audio, Codec::H264, 0, 2, true).await;
    viewers[0].pli();
    viewers[1].pli();
    tokio::time::sleep(Duration::from_millis(150)).await;
    let asking = Instant::now();
    tokio::time::sleep(keyframe::MIN_INTERVAL + Duration::from_millis(500)).await;
    let times = times.lock().unwrap();
    assert!(times.iter().all(|(_, command)| *command == Command::Keyframe), "{times:?}");
    let gaps: Vec<Duration> = times.windows(2).map(|w| w[1].0 - w[0].0).collect();
    // A little less than the interval: the thread may see one late and the next at once.
    assert!(gaps.iter().all(|gap| *gap >= keyframe::MIN_INTERVAL - Duration::from_millis(100)), "never two within a second, whoever asks: {gaps:?}");
    // One at once and one for all that waited (three joins and four PLIs), when they asked within a
    // second; one more for each second they took beyond it. Nothing is left waiting after them.
    let seconds = (asking - times[0].0).as_secs() as usize;
    assert!((2..=2 + seconds).contains(&times.len()), "{} keyframes in {seconds} s of asking: {gaps:?}", times.len());
}

#[tokio::test]
async fn one_viewer_asking_without_pause_doesnt_get_a_keyframe_a_second_and_a_new_one_gets_its_first() {
    let mut hub = hub();
    hub.media.handle().on_air(Some(Codec::H264));
    let (rude, _) = hub.viewer(Wants::media()).await;
    let joined = tokio::time::timeout(WAIT, hub.commands.recv()).await.expect("its first keyframe is asked for");
    assert_eq!(joined, Some(Command::Keyframe));
    let (mut video, mut audio) = (Ffmpeg::video(hub.ports, 1), Ffmpeg::audio(hub.ports, 2));
    // The PLI needs the video's SSRC: a packet reaches the client before it can ask.
    play(&mut video, &mut audio, Codec::H264, 0, 2, true).await;
    let asking = Instant::now();
    while asking.elapsed() < Duration::from_secs(6) {
        rude.pli();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // Those of its PLIs at about 0, 1 and 3 s (the next is at 7 s); at one a second they are 5 or 6.
    let asked = hub.keyframes();
    assert!((1..=4).contains(&asked), "{asked} keyframes in 6 s of one Viewer's PLIs");
    let (_new, _) = hub.viewer(Wants::media()).await;
    let heard = tokio::time::timeout(keyframe::MIN_INTERVAL * 2, hub.commands.recv()).await.expect("a new Viewer's first keyframe doesn't wait for the other's");
    assert_eq!(heard, Some(Command::Keyframe));
}

/// The sender reports tie audio and video to one wall clock: a video frame and an audio packet
/// of the same media instant have the same wall clock in both reports, within a few ms, though each
/// stream's timestamps start at a random value and the keyframes' packets come late and bunched.
#[tokio::test]
async fn sender_reports_keep_audio_and_video_on_one_wall_clock() {
    let hub = hub();
    let handle = hub.media.handle();
    handle.on_air(Some(Codec::H264));
    let (mut client, session) = hub.viewer(Wants::media()).await;
    let (h264, opus) = (pts(&session.sdp, "H264/90000"), pts(&session.sdp, "opus/48000/2")[0]);
    let (mut video, mut audio) = (Ffmpeg::video(hub.ports, 0xdead_beef), Ffmpeg::audio(hub.ports, 0x0bad_f00d));
    // 6 s at 30 fps with 20 ms Opus beside; each second's keyframe goes 30 ms late, in one burst. Each
    // frame's last byte says which it is.
    let t0 = tokio::time::Instant::now();
    for frame in 0..180u64 {
        let ms = frame * 33;
        let key = frame % 30 == 0;
        tokio::time::sleep_until(t0 + Duration::from_millis(ms + if key { 30 } else { 0 })).await;
        let mut payloads = if key { key_frame(Codec::H264) } else { delta_frame(Codec::H264) };
        payloads.last_mut().unwrap().push(frame as u8);
        for (n, payload) in payloads.iter().enumerate() {
            video.send(ms, n + 1 == payloads.len(), payload);
        }
        audio.send(ms, false, &[0xfc, 1, frame as u8]);
    }
    let (mut video_ts, mut audio_ts) = (None, None);
    let mut reports = Vec::new();
    let end = tokio::time::Instant::now() + Duration::from_millis(500);
    loop {
        tokio::select! {
            Some(p) = client.rtp.recv() => {
                // Frame 120: the same media instant (3960 ms) in both streams.
                if h264.contains(&p.pt) && p.payload.last() == Some(&120) { video_ts = Some(p.ts); }
                if p.pt == opus && p.payload.last() == Some(&120) { audio_ts = Some(p.ts); }
            }
            Some(sr) = client.srs.recv() => reports.push(sr),
            _ = tokio::time::sleep_until(end) => break,
        }
    }
    let wall = |hz: u32, ts: u32| {
        let sr = reports.iter().rev().find(|sr| sr.hz == hz).copied().unwrap_or_else(|| panic!("a {hz} Hz sender report in {reports:?}"));
        sr.ntp + f64::from(ts.wrapping_sub(sr.rtp as u32) as i32) / f64::from(hz)
    };
    let (v, a) = (wall(90_000, video_ts.expect("frame 120's video")), wall(48_000, audio_ts.expect("frame 120's audio")));
    let skew_ms = (v - a).abs() * 1000.0;
    assert!(skew_ms < 15.0, "the same instant is {skew_ms:.1} ms apart in the two reports");
}

/// The candidates a peer offers, read off its answer: the host ones on this PC's addresses, the
/// server-reflexive one from STUN and the Mapped path's public address.
#[tokio::test]
async fn the_answer_offers_the_lan_the_mapped_and_the_stun_derived_addresses_on_the_one_port() {
    let seen = std::net::SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 7), 40000);
    let settings = Settings {
        port: 0,
        loopback: false,
        stun: vec![crate::reach::stand_ins::stun(seen).await],
        local: || vec![IpAddr::V4(Ipv4Addr::LOCALHOST), IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10)), "2001:db8::10".parse().unwrap()],
        public: || Some(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 9))),
    };
    let hub = hub_with(settings, None);
    let handle = hub.media.handle();
    handle.on_air(Some(Codec::H264));
    let port = hub.media.port();
    let mut answer = String::new();
    // The STUN answer arrives a moment after the start: offers until the candidate is in one.
    for _ in 0..50 {
        answer = handle.offer(Offer::new(Wants::media()).await.sdp).await.expect("an answer").sdp;
        if answer.contains("203.0.113.7") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    for candidate in [
        format!("127.0.0.1 {port} typ host"),
        format!("192.0.2.10 {port} typ host"),
        format!("2001:db8::10 {port} typ host"),
        "203.0.113.7 40000 typ srflx".to_string(),
        format!("198.51.100.9 {port} typ srflx"),
    ] {
        assert!(answer.contains(&candidate), "no {candidate:?} in\n{answer}");
    }
    assert_eq!(answer.lines().filter(|l| l.starts_with("a=candidate:") && l.contains("typ host")).count(), 3, "one host candidate per address, one port: {answer}");
}

/// `start` in the App as shipped, on every interface: tests/interfaces.rs.
#[tokio::test]
async fn it_binds_the_interfaces_it_is_given_and_start_gives_it_this_process_s() {
    let settings = Settings { loopback: false, ..Settings::loopback() };
    for on in [Interfaces::Every, Interfaces::Loopback] {
        // Windows would ask for a Firewall rule for this very test.
        if cfg!(windows) && on == Interfaces::Every {
            continue;
        }
        let (commands, _heard) = mpsc::unbounded_channel();
        let media = Media::start_on(on, settings.clone(), Ingest::bind().unwrap(), None, commands).unwrap();
        assert_eq!(media.addr.ip(), IpAddr::V4(on.v4()), "{on:?}");
    }
    assert_eq!(hub_with(settings, None).media.addr.ip(), IpAddr::V4(Interfaces::here().v4()), "start");
}

/// IPv6 on the same UDP port as IPv4: a Viewer on `::1` connects and gets the stream. Where the PC
/// has no IPv6, the hub has no IPv6 socket and the test has nothing to prove.
#[tokio::test]
async fn a_viewer_over_ipv6_connects_to_the_same_port_and_gets_the_stream() {
    if std::net::UdpSocket::bind("[::1]:0").is_err() {
        eprintln!("skipped: no IPv6 on this PC");
        return;
    }
    let settings = Settings { port: 0, loopback: false, stun: Vec::new(), local: || vec!["::1".parse().unwrap()], public: || None };
    let hub = hub_with(settings, None);
    let handle = hub.media.handle();
    handle.on_air(Some(Codec::H264));
    let wants = Wants { ip: "::1".parse().unwrap(), ..Wants::media() };
    let offer = Offer::new(wants).await;
    let session = handle.offer(offer.sdp.clone()).await.expect("an answer");
    assert!(session.sdp.contains(&format!("::1 {} typ host", hub.media.port())), "{}", session.sdp);
    let mut client = offer.answered(&session.sdp);
    client.connected().await;
    let h264 = pts(&session.sdp, "H264/90000");
    let (mut video, mut audio) = (Ffmpeg::video(hub.ports, 1), Ffmpeg::audio(hub.ports, 2));
    play(&mut video, &mut audio, Codec::H264, 0, 3, true).await;
    let got = client.packets_for(Duration::from_millis(400)).await;
    assert_eq!(got.iter().filter(|p| h264.contains(&p.pt)).count(), key_frame(Codec::H264).len() + 2, "the stream, over IPv6");
}

/// Another program has the hub's port on IPv6 only: the hub serves on IPv4 and offers no IPv6 address,
/// this PC's or the Path's, and the IPv6 path isn't one to try.
#[tokio::test]
async fn with_its_ipv6_port_taken_the_hub_offers_no_ipv6_address_and_the_reach_is_told() {
    if std::net::UdpSocket::bind("[::1]:0").is_err() {
        eprintln!("skipped: no IPv6 on this PC");
        return;
    }
    let settings = Settings { port: 0, loopback: false, stun: Vec::new(), local: || vec![IpAddr::V4(Ipv4Addr::LOCALHOST), "2001:db8::10".parse().unwrap()], public: || Some("2001:db8::11".parse().unwrap()) };
    let (_events, from_session) = mpsc::unbounded_channel();
    let room = Room::start(from_session, mpsc::unbounded_channel().0);
    let network = crate::network::Network::start(0, room).await.unwrap();
    assert!(network.on_ipv6());
    let free = hub_with(settings.clone(), None);
    assert!(crate::reach::Ports::of(&network, &free.media).ipv6, "both on IPv6");

    // The port is free on IPv4, or the hub would take another.
    let (taken, port) = loop {
        let taken = std::net::UdpSocket::bind("[::1]:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        if std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, port)).is_ok() {
            break (taken, port);
        }
    };
    let hub = hub_with(Settings { port, ..settings }, None);
    assert_eq!(hub.media.port(), port);
    assert!(!crate::reach::Ports::of(&network, &hub.media).ipv6, "the listener is, the hub isn't");
    let handle = hub.media.handle();
    handle.on_air(Some(Codec::H264));
    let answer = handle.offer(Offer::new(Wants::media()).await.sdp).await.expect("an answer").sdp;
    assert!(answer.contains(&format!("127.0.0.1 {port} typ host")), "{answer}");
    assert!(!answer.contains("2001:db8::"), "an address nothing answers on: {answer}");
    drop(taken);
}

#[tokio::test]
async fn a_viewer_that_joins_in_the_middle_of_a_sliced_keyframe_waits_for_the_next_one() {
    let hub = hub();
    hub.media.handle().on_air(Some(Codec::H264));
    let mut video = Ffmpeg::video(hub.ports, 5);
    // libopenh264's `-slices 4`: each slice of the keyframe is an IDR unit. Two go out before anyone is there.
    let slices = [vec![0x67, 1, 2, 3], vec![0x68, 4, 5], vec![0x65, 1], vec![0x65, 2], vec![0x65, 3], vec![0x65, 4]];
    slices[..4].iter().for_each(|s| video.send(0, false, s));
    let (mut client, session) = hub.viewer(Wants::media()).await;
    let h264 = pts(&session.sdp, "H264/90000");
    video.send(0, false, &slices[4]);
    video.send(0, true, &slices[5]);
    tokio::time::sleep(Duration::from_millis(33)).await;
    for (i, s) in slices.iter().enumerate() {
        video.send(33, i == slices.len() - 1, s);
    }
    let got: Vec<Vec<u8>> = client.packets_for(Duration::from_millis(500)).await.into_iter().filter(|p| h264.contains(&p.pt)).map(|p| p.payload).collect();
    assert_eq!(got, slices, "the next keyframe, whole, and nothing of the one it came in on");
}

#[tokio::test]
async fn a_keyframe_with_no_parameter_sets_gets_them_from_the_hub_and_one_with_them_gets_none() {
    // NVENC with the global header: the IDR comes alone and SPS and PPS stay in the Replay's header.
    let sets = vec![vec![0x67, 1, 2, 3], vec![0x68, 4, 5]];
    let hub = hub();
    let handle = hub.media.handle();
    handle.on_air(Some(Codec::H264));
    handle.parameter_sets(sets.clone());
    let (mut client, session) = hub.viewer(Wants::media()).await;
    let h264 = pts(&session.sdp, "H264/90000");
    let (mut video, mut audio) = (Ffmpeg::video(hub.ports, 5), Ffmpeg::audio(hub.ports, 6));
    for (i, ms) in [0u64, 33, 66].into_iter().enumerate() {
        // The Viewer's first key start is the second frame, the IDR alone.
        let frame = if i == 1 { vec![vec![0x65, 9, 9, 9]] } else { delta_frame(Codec::H264) };
        video.send(ms, true, &frame[0]);
        audio.send(ms, false, &[0xfc, 0xff, 0xfe]);
        tokio::time::sleep(Duration::from_millis(33)).await;
    }
    let got: Vec<Vec<u8>> = client.packets_for(Duration::from_millis(500)).await.into_iter().filter(|p| h264.contains(&p.pt)).map(|p| p.payload).collect();
    assert_eq!(got, [sets.clone(), vec![vec![0x65, 9, 9, 9]], delta_frame(Codec::H264)].concat(), "SPS and PPS right before the IDR, then the frames");
    // And before each later IDR too: a Viewer that lost the first would never decode another.
    video.send(100, true, &[0x65, 4, 4]);
    let got: Vec<Vec<u8>> = client.packets_for(Duration::from_millis(300)).await.into_iter().filter(|p| h264.contains(&p.pt)).map(|p| p.payload).collect();
    assert_eq!(got, [sets.clone(), vec![vec![0x65, 4, 4]]].concat(), "every keyframe has them");

    // A keyframe that carries its own sets is forwarded as it came: nothing added.
    let (mut other, session) = hub.viewer(Wants::media()).await;
    let h264 = pts(&session.sdp, "H264/90000");
    play(&mut video, &mut audio, Codec::H264, 200, 2, true).await;
    let got: Vec<Vec<u8>> = other.packets_for(Duration::from_millis(400)).await.into_iter().filter(|p| h264.contains(&p.pt)).map(|p| p.payload).collect();
    assert_eq!(got, [key_frame(Codec::H264), delta_frame(Codec::H264)].concat());

    // A run that starts clears them: the next IDR alone goes as it is.
    handle.parameter_sets(Vec::new());
    let (mut last, session) = hub.viewer(Wants::media()).await;
    let h264 = pts(&session.sdp, "H264/90000");
    video.send(400, true, &[0x65, 8, 8]);
    tokio::time::sleep(Duration::from_millis(33)).await;
    video.send(433, true, &delta_frame(Codec::H264)[0]);
    let got: Vec<Vec<u8>> = last.packets_for(Duration::from_millis(400)).await.into_iter().filter(|p| h264.contains(&p.pt)).map(|p| p.payload).collect();
    assert_eq!(got, vec![vec![0x65, 8, 8], delta_frame(Codec::H264)[0].clone()]);
}

/// A sender report as FFmpeg's `rtp` muxer sends it (RTCP type 200): it has the shape of an RTP header
/// with the marker bit set, so its SSRC reads as a timestamp.
fn sender_report(ssrc: u32) -> Vec<u8> {
    let mut p = vec![0x80, 200, 0, 6];
    p.extend(ssrc.to_be_bytes());
    p.extend([0xe7, 0x11, 0x22, 0x33, 0, 0, 0, 0]);
    p.extend(1000u32.to_be_bytes());
    p.extend(5u32.to_be_bytes());
    p.extend(900u32.to_be_bytes());
    p
}

#[tokio::test]
async fn rtcp_on_an_ingest_port_is_no_media_and_a_second_sender_is_not_the_stream() {
    let hub = hub();
    hub.media.handle().on_air(Some(Codec::H264));
    let (mut client, session) = hub.viewer(Wants::media()).await;
    let (h264, opus) = (pts(&session.sdp, "H264/90000"), pts(&session.sdp, "opus/48000/2"));
    let (mut video, mut audio) = (Ffmpeg::video(hub.ports, 0xdead_0000), Ffmpeg::audio(hub.ports, 0x1234_5678));
    // The video's report lands on the audio port (FFmpeg sends RTCP to the RTP port plus one, and the two
    // ports can be neighbours), before any audio and again in the middle of it.
    let rtcp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    for port in [hub.ports.audio, hub.ports.video] {
        rtcp.send_to(&sender_report(0xFF00_0001), (Ipv4Addr::LOCALHOST, port)).unwrap();
    }
    play(&mut video, &mut audio, Codec::H264, 0, 4, true).await;
    for port in [hub.ports.audio, hub.ports.video] {
        rtcp.send_to(&sender_report(0xFF00_0001), (Ipv4Addr::LOCALHOST, port)).unwrap();
    }
    // Another process on this PC with a valid packet of its own: not the stream FFmpeg opened.
    let mut intruder = Ffmpeg::audio(hub.ports, 0x0bad_0000);
    intruder.send(0, false, &[0xde, 0xad]);
    let mut intruder_video = Ffmpeg::video(hub.ports, 0x0bad_0000);
    intruder_video.send(0, true, &[0x65, 0xde, 0xad]);
    play(&mut video, &mut audio, Codec::H264, 132, 4, false).await;
    let got = client.packets_for(Duration::from_millis(600)).await;
    let audio_packets: Vec<&Rx> = got.iter().filter(|p| p.pt == opus[0]).collect();
    assert_eq!(audio_packets.len(), 8, "the eight Opus packets FFmpeg sent, no report, no intruder: {audio_packets:?}");
    assert!(audio_packets.iter().all(|p| p.payload == [0xfc, 0xff, 0xfe]));
    let video_packets: Vec<&Rx> = got.iter().filter(|p| h264.contains(&p.pt)).collect();
    assert_eq!(video_packets.len(), 3 + 3 + 4, "the keyframe's three packets and the seven frames after it: {video_packets:?}");
    assert!(video_packets.iter().all(|p| p.payload[..] != [0x65, 0xde, 0xad]));
    // The audio's timestamps went 20 ms to 20 ms from FFmpeg's own: a report's SSRC taken for a timestamp would show.
    let step = |w: &[&Rx]| w[1].ts.wrapping_sub(w[0].ts);
    assert!(audio_packets.windows(2).all(|w| step(w) < 48_000 / 2), "no jump in the audio clock: {audio_packets:?}");
}

#[tokio::test]
async fn a_panic_in_the_hub_starts_it_again_and_tells_the_session() {
    let mut hub = hub();
    let handle = hub.media.handle();
    handle.on_air(Some(Codec::H264));
    let (_before, _) = hub.viewer(Wants::media()).await;
    // Nothing runs this for the Viewers' sake: the loop panics (a str0m bug on an offer, say).
    handle.boom();
    let told = loop {
        match tokio::time::timeout(WAIT, hub.commands.recv()).await.expect("the session is told in time").expect("the session's channel is open") {
            Command::MediaStopped(why) => break why,
            Command::Keyframe => {}
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(told, "the hub's loop panicked");
    // The new hub answers: it knows nothing is on air until the session starts the Stream over...
    assert_eq!(handle.offer(Offer::new(Wants::media()).await.sdp).await.unwrap_err(), 404, "the new hub, with nothing on air");
    handle.on_air(Some(Codec::H264));
    // ...and then serves a Viewer again, from the same ingest ports.
    let (mut client, session) = hub.viewer(Wants::media()).await;
    let h264 = pts(&session.sdp, "H264/90000");
    let (mut video, mut audio) = (Ffmpeg::video(hub.ports, 9), Ffmpeg::audio(hub.ports, 10));
    play(&mut video, &mut audio, Codec::H264, 0, 4, true).await;
    let got: Vec<Rx> = client.packets_for(Duration::from_millis(500)).await.into_iter().filter(|p| h264.contains(&p.pt)).collect();
    assert_eq!(got.len(), 3 + 3, "the keyframe and the frames after it reach the Viewer of the new hub: {got:?}");
}

#[test]
fn rtcp_is_told_from_rtp_by_its_packet_type() {
    use rtp::{is_rtcp, parse, pt_and_ssrc};
    for kind in 200..=204u8 {
        let mut p = sender_report(1);
        p[1] = kind;
        assert!(is_rtcp(&p) && parse(&p).is_none(), "type {kind}");
    }
    let rtp_packet = |pt: u8, marker: bool| {
        let mut p = vec![0x80, pt | if marker { 0x80 } else { 0 }, 0, 1, 0, 0, 0, 2, 0xff, 0, 0, 1];
        p.push(0x41);
        p
    };
    for (pt, marker) in [(96, false), (96, true), (97, true), (111, false), (127, true)] {
        let p = rtp_packet(pt, marker);
        assert!(!is_rtcp(&p) && parse(&p).is_some(), "pt {pt} marker {marker}");
    }
    assert_eq!(pt_and_ssrc(&rtp_packet(97, true)), Some((97, 0xff00_0001)));
}
