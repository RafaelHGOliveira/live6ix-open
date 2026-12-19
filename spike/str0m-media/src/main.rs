//! Throwaway spike of issue #74 (parent spec #72): can str0m 0.26.0 replace MediaMTX in-process?
//!
//! FFmpeg's `rtp` muxer sends one video and one Opus RTP stream over loopback UDP. This process reads
//! both, and fans the RTP packets out, unchanged but for the sequence numbers and payload types, to
//! any number of browsers whose WHEP-style offers arrive on `POST /whep`. Every viewer is one str0m
//! `Rtc` in RTP mode (no depacketizing, no repacketizing), all driven by one task on one UDP socket,
//! as `app-core/src/channel.rs` does for the Punched path's data channel.
//!
//! `GET /stats` reports what the server saw; the viewer page reports what the browser saw.
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::Router;
use str0m::bwe::Bitrate;
use str0m::change::SdpOffer;
use str0m::format::{Codec, FormatParams};
use str0m::media::Frequency;
use str0m::media::{MediaKind, Mid};
use str0m::net::{Protocol, Receive};
use str0m::rtp::{RtpWrite, SeqNo, Ssrc};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc};
use tokio::net::UdpSocket;
use tokio::sync::{broadcast, mpsc, oneshot};

// ---------------------------------------------------------------------------------------------
// Ingest: FFmpeg's RTP over loopback UDP.

/// One RTP packet of FFmpeg's, header parsed, payload kept as is.
struct Pkt {
    video: bool,
    ts: u32,
    marker: bool,
    payload: Arc<[u8]>,
    /// First packet of a keyframe (parameter sets or IRAP start / AV1 new coded video sequence).
    key: bool,
    at: Instant,
}

fn parse_rtp(b: &[u8]) -> Option<(bool, u32, &[u8])> {
    if b.len() < 12 || b[0] >> 6 != 2 {
        return None;
    }
    let mut off = 12 + 4 * (b[0] & 0x0f) as usize;
    if b[0] & 0x10 != 0 {
        let words = u16::from_be_bytes([*b.get(off + 2)?, *b.get(off + 3)?]) as usize;
        off += 4 + 4 * words;
    }
    let mut end = b.len();
    if b[0] & 0x20 != 0 {
        end = end.checked_sub(*b.last()? as usize)?;
    }
    if off >= end {
        return None;
    }
    Some((b[1] & 0x80 != 0, u32::from_be_bytes([b[4], b[5], b[6], b[7]]), &b[off..end]))
}

/// Whether this packet starts a keyframe a new viewer can join at.
/// `profile`, `level-idx` and `tier` of the first AV1 payload type of an offer (the RFC's defaults 0, 5, 0).
fn av1_params(sdp: &str) -> (u8, u8, u8) {
    let lines: Vec<&str> = sdp.lines().map(str::trim).collect();
    let Some(pt) = lines.iter().find_map(|l| l.strip_prefix("a=rtpmap:").filter(|r| r.contains(" AV1/")).and_then(|r| r.split(' ').next())) else { return (0, 5, 0) };
    let fmtp = lines.iter().find_map(|l| l.strip_prefix("a=fmtp:").and_then(|r| r.strip_prefix(pt)).map(|r| r.trim().to_string())).unwrap_or_default();
    let get = |k: &str, d: u8| fmtp.split(';').find_map(|kv| kv.trim().strip_prefix(k).and_then(|v| v.strip_prefix('=')).and_then(|v| v.parse().ok())).unwrap_or(d);
    (get("profile", 0), get("level-idx", 5), get("tier", 0))
}

/// Whether this packet starts a keyframe a new viewer can join at.
fn key_start(codec: Codec, p: &[u8]) -> bool {
    let be16 = |i: usize| p.get(i..i + 2).map(|s| u16::from_be_bytes([s[0], s[1]]) as usize);
    match codec {
        // 7 SPS, 5 IDR; 24 STAP-A (look inside); 28 FU-A (start bit and an IDR).
        Codec::H264 => match p[0] & 0x1f {
            24 => {
                let mut i = 1;
                while let Some(size) = be16(i) {
                    if p.get(i + 2).is_some_and(|n| matches!(n & 0x1f, 5 | 7)) {
                        return true;
                    }
                    i += 2 + size;
                }
                false
            }
            28 => p.get(1).is_some_and(|f| f & 0x80 != 0 && f & 0x1f == 5),
            n => matches!(n, 5 | 7),
        },
        // 32 VPS, 16..=21 IRAP; 48 AP; 49 FU.
        Codec::H265 => match (p[0] >> 1) & 0x3f {
            48 => {
                let mut i = 2;
                while let Some(size) = be16(i) {
                    if p.get(i + 2).is_some_and(|n| matches!((n >> 1) & 0x3f, 32 | 16..=21)) {
                        return true;
                    }
                    i += 2 + size;
                }
                false
            }
            49 => p.get(2).is_some_and(|f| f & 0x80 != 0 && matches!(f & 0x3f, 16..=21)),
            t => matches!(t, 32 | 16..=21),
        },
        // Aggregation header: Z|Y|W W|N|...; N = first packet of a new coded video sequence.
        Codec::Av1 => p[0] & 0x08 != 0,
        _ => false,
    }
}

#[derive(Default)]
struct Ingest {
    video_pkts: AtomicU64,
    video_bytes: AtomicU64,
    audio_pkts: AtomicU64,
    key_starts: AtomicU64,
    /// ms since start of the last keyframe start, and the longest/sum of gaps between them.
    last_key_ms: AtomicU64,
    gap_sum_ms: AtomicU64,
    gap_max_ms: AtomicU64,
}

async fn ingest(port: u16, video: bool, codec: Codec, tx: broadcast::Sender<Arc<Pkt>>, st: Arc<Ingest>, t0: Instant) {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, port)).await.expect("bind ingest port");
    let mut buf = vec![0u8; 2048];
    loop {
        let Ok((n, _)) = socket.recv_from(&mut buf).await else { continue };
        let Some((marker, ts, payload)) = parse_rtp(&buf[..n]) else { continue };
        let at = Instant::now();
        let key = video && key_start(codec, payload);
        if video {
            st.video_pkts.fetch_add(1, Relaxed);
            st.video_bytes.fetch_add(n as u64, Relaxed);
            if key {
                let now = at.duration_since(t0).as_millis() as u64;
                let last = st.last_key_ms.swap(now, Relaxed);
                st.key_starts.fetch_add(1, Relaxed);
                if last != 0 && now.saturating_sub(last) > 50 {
                    // Several packets of one keyframe all start with a parameter set: count one gap per frame.
                    let gap = now - last;
                    st.gap_sum_ms.fetch_add(gap, Relaxed);
                    st.gap_max_ms.fetch_max(gap, Relaxed);
                }
            }
        } else {
            st.audio_pkts.fetch_add(1, Relaxed);
        }
        let _ = tx.send(Arc::new(Pkt { video, ts, marker, payload: payload.into(), key, at }));
    }
}

// ---------------------------------------------------------------------------------------------
// Viewers.

#[derive(Clone)]
struct Cfg {
    codec: Codec,
    bwe_kbps: Option<u64>,
    port: u16,
    lan: IpAddr,
    start: Instant,
}

struct NewPeer {
    sdp: String,
    reply: oneshot::Sender<Result<String, String>>,
}

#[derive(Default, Clone)]
struct PeerStat {
    id: u64,
    connected: bool,
    pt_video: u8,
    fmtp: String,
    connect_to_first_video_ms: Option<u64>,
    video_pkts: u64,
    audio_pkts: u64,
    skipped_before_key: u64,
    pli: u64,
    fir: u64,
    lagged: u64,
    dropped: u64,
    bwe_kbps: Option<u64>,
}

struct Peer {
    rtc: Rtc,
    stat: PeerStat,
    mid_v: Option<Mid>,
    mid_a: Option<Mid>,
    v: Option<(Ssrc, str0m::media::Pt)>,
    a: Option<(Ssrc, str0m::media::Pt)>,
    vseq: u64,
    aseq: u64,
    gated: bool,
    connected_at: Option<Instant>,
    rng: u64,
}

#[derive(Default)]
struct Shared {
    ingest: Arc<Ingest>,
    peers: Mutex<Vec<PeerStat>>,
    /// Keyframe requests that reached the server (PLI/FIR from a viewer, a viewer joining, a lag).
    key_requests: AtomicU64,
    key_request_reasons: Mutex<Vec<(u64, String)>>,
    reports: Mutex<Option<std::fs::File>>,
    /// Network loss injected on a viewer's media datagrams, in tenths of a percent (POST /loss).
    loss_permille: AtomicU64,
}

impl Peer {
    fn new(sdp: &str, cfg: &Cfg, id: u64) -> Result<(Peer, String), String> {
        let sdp: String = sdp.lines().filter(|l| !(l.starts_with("a=candidate") && l.contains(".local"))).map(|l| format!("{l}\r\n")).collect();
        let offer = SdpOffer::from_sdp_string(&sdp).map_err(|e| format!("offer: {e}"))?;
        let mut b = Rtc::builder().set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags())).set_rtp_mode(true).clear_codecs().enable_opus(true, false);
        b = match cfg.codec {
            Codec::H264 => b.enable_h264(true),
            Codec::H265 => b.enable_h265(true),
            Codec::Av1 => {
                // str0m 0.26.0 matches AV1 `level-idx` exactly (its own TODO: "less or equal"), and its default is 5:
                // Firefox offers 9 and its m-line would be rejected. Take profile/level/tier from the offer instead.
                let (profile, level_idx, tier) = av1_params(&sdp);
                b.codec_config().add_config(45.into(), Some(46.into()), Codec::Av1, Frequency::NINETY_KHZ, None, FormatParams { profile: Some(profile), level_idx: Some(level_idx), tier: Some(tier), ..Default::default() });
                b
            }
            _ => b,
        };
        if let Some(k) = cfg.bwe_kbps {
            b = b.enable_bwe(Some(Bitrate::kbps(k)));
        }
        let mut rtc = b.build(Instant::now());
        for ip in [cfg.lan, IpAddr::V4(Ipv4Addr::LOCALHOST)] {
            rtc.add_local_candidate(Candidate::host(SocketAddr::new(ip, cfg.port), "udp").map_err(|e| e.to_string())?);
        }
        let answer = rtc.sdp_api().accept_offer(offer).map_err(|e| format!("accept: {e}"))?;
        let stat = PeerStat { id, ..Default::default() };
        Ok((Peer { rtc, stat, mid_v: None, mid_a: None, v: None, a: None, vseq: 1000, aseq: 2000, gated: true, connected_at: None, rng: 0x9E37_79B9_7F4A_7C15 ^ id }, answer.to_sdp_string()))
    }

    /// Declares the send stream of a newly negotiated m-line, on the PT the answer picked.
    fn declare(&mut self, mid: Mid, kind: MediaKind, cfg: &Cfg) {
        let want = if kind.is_audio() { Codec::Opus } else { cfg.codec };
        let Some(media) = self.rtc.media(mid) else { return };
        let pts = media.remote_pts().to_vec();
        let params = self.rtc.codec_config().params().iter().filter(|p| pts.contains(&p.pt()) && p.spec().codec == want).cloned().collect::<Vec<_>>();
        // H.264: the packetization-mode=1 PT (what FFmpeg's rtp muxer sends), not the mode 0 one.
        let Some(p) = params.iter().find(|p| p.spec().format.packetization_mode == Some(1)).or(params.first()) else {
            eprintln!("peer {}: no PT for {want:?} in {pts:?}", self.stat.id);
            return;
        };
        let (pt, rtx) = (p.pt(), p.resend());
        // accept_offer already made the send stream the answer's a=ssrc lines name (main and RTX): use it.
        let ssrc: Ssrc = match self.rtc.direct_api().stream_tx_by_mid(mid, None) {
            Some(s) => s.ssrc(),
            None => return,
        };
        if kind.is_audio() {
            self.a = Some((ssrc, pt));
            self.mid_a = Some(mid);
        } else {
            self.v = Some((ssrc, pt));
            self.mid_v = Some(mid);
            self.stat.pt_video = *pt;
            self.stat.fmtp = format!("{:?}", p.spec());
        }
        eprintln!("peer {}: {kind:?} mid {mid} pt {pt} rtx {rtx:?} spec {:?}", self.stat.id, p.spec());
    }

    fn event(&mut self, ev: Event, cfg: &Cfg, shared: &Shared) {
        match ev {
            Event::MediaAdded(m) => self.declare(m.mid, m.kind, cfg),
            Event::Connected => {
                self.stat.connected = true;
                self.connected_at = Some(Instant::now());
                self.gated = true;
                if let Some(k) = cfg.bwe_kbps {
                    self.rtc.bwe().set_bitrate(Bitrate::kbps(1000), Bitrate::kbps(k));
                }
                ask_keyframe(shared, format!("peer {} joined", self.stat.id), cfg);
            }
            Event::IceConnectionStateChange(IceConnectionState::Disconnected) => self.rtc.disconnect(),
            Event::KeyframeRequest(k) => {
                match k.kind {
                    str0m::media::KeyframeRequestKind::Pli => self.stat.pli += 1,
                    str0m::media::KeyframeRequestKind::Fir => self.stat.fir += 1,
                }
                ask_keyframe(shared, format!("peer {} {:?}", self.stat.id, k.kind), cfg);
            }
            Event::EgressBitrateEstimate(e) => {
                if let str0m::bwe::BweKind::Twcc { estimate, .. } = e {
                    self.stat.bwe_kbps = Some(estimate.as_u64() / 1000);
                }
            }
            _ => {}
        }
    }

    async fn drive(&mut self, socket: &UdpSocket, cfg: &Cfg, shared: &Shared) -> Instant {
        loop {
            if !self.rtc.is_alive() {
                return Instant::now() + Duration::from_secs(3600);
            }
            match self.rtc.poll_output() {
                Ok(Output::Timeout(at)) => return at,
                Ok(Output::Transmit(t)) => {
                    // Injected loss: media-sized datagrams only (STUN, DTLS and RTCP stay small or rare enough to keep the link up).
                    let loss = shared.loss_permille.load(Relaxed);
                    if loss > 0 && self.stat.connected && t.contents.len() > 300 {
                        self.rng ^= self.rng << 13;
                        self.rng ^= self.rng >> 7;
                        self.rng ^= self.rng << 17;
                        if self.rng % 1000 < loss {
                            self.stat.dropped += 1;
                            continue;
                        }
                    }
                    let _ = socket.send_to(&t.contents, t.destination).await;
                }
                Ok(Output::Event(e)) => self.event(e, cfg, shared),
                Err(_) => self.rtc.disconnect(),
            }
        }
    }

    fn forward(&mut self, p: &Pkt, cfg: &Cfg, shared: &Shared) {
        if !self.stat.connected {
            return;
        }
        let (slot, seq) = if p.video { (self.v, &mut self.vseq) } else { (self.a, &mut self.aseq) };
        let Some((ssrc, pt)) = slot else { return };
        if p.video && self.gated {
            if !p.key {
                self.stat.skipped_before_key += 1;
                return;
            }
            self.gated = false;
            if self.stat.connect_to_first_video_ms.is_none() {
                self.stat.connect_to_first_video_ms = self.connected_at.map(|t| t.elapsed().as_millis() as u64);
            }
        }
        let _ = cfg;
        let _ = shared;
        let w = RtpWrite::new(pt, SeqNo::from(*seq), p.ts, p.at, p.payload.clone()).marker(p.marker).nackable(true);
        *seq += 1;
        if let Some(tx) = self.rtc.direct_api().stream_tx(&ssrc) {
            tx.write_rtp(w);
            if p.video {
                self.stat.video_pkts += 1;
            } else {
                self.stat.audio_pkts += 1;
            }
        }
    }
}

/// The hook where the real design would ask FFmpeg's `-control` channel for a keyframe. The pinned
/// FFmpeg has no such command (only `bitrate`), so the spike counts the request and lets the GOP answer it.
fn ask_keyframe(shared: &Shared, why: String, cfg: &Cfg) {
    shared.key_requests.fetch_add(1, Relaxed);
    let at = cfg.start.elapsed().as_millis() as u64;
    let mut r = shared.key_request_reasons.lock().unwrap();
    r.push((at, why));
    if r.len() > 200 {
        r.remove(0);
    }
}

async fn hub(socket: Arc<UdpSocket>, cfg: Cfg, mut news: mpsc::UnboundedReceiver<NewPeer>, mut rx: broadcast::Receiver<Arc<Pkt>>, shared: Arc<Shared>) {
    let mut peers: Vec<Peer> = Vec::new();
    let mut buf = vec![0u8; 2048];
    let mut next_id = 1u64;
    loop {
        let mut wake = Instant::now() + Duration::from_millis(250);
        for p in peers.iter_mut() {
            wake = wake.min(p.drive(&socket, &cfg, &shared).await);
        }
        peers.retain(|p| p.rtc.is_alive());
        *shared.peers.lock().unwrap() = peers.iter().map(|p| p.stat.clone()).collect();
        tokio::select! {
            r = socket.recv_from(&mut buf) => {
                let Ok((n, source)) = r else { continue };
                let Ok(contents) = (&buf[..n]).try_into() else { continue };
                let base = if source.ip().is_loopback() { SocketAddr::new(Ipv4Addr::LOCALHOST.into(), cfg.port) } else { SocketAddr::new(cfg.lan, cfg.port) };
                let input = Input::Receive(Instant::now(), Receive { proto: Protocol::Udp, source, destination: base, contents });
                if let Some(p) = peers.iter_mut().find(|p| p.rtc.accepts(&input)) && p.rtc.handle_input(input).is_err() {
                    p.rtc.disconnect();
                }
            }
            n = news.recv() => {
                let Some(n) = n else { return };
                let r = Peer::new(&n.sdp, &cfg, next_id).map(|(p, answer)| { next_id += 1; peers.push(p); answer });
                let _ = n.reply.send(r);
            }
            p = rx.recv() => {
                let mut batch = vec![];
                match p {
                    Ok(p) => batch.push(p),
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        for peer in peers.iter_mut() { peer.stat.lagged += n; peer.gated = true; }
                        ask_keyframe(&shared, format!("lagged {n}"), &cfg);
                    }
                    Err(_) => return,
                }
                while let Ok(p) = rx.try_recv() { batch.push(p); }
                for p in batch { for peer in peers.iter_mut() { peer.forward(&p, &cfg, &shared); } }
            }
            _ = tokio::time::sleep_until(wake.into()) => {
                for p in peers.iter_mut() { if p.rtc.is_alive() && p.rtc.handle_input(Input::Timeout(Instant::now())).is_err() { p.rtc.disconnect(); } }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// HTTP: the page, the WHEP-style offer, stats, the page's own reports.

#[derive(Clone)]
struct App {
    news: mpsc::UnboundedSender<NewPeer>,
    shared: Arc<Shared>,
    cfg: Cfg,
}

async fn whep(State(app): State<App>, body: String) -> impl IntoResponse {
    let (reply, wait) = oneshot::channel();
    let _ = app.news.send(NewPeer { sdp: body, reply });
    match wait.await {
        Ok(Ok(answer)) => (StatusCode::CREATED, [(header::CONTENT_TYPE, "application/sdp")], answer),
        Ok(Err(e)) => (StatusCode::BAD_REQUEST, [(header::CONTENT_TYPE, "text/plain")], e),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, [(header::CONTENT_TYPE, "text/plain")], "hub gone".into()),
    }
}

async fn stats(State(app): State<App>) -> impl IntoResponse {
    let i = &app.shared.ingest;
    let keys = i.key_starts.load(Relaxed);
    let peers: Vec<_> = app.shared.peers.lock().unwrap().iter().map(|p| {
        serde_json::json!({
            "id": p.id, "connected": p.connected, "pt_video": p.pt_video, "spec": p.fmtp,
            "connect_to_first_video_ms": p.connect_to_first_video_ms,
            "video_pkts": p.video_pkts, "audio_pkts": p.audio_pkts, "skipped_before_key": p.skipped_before_key,
            "pli": p.pli, "fir": p.fir, "lagged": p.lagged, "loss_dropped": p.dropped, "bwe_kbps": p.bwe_kbps,
        })
    }).collect();
    let reasons: Vec<_> = app.shared.key_request_reasons.lock().unwrap().iter().map(|(t, w)| serde_json::json!([t, w])).collect();
    let body = serde_json::json!({
        "uptime_ms": app.cfg.start.elapsed().as_millis() as u64,
        "cpu_ms": cpu_ms(),
        "ingest": {
            "video_pkts": i.video_pkts.load(Relaxed), "video_bytes": i.video_bytes.load(Relaxed), "audio_pkts": i.audio_pkts.load(Relaxed),
            "key_starts": keys, "gap_max_ms": i.gap_max_ms.load(Relaxed),
        },
        "key_requests": app.shared.key_requests.load(Relaxed),
        "key_request_log": reasons,
        "peers": peers,
    });
    ([(header::CONTENT_TYPE, "application/json")], body.to_string())
}

async fn report(State(app): State<App>, body: String) -> StatusCode {
    use std::io::Write;
    if let Some(f) = app.shared.reports.lock().unwrap().as_mut() {
        let _ = writeln!(f, "{}", body.replace('\n', " "));
    }
    StatusCode::NO_CONTENT
}

async fn loss(State(app): State<App>, body: String) -> StatusCode {
    app.shared.loss_permille.store(body.trim().parse::<u64>().unwrap_or(0), Relaxed);
    StatusCode::NO_CONTENT
}

async fn page() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], include_str!("../viewer.html"))
}

/// Process CPU time (user + kernel), ms.
#[cfg(windows)]
fn cpu_ms() -> u64 {
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct FileTime {
        lo: u32,
        hi: u32,
    }
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn GetProcessTimes(h: isize, c: *mut FileTime, e: *mut FileTime, k: *mut FileTime, u: *mut FileTime) -> i32;
    }
    let (mut c, mut e, mut k, mut u) = (FileTime::default(), FileTime::default(), FileTime::default(), FileTime::default());
    // SAFETY: four valid out-pointers to plain structs; the handle is the pseudo-handle of this process.
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) };
    let t = |f: FileTime| ((f.hi as u64) << 32 | f.lo as u64) / 10_000;
    t(k) + t(u)
}
#[cfg(not(windows))]
fn cpu_ms() -> u64 {
    0
}

fn lan_ip() -> IpAddr {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").expect("bind");
    // No packet is sent: connecting a UDP socket only picks the outgoing interface.
    if s.connect("192.0.2.1:9").is_ok() && let Ok(a) = s.local_addr() {
        return a.ip();
    }
    Ipv4Addr::LOCALHOST.into()
}

fn arg(name: &str) -> Option<String> {
    let a: Vec<String> = std::env::args().collect();
    a.iter().position(|x| x == name).and_then(|i| a.get(i + 1).cloned())
}

#[tokio::main]
async fn main() {
    if std::env::var("RUST_LOG").is_ok() {
        tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::from_default_env()).with_writer(std::io::stderr).init();
    }
    let codec = match arg("--codec").as_deref().unwrap_or("h264") {
        "h264" => Codec::H264,
        "h265" => Codec::H265,
        "av1" => Codec::Av1,
        c => panic!("unknown codec {c}"),
    };
    let video_port: u16 = arg("--video-port").and_then(|v| v.parse().ok()).unwrap_or(5004);
    let audio_port: u16 = arg("--audio-port").and_then(|v| v.parse().ok()).unwrap_or(5006);
    let http: u16 = arg("--http").and_then(|v| v.parse().ok()).unwrap_or(8085);
    let rtc_port: u16 = arg("--rtc-port").and_then(|v| v.parse().ok()).unwrap_or(8191);
    let bwe_kbps = arg("--bwe-kbps").and_then(|v| v.parse().ok());
    let start = Instant::now();
    let cfg = Cfg { codec, bwe_kbps, port: rtc_port, lan: lan_ip(), start };

    let shared = Arc::new(Shared::default());
    if let Some(path) = arg("--reports") {
        *shared.reports.lock().unwrap() = Some(std::fs::File::create(path).expect("reports file"));
    }
    let (tx, rx) = broadcast::channel::<Arc<Pkt>>(8192);
    tokio::spawn(ingest(video_port, true, codec, tx.clone(), shared.ingest.clone(), start));
    tokio::spawn(ingest(audio_port, false, codec, tx, shared.ingest.clone(), start));

    let socket = Arc::new(UdpSocket::bind(("0.0.0.0", rtc_port)).await.expect("bind rtc port"));
    let (news_tx, news_rx) = mpsc::unbounded_channel();
    tokio::spawn(hub(socket, cfg.clone(), news_rx, rx, shared.clone()));

    let app = App { news: news_tx, shared, cfg: cfg.clone() };
    let router = Router::new().route("/", get(page)).route("/whep", post(whep)).route("/stats", get(stats)).route("/report", post(report)).route("/loss", post(loss)).with_state(app);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", http)).await.expect("bind http");
    eprintln!("spike up: codec {codec:?} video udp {video_port} audio udp {audio_port} http {http} rtc udp {rtc_port} lan {}", cfg.lan);
    axum::serve(listener, router).await.unwrap();
}
