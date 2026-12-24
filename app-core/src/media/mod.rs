//! The App's media server (issue #76, spec #72), in-process with str0m: FFmpeg
//! sends the Stream as RTP over loopback UDP (the `rtp` muxer, one port for the video and one for
//! the Opus), and the hub fans those packets out, as they are, to every Viewer's `Rtc`.
//!
//! One UDP port serves every Path (`UDP_PORT`, IPv4 and IPv6): the LAN, Mapped and IPv6 paths'
//! WHEP peers (`Handle::offer`, which the network listener's WHEP route calls) and the Punched
//! path's, whose one peer carries the data channel and the media together (`Handle::punch`,
//! `channel::Link`). The hub lives as long as the App: the Punched path needs its port with
//! nothing on air, and a Restart only changes what the ingest carries.
//!
//! RTP mode, no bandwidth estimation (ADR 0006): str0m forwards FFmpeg's payloads without
//! repacketizing, so nothing depends on its H.265 and AV1 packetizers, and sends each packet when
//! it is written; its pacer, in the spike (#74), held every Viewer at 7 to 8 fps on a 10 Mbps
//! stream. A Viewer starts at the next keyframe start; its joining, a PLI, a FIR and, for a Punched one,
//! a Restart ask FFmpeg for one (`keyframe`, `Command::Keyframe`), at most one a second, and fewer for a
//! Viewer that keeps asking.
//!
//! Every peer has a host candidate on each LAN address (`Settings::local`); the Mapped or IPv6
//! path's public address (`Settings::public`) and what STUN saw from this port come as
//! server-reflexive candidates, as the Punched path's always have.
mod keyframe;
mod peer;
mod rtp;
mod sdp;
mod sets;

use crate::channel::{Heard, Link};
use crate::control::Command;
use crate::interfaces::Interfaces;
use crate::network;
use crate::protocol::Codec;
use crate::reach::stun;
use crate::room::Room;
use keyframe::Keyframes;
use peer::{Ctx, Peer};
use rtp::{Clock, Packet};
/// What the hub reads of an RTP packet, for the App's own chain test (`transmitter::args`).
pub use rtp::{carries_parameter_sets, is_rtcp, key_start, parse as rtp_payload};
/// The parameter sets a Matroska header (the Replay's) holds, for the hub (`Handle::parameter_sets`).
pub use sets::from_header as parameter_sets_in;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Input};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

/// The one UDP port, asked for first: fixed, so the Mapped path can map it and the Windows
/// Firewall rule the Broadcaster allows once keeps holding; taken, any free one.
pub const UDP_PORT: u16 = 8189;
/// Peers at once (LIMITS.md): the room's 15 Viewers and the ones reconnecting, on either path.
pub const MAX_PEERS: usize = 60;
/// Of those, the Punched path's at most: the 15 Viewers, each with the peer it reconnects from. Its
/// offers have no per-address limit (`punched::OFFERS`) and one that never connects holds its peer for
/// `CONNECT_WAIT`, so anyone with the link could otherwise leave the other Paths' Viewers none. With all
/// taken, a new offer takes the place of the oldest that hasn't connected, so it can't keep the Punched
/// path's own Viewers out either.
pub const MAX_PUNCHED: usize = 30;
/// A peer that isn't connected by then goes (hole punching or the browser's checks failed).
pub(crate) const CONNECT_WAIT: Duration = Duration::from_secs(30);
/// How often the STUN servers are asked again: the server-reflexive address stays fresh and the
/// NAT's mapping of the port stays open.
const STUN_EVERY: Duration = Duration::from_secs(25);
/// One UDP datagram, read whole.
const DATAGRAM: usize = 2048;
/// FFmpeg's packets waiting for the hub: past this they are dropped and every Viewer waits for a keyframe.
const INGEST_QUEUE: usize = 8192;
/// A WHEP session's id: what the DELETE URL carries (`valid_session`).
const SESSION_CHARS: usize = 26;

/// Where the hub's candidates come from. `new` is the App's; the tests use loopback.
#[derive(Debug, Clone)]
pub struct Settings {
    /// The UDP port asked for first (`UDP_PORT`); 0: any.
    pub port: u16,
    /// Only 127.0.0.1 and no STUN: the e2e (`Interfaces::Loopback`) and the tests.
    pub loopback: bool,
    /// `host:port` of each STUN server (`reach::Settings::stun`).
    pub stun: Vec<String>,
    /// This PC's addresses a Viewer may be offered, the primary IPv4 first: its LAN adapters' (the
    /// Platform's `lan_addresses`), else the one its default route leaves from.
    pub local: fn() -> Vec<IpAddr>,
    /// The address of the Path that holds (`reach::advertised`): the Mapped path's public IPv4 or
    /// the IPv6 path's global address, offered on `port`.
    pub public: fn() -> Option<IpAddr>,
}

impl Settings {
    pub fn new(stun: Vec<String>, loopback: bool, local: fn() -> Vec<IpAddr>) -> Settings {
        Settings { port: UDP_PORT, loopback, stun, local, public: crate::reach::advertised }
    }

    /// Loopback only, on any free port, with no STUN and no public address: what the tests start.
    #[cfg(test)]
    pub(crate) fn loopback() -> Settings {
        Settings { port: 0, loopback: true, stun: Vec::new(), local: Vec::new, public: || None }
    }
}

/// The two loopback UDP ports FFmpeg sends to, bound before it runs so the session knows them
/// (`transmitter::Publish`); the hub reads them from `Media::start`.
pub struct Ingest {
    video: std::net::UdpSocket,
    audio: std::net::UdpSocket,
}

impl Ingest {
    pub fn bind() -> std::io::Result<Ingest> {
        let bound = || {
            let socket = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
            socket.set_nonblocking(true)?;
            Ok::<_, std::io::Error>(socket)
        };
        Ok(Ingest { video: bound()?, audio: bound()? })
    }

    /// Where FFmpeg sends the Stream.
    pub fn ports(&self) -> crate::transmitter::Publish {
        let port = |s: &std::net::UdpSocket| s.local_addr().map_or(0, |a| a.port());
        crate::transmitter::Publish { video: port(&self.video), audio: port(&self.audio) }
    }
}

/// What the ingest tasks read of the hub: which codec is on air (0: none), and when the stream
/// started over (their clocks too).
#[derive(Default)]
struct Air {
    codec: AtomicU8,
    epoch: AtomicU64,
    /// A packet was dropped for want of room.
    lagged: AtomicBool,
}

fn encode(codec: Option<Codec>) -> u8 {
    match codec {
        None => 0,
        Some(Codec::Av1) => 1,
        Some(Codec::H265) => 2,
        Some(Codec::H264) => 3,
    }
}

fn decode(code: u8) -> Option<Codec> {
    match code {
        1 => Some(Codec::Av1),
        2 => Some(Codec::H265),
        3 => Some(Codec::H264),
        _ => None,
    }
}

/// One of FFmpeg's streams: reads its packets, tells keyframe starts and the wall clock, and hands
/// them to the hub.
async fn ingest(socket: Arc<UdpSocket>, video: bool, tx: mpsc::Sender<Packet>, air: Arc<Air>) {
    let hz = if video { 90_000 } else { 48_000 };
    let (mut clock, mut epoch) = (Clock::new(hz), air.epoch.load(Ordering::Relaxed));
    // Where the stream comes from (FFmpeg's socket and SSRC), taken from the first packet of each run:
    // nothing else on this PC can put media in the Viewers' stream through the loopback port.
    let mut source: Option<(SocketAddr, u32)> = None;
    // The timestamp of the last keyframe: what starts one again at it (an IDR after its SPS, each slice
    // after the first) is the middle of that keyframe, where a Viewer would join on half a picture.
    let mut key_ts: Option<u32> = None;
    let mut buf = vec![0u8; DATAGRAM];
    loop {
        // Windows reports an ICMP unreachable as an error on the next receive: read on.
        let Ok((n, from)) = socket.recv_from(&mut buf).await else { continue };
        let now = air.epoch.load(Ordering::Relaxed);
        if now != epoch {
            (clock, epoch, source, key_ts) = (Clock::new(hz), now, None, None);
        }
        let Some(codec) = decode(air.codec.load(Ordering::Relaxed)) else { continue };
        // RTCP is no media (`parse` refuses it too; FFmpeg is told to send none, but the port
        // beside this one may be another stream's), and only the dynamic payload types are FFmpeg's.
        let Some((marker, ts, payload)) = rtp::parse(&buf[..n]) else { continue };
        let Some((pt, ssrc)) = rtp::pt_and_ssrc(&buf[..n]) else { continue };
        if !(96..=127).contains(&pt) || *source.get_or_insert((from, ssrc)) != (from, ssrc) {
            continue;
        }
        let at = clock.at(ts, Instant::now());
        let key = video && rtp::key_start(codec, payload) && key_ts.replace(ts) != Some(ts);
        if tx.try_send(Packet { video, ts, marker, payload: payload.into(), key, at }).is_err() {
            air.lagged.store(true, Ordering::Relaxed);
        }
    }
}

/// What the network listener and the Punched path ask of the hub.
enum Cmd {
    OnAir(Option<Codec>),
    Whep { sdp: String, reply: oneshot::Sender<Result<Session, u16>> },
    Punched { sdp: String, reply: oneshot::Sender<Option<String>> },
    Close(String),
    Sets(Vec<Vec<u8>>),
    /// A panic on demand, for the supervisor's test.
    #[cfg(test)]
    Boom,
}

/// A WHEP session the hub accepted: its id (the DELETE URL's) and the answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub id: String,
    pub sdp: String,
}

/// A WHEP session fit for the DELETE URL: `[A-Za-z0-9-]{1,64}`.
pub fn valid_session(session: &str) -> bool {
    (1..=64).contains(&session.len()) && session.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// The hub's inbox, cheap to clone: the network listener's WHEP route, the Punched path's offers
/// and the session's `on_air` all talk to it through this.
#[derive(Clone)]
pub struct Handle {
    cmds: mpsc::UnboundedSender<Cmd>,
}

impl Handle {
    /// The codec on air now, or none: Viewers' WHEP offers get 404 while none. A change (a Restart
    /// among them) makes every Viewer wait for a keyframe of the new stream and ends the WHEP
    /// sessions, which are of the stream before it.
    pub fn on_air(&self, codec: Option<Codec>) {
        let _ = self.cmds.send(Cmd::OnAir(codec));
    }

    /// A Viewer's WHEP offer: the session and its answer, or the status that refused it: 404 with
    /// nothing on air, 400 for an offer it can't take or that lacks the codec on air, 503 when full.
    pub async fn offer(&self, sdp: String) -> Result<Session, u16> {
        let (reply, answer) = oneshot::channel();
        self.cmds.send(Cmd::Whep { sdp, reply }).map_err(|_| 502u16)?;
        answer.await.map_err(|_| 502u16)?
    }

    /// The parameter sets of the run now starting, when its keyframes don't carry them (empty: they do,
    /// or it is a new run that doesn't know yet): put in front of the keyframe each Viewer starts at.
    pub fn parameter_sets(&self, sets: Vec<Vec<u8>>) {
        let _ = self.cmds.send(Cmd::Sets(sets));
    }

    /// A stand-in for the hub, for the room's tests: it answers each offer with a session whose id is the
    /// offer's text, and gives back the ids it is asked to close.
    #[cfg(test)]
    pub(crate) fn stand_in() -> (Handle, mpsc::UnboundedReceiver<String>) {
        let (cmds, mut inbox) = mpsc::unbounded_channel();
        let (closed, heard) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(cmd) = inbox.recv().await {
                match cmd {
                    Cmd::Whep { sdp, reply } => drop(reply.send(Ok(Session { id: sdp, sdp: "the answer".into() }))),
                    Cmd::Close(id) => drop(closed.send(id)),
                    _ => {}
                }
            }
        });
        (Handle { cmds }, heard)
    }

    /// Makes the hub's loop panic (the supervisor's test).
    #[cfg(test)]
    pub(crate) fn boom(&self) {
        let _ = self.cmds.send(Cmd::Boom);
    }

    /// A Viewer's hang-up.
    pub fn close(&self, session: &str) {
        let _ = self.cmds.send(Cmd::Close(session.to_string()));
    }

    /// A Punched Viewer's offer, with its data channel and its media: the peer's answer; none
    /// for an offer it can't take, or with `MAX_PUNCHED` peers connected or `MAX_PEERS` in all.
    pub async fn punch(&self, sdp: String) -> Option<String> {
        let (reply, answer) = oneshot::channel();
        self.cmds.send(Cmd::Punched { sdp, reply }).ok()?;
        answer.await.ok().flatten()
    }
}

/// The running hub. Dropping it stops it and closes every peer.
pub struct Media {
    handle: Handle,
    /// The IPv4 socket's.
    addr: SocketAddr,
    /// Whether it has the IPv6 one too.
    on_ipv6: bool,
    tasks: Vec<JoinHandle<()>>,
    /// Its loop's turns so far: an idle hub must leave it asleep.
    #[cfg(test)]
    pub(crate) turns: Arc<AtomicU64>,
}

impl Media {
    /// Binds the UDP port on every IPv4 interface (`Settings::port`, else any free one) and, when it
    /// can, the same port on every IPv6 one (in a test only loopback's, `Interfaces`), and serves
    /// until dropped. `room` is the Viewers' room the Punched path's data channels join; `commands`
    /// hears `Command::Keyframe`.
    pub fn start(settings: Settings, ingest: Ingest, room: Option<Room>, commands: mpsc::UnboundedSender<Command>) -> std::io::Result<Media> {
        let on = if settings.loopback { Interfaces::Loopback } else { Interfaces::here() };
        Media::start_on(on, settings, ingest, room, commands)
    }

    fn start_on(on: Interfaces, settings: Settings, ingest: Ingest, room: Option<Room>, commands: mpsc::UnboundedSender<Command>) -> std::io::Result<Media> {
        let v4 = bind(settings.port, on)?;
        let addr = v4.local_addr()?;
        let port = addr.port();
        let v6 = if settings.loopback { None } else { bind_v6(port, on) };
        let on_ipv6 = v6.is_some();
        let (cmds, inbox) = mpsc::unbounded_channel();
        let (packets_tx, packets) = mpsc::channel(INGEST_QUEUE);
        let air = Arc::new(Air::default());
        let turns = Arc::new(AtomicU64::new(0));
        let (video, audio) = (Arc::new(UdpSocket::from_std(ingest.video)?), Arc::new(UdpSocket::from_std(ingest.audio)?));
        let parts = Parts {
            make: Box::new({
                let (air, turns, commands) = (air.clone(), turns.clone(), commands.clone());
                move || Engine::new(settings.clone(), port, v4.clone(), v6.clone(), room.clone(), commands.clone(), air.clone(), turns.clone())
            }),
            video,
            audio,
            packets_tx,
            inbox: Arc::new(tokio::sync::Mutex::new(inbox)),
            packets: Arc::new(tokio::sync::Mutex::new(packets)),
            commands,
            air,
        };
        Ok(Media {
            handle: Handle { cmds },
            addr,
            on_ipv6,
            tasks: vec![tokio::spawn(supervise(parts))],
            #[cfg(test)]
            turns,
        })
    }

    pub fn handle(&self) -> Handle {
        self.handle.clone()
    }

    /// The UDP port it serves from (`reach::Ports::udp`).
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// Whether it serves on IPv6 too: not where the PC has none, or another program has the port there.
    pub fn on_ipv6(&self) -> bool {
        self.on_ipv6
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// The IPv4 socket, on `on`'s interfaces, on `port` or on any free one when it is taken.
pub(crate) fn bind(port: u16, on: Interfaces) -> std::io::Result<Arc<UdpSocket>> {
    let socket = match std::net::UdpSocket::bind((on.v4(), port)) {
        Err(_) if port != 0 => std::net::UdpSocket::bind((on.v4(), 0))?,
        bound => bound?,
    };
    socket.set_nonblocking(true)?;
    let socket = socket2::Socket::from(socket);
    // A keyframe goes out to every Viewer at once.
    let _ = socket.set_send_buffer_size(4 << 20);
    let _ = socket.set_recv_buffer_size(1 << 20);
    Ok(Arc::new(UdpSocket::from_std(socket.into())?))
}

/// The same port on `on`'s IPv6 interfaces, IPv6 only (the IPv6 path's pinhole is for this port);
/// none where the PC has no IPv6 or the port is taken.
pub(crate) fn bind_v6(port: u16, on: Interfaces) -> Option<Arc<UdpSocket>> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP)).ok()?;
    socket.set_only_v6(true).ok()?;
    socket.set_nonblocking(true).ok()?;
    socket.bind(&SocketAddr::from((on.v6(), port)).into()).ok()?;
    let _ = socket.set_send_buffer_size(4 << 20);
    UdpSocket::from_std(socket.into()).ok().map(Arc::new)
}

/// The hub's sockets: one per address family, on one port.
pub struct Sockets {
    v4: Arc<UdpSocket>,
    v6: Option<Arc<UdpSocket>>,
}

impl Sockets {
    pub(crate) async fn send(&self, to: SocketAddr, bytes: &[u8]) {
        let socket = match (&self.v6, to) {
            (Some(v6), SocketAddr::V6(_)) => v6,
            (_, SocketAddr::V4(_)) => &self.v4,
            _ => return,
        };
        let _ = socket.send_to(bytes, to).await;
    }
}

async fn receive(socket: &Option<Arc<UdpSocket>>, buf: &mut [u8]) -> std::io::Result<(usize, SocketAddr)> {
    match socket {
        Some(socket) => socket.recv_from(buf).await,
        None => std::future::pending().await,
    }
}

/// The STUN requests of one round: their ids.
fn ask_stun(socket: &Arc<UdpSocket>, servers: &[String]) -> Vec<[u8; 12]> {
    let ids: Vec<[u8; 12]> = servers.iter().map(|_| crate::local::random_bytes(12).try_into().expect("12 bytes")).collect();
    let (socket, servers, sent) = (socket.clone(), servers.to_vec(), ids.clone());
    tokio::spawn(async move {
        for (server, id) in servers.iter().zip(sent) {
            let resolved = tokio::time::timeout(Duration::from_secs(2), tokio::net::lookup_host(server.as_str())).await;
            if let Some(addr) = resolved.ok().and_then(Result::ok).and_then(|mut all| all.find(SocketAddr::is_ipv4)) {
                let _ = socket.send_to(&stun::request(&id), addr).await;
            }
        }
    });
    ids
}

struct Engine {
    settings: Settings,
    port: u16,
    sockets: Sockets,
    room: Option<Room>,
    commands: mpsc::UnboundedSender<Command>,
    air: Arc<Air>,
    codec: Option<Codec>,
    /// `Handle::parameter_sets`.
    sets: Vec<Vec<u8>>,
    peers: Vec<Peer>,
    keyframes: Keyframes,
    /// What STUN saw of the IPv4 socket.
    reflexive: Option<SocketAddr>,
    stun_ids: Vec<[u8; 12]>,
    next_stun: Instant,
    next_key: u64,
    /// `Settings::local`, as last asked.
    locals: Vec<IpAddr>,
    locals_at: Instant,
    turns: Arc<AtomicU64>,
}

/// How often this PC's addresses are asked for again.
const LOCALS_EVERY: Duration = Duration::from_secs(5);

impl Engine {
    #[allow(clippy::too_many_arguments)]
    fn new(settings: Settings, port: u16, v4: Arc<UdpSocket>, v6: Option<Arc<UdpSocket>>, room: Option<Room>, commands: mpsc::UnboundedSender<Command>, air: Arc<Air>, turns: Arc<AtomicU64>) -> Engine {
        Engine {
            settings,
            port,
            sockets: Sockets { v4, v6 },
            room,
            commands,
            air,
            codec: None,
            sets: Vec::new(),
            peers: Vec::new(),
            keyframes: Keyframes::default(),
            reflexive: None,
            stun_ids: Vec::new(),
            next_stun: Instant::now(),
            next_key: 0,
            locals: Vec::new(),
            locals_at: Instant::now(),
            turns,
        }
    }

    /// This PC's addresses a Viewer is offered, the primary IPv4 first, looked at again now and then
    /// (asking Windows for its adapters isn't free).
    fn refresh_locals(&mut self, now: Instant) {
        if self.settings.loopback {
            self.locals = vec![IpAddr::V4(Ipv4Addr::LOCALHOST)];
            return;
        }
        if !self.locals.is_empty() && now.duration_since(self.locals_at) < LOCALS_EVERY {
            return;
        }
        let mut all = (self.settings.local)();
        all.sort_by_key(|ip| !ip.is_ipv4());
        all.dedup();
        (self.locals, self.locals_at) = (all, now);
    }

    /// The address a datagram from `source` is said to have arrived on: str0m drops a STUN request
    /// that isn't for one of its host candidates, and a socket on every interface doesn't say which.
    /// A Viewer whose network is another of this PC's gets a reply routed by the OS all the same.
    fn arrived_on(&self, source: SocketAddr) -> SocketAddr {
        let pick = |want_v4: bool| self.locals.iter().find(|ip| ip.is_ipv4() == want_v4).copied();
        let ip = match source.ip() {
            IpAddr::V4(ip) if ip.is_loopback() => IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(ip) if ip.is_loopback() => IpAddr::V6(Ipv6Addr::LOCALHOST),
            IpAddr::V4(_) => pick(true).unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST)),
            IpAddr::V6(_) => pick(false).unwrap_or(IpAddr::V6(Ipv6Addr::LOCALHOST)),
        };
        SocketAddr::new(ip, self.port)
    }

    /// The candidates a new peer offers: a host one on each address, the one STUN saw from this
    /// port and the Path that holds's public address. Without the IPv6 socket no IPv6 one, where nothing
    /// would answer.
    fn candidates(&self) -> Vec<Candidate> {
        let mut all: Vec<Candidate> = self.locals.iter().filter_map(|ip| Candidate::host(SocketAddr::new(*ip, self.port), "udp").ok()).collect();
        if self.settings.loopback {
            return all;
        }
        let base = self.locals.iter().find(|ip| ip.is_ipv4()).map(|ip| SocketAddr::new(*ip, self.port));
        let mut public: Vec<SocketAddr> = self.reflexive.into_iter().collect();
        match (self.settings.public)() {
            Some(ip @ IpAddr::V4(_)) => public.push(SocketAddr::new(ip, self.port)),
            Some(ip @ IpAddr::V6(_)) if !self.locals.contains(&ip) => all.extend(Candidate::host(SocketAddr::new(ip, self.port), "udp").ok()),
            _ => {}
        }
        public.dedup();
        if let Some(base) = base {
            all.extend(public.into_iter().filter(|p| p.is_ipv4() && *p != base).filter_map(|p| Candidate::server_reflexive(p, base, "udp").ok()));
        }
        all.retain(|c| c.addr().is_ipv4() || self.sockets.v6.is_some());
        all
    }

    /// A new peer for a Viewer's offer, and its answer; none for an offer it can't take. Whether there is
    /// room for it is the caller's.
    fn accept(&mut self, sdp_text: &str, link: Option<Link>) -> Option<(Peer, String)> {
        if sdp_text.len() > network::MAX_SDP {
            return None;
        }
        self.refresh_locals(Instant::now());
        let cleaned = sdp::clean(sdp_text);
        let offer = sdp::offer(&cleaned)?;
        let mut rtc = sdp::rtc(&cleaned, Instant::now());
        for candidate in self.candidates() {
            rtc.add_local_candidate(candidate);
        }
        let answer = rtc.sdp_api().accept_offer(offer).ok()?;
        // The offer's m-lines declare their streams (`MediaAdded`) on the next turn of the loop,
        // before any datagram goes.
        Some((Peer::new(crate::local::base32(SESSION_CHARS), rtc, link), answer.to_sdp_string()))
    }

    fn command(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::OnAir(codec) => self.on_air(codec),
            Cmd::Whep { sdp, reply } => {
                let _ = reply.send(self.whep(&sdp));
            }
            Cmd::Punched { sdp, reply } => {
                let _ = reply.send(self.punch(&sdp));
            }
            Cmd::Sets(sets) => self.sets = sets,
            #[cfg(test)]
            Cmd::Boom => panic!("the hub's loop panicked"),
            Cmd::Close(id) => {
                if let Some(peer) = self.peers.iter_mut().find(|p| p.id == id && !p.viewer()) {
                    peer.rtc.disconnect();
                }
            }
        }
    }

    fn on_air(&mut self, codec: Option<Codec>) {
        if codec == self.codec {
            return;
        }
        self.codec = codec;
        self.air.codec.store(encode(codec), Ordering::Relaxed);
        self.air.epoch.fetch_add(1, Ordering::Relaxed);
        for peer in &mut self.peers {
            if peer.viewer() {
                peer.restart();
            } else {
                // A WHEP session is of the stream before: the page connects again on `streaming`.
                peer.rtc.disconnect();
            }
        }
        // The new run's first keyframe is over by the time the hub hears its codec, and a peer that stays has
        // no joining to ask for another: without this it waits out the GOP.
        if codec.is_some() && self.peers.iter().any(|p| p.viewer() && p.open()) {
            self.ask_keyframe(Instant::now());
        }
    }

    fn whep(&mut self, sdp_text: &str) -> Result<Session, u16> {
        let Some(codec) = self.codec else { return Err(404) };
        if self.peers.len() >= MAX_PEERS {
            return Err(503);
        }
        let (peer, answer) = self.accept(sdp_text, None).ok_or(400u16)?;
        // The Viewer's browser can't decode what is on air: the page reports it to the Audience.
        if !sdp::answers(&answer, codec) {
            return Err(400);
        }
        let id = peer.id.clone();
        self.peers.push(peer);
        Ok(Session { id, sdp: answer })
    }

    fn punch(&mut self, sdp_text: &str) -> Option<String> {
        self.room.as_ref()?;
        let full = self.peers.iter().filter(|p| p.viewer()).count() >= MAX_PUNCHED;
        // The peers are in the order they came: the first is the oldest.
        let gives_way = self.peers.iter().position(|p| full && p.viewer() && !p.connected());
        if gives_way.is_none() && (full || self.peers.len() >= MAX_PEERS) {
            return None;
        }
        self.next_key += 1;
        let (peer, answer) = self.accept(sdp_text, Some(Link::new(self.next_key)))?;
        if let Some(oldest) = gives_way {
            self.peers.remove(oldest);
        }
        self.peers.push(peer);
        Some(answer)
    }
}

/// What `supervise` starts the hub from, again after a panic: the sockets, the inbox and the ingest queue
/// outlive the loop (their receivers behind a lock the loop holds while it runs), and `make` builds an
/// engine with none of the peers or what was on air.
struct Parts {
    make: Box<dyn Fn() -> Engine + Send>,
    video: Arc<UdpSocket>,
    audio: Arc<UdpSocket>,
    packets_tx: mpsc::Sender<Packet>,
    inbox: Arc<tokio::sync::Mutex<mpsc::UnboundedReceiver<Cmd>>>,
    packets: Arc<tokio::sync::Mutex<mpsc::Receiver<Packet>>>,
    commands: mpsc::UnboundedSender<Command>,
    air: Arc<Air>,
}

/// Aborts its task when dropped: the supervisor's tasks go with it.
struct Guard(JoinHandle<()>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

thread_local! {
    static SUPERVISED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether this thread is polling one of the tasks `supervise` restarts after a panic: a panic hook
/// (the window's) asks it to let such a panic pass instead of ending the App.
pub fn in_supervised_task() -> bool {
    SUPERVISED.with(|s| s.get())
}

/// `task`, marked as supervised (`in_supervised_task`) while it is polled, the panic's own poll too.
pub fn supervised<F: Future>(task: F) -> impl Future<Output = F::Output> {
    /// Puts the mark back as it was, after the poll or as a panic unwinds through it.
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            SUPERVISED.with(|s| s.set(self.0));
        }
    }
    let mut task = Box::pin(task);
    std::future::poll_fn(move |cx| {
        let _restore = Restore(SUPERVISED.with(|s| s.replace(true)));
        task.as_mut().poll(cx)
    })
}

/// The text of a panic a task ended with.
fn panic_text(payload: Box<dyn std::any::Any + Send>) -> String {
    let text = payload.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| payload.downcast_ref::<String>().cloned());
    text.unwrap_or_else(|| "a panic".into()).chars().take(200).collect()
}

/// The hub and its two ingest tasks, kept going: a panic in any of them (str0m reading an offer or a
/// datagram, say) would otherwise end the Lives' media in silence, every WHEP offer answered 502 from
/// then on. The three start again, with no peers and nothing on air, and the session is told
/// (`Command::MediaStopped`): it warns and starts the Stream over, which tells the new hub what is on
/// air, and the Viewers' pages connect again by themselves.
async fn supervise(parts: Parts) {
    let Parts { make, video, audio, packets_tx, inbox, packets, commands, air } = parts;
    loop {
        air.codec.store(encode(None), Ordering::Relaxed);
        air.epoch.fetch_add(1, Ordering::Relaxed);
        let mut ingest_video = Guard(tokio::spawn(supervised(ingest(video.clone(), true, packets_tx.clone(), air.clone()))));
        let mut ingest_audio = Guard(tokio::spawn(supervised(ingest(audio.clone(), false, packets_tx.clone(), air.clone()))));
        let mut hub = Guard(tokio::spawn(supervised(run(make(), inbox.clone(), packets.clone()))));
        let ended = tokio::select! {
            r = &mut ingest_video.0 => r,
            r = &mut ingest_audio.0 => r,
            r = &mut hub.0 => r,
        };
        match ended {
            Err(e) if e.is_panic() => {
                let _ = commands.send(Command::MediaStopped(panic_text(e.into_panic())));
                // The next input may panic it again: not in a tight loop.
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            // Every handle dropped, or aborted: over.
            _ => return,
        }
    }
}

async fn run(mut engine: Engine, inbox: Arc<tokio::sync::Mutex<mpsc::UnboundedReceiver<Cmd>>>, packets: Arc<tokio::sync::Mutex<mpsc::Receiver<Packet>>>) {
    let (mut inbox, mut packets) = (inbox.lock().await, packets.lock().await);
    let (outs_tx, mut outs) = mpsc::unbounded_channel::<(u64, Heard)>();
    let (mut buf4, mut buf6) = (vec![0u8; DATAGRAM], vec![0u8; DATAGRAM]);
    // Not borrowed from `engine`, whose methods the select's branches call.
    let (v4, v6) = (engine.sockets.v4.clone(), engine.sockets.v6.clone());
    loop {
        engine.turns.fetch_add(1, Ordering::Relaxed);
        let now = Instant::now();
        engine.refresh_locals(now);
        if now >= engine.next_stun {
            engine.next_stun = now + STUN_EVERY;
            if !engine.settings.loopback && !engine.settings.stun.is_empty() {
                engine.stun_ids = ask_stun(&v4, &engine.settings.stun);
            }
        }
        let mut wake = engine.next_stun;
        let mut keyframe = false;
        {
            let Engine { peers, sockets, room, .. } = &mut engine;
            for peer in peers.iter_mut() {
                let mut ctx = Ctx { room: room.as_ref(), outs: &outs_tx, keyframe: &mut keyframe };
                wake = wake.min(peer.drive(&mut ctx, sockets).await);
                peer.look(&mut ctx);
            }
            // A Punched peer's Viewer leaves the room with it.
            let now = Instant::now();
            peers.retain_mut(|peer| !peer.over(now));
            for at in peers.iter().filter_map(Peer::deadline) {
                wake = wake.min(at);
            }
        }
        if keyframe {
            engine.ask_keyframe(Instant::now());
        }
        if let Some(due) = engine.keyframes.due() {
            wake = wake.min(due);
        }
        tokio::select! {
            received = v4.recv_from(&mut buf4) => {
                // Windows reports an ICMP unreachable as an error on the next receive: read on.
                let Ok((n, source)) = received else { continue };
                if let Some(seen) = engine.stun_ids.iter().find_map(|id| stun::mapped(&buf4[..n], id)) {
                    engine.reflexive = Some(SocketAddr::V4(seen));
                    continue;
                }
                engine.receive(&buf4[..n], source);
            }
            received = receive(&v6, &mut buf6) => {
                let Ok((n, source)) = received else { continue };
                engine.receive(&buf6[..n], source);
            }
            cmd = inbox.recv() => {
                let Some(cmd) = cmd else { return };
                engine.command(cmd);
            }
            Some((key, heard)) = outs.recv() => {
                if let Some(peer) = engine.peers.iter_mut().find(|p| p.link.as_ref().is_some_and(|l| l.key() == key)) {
                    peer.hear(heard);
                }
            }
            first = packets.recv() => {
                let Some(first) = first else { return };
                let mut batch = vec![first];
                while let Ok(packet) = packets.try_recv() {
                    batch.push(packet);
                }
                engine.fan_out(&batch);
            }
            _ = tokio::time::sleep_until(tokio::time::Instant::from_std(wake)) => {}
        }
        let now = Instant::now();
        if engine.keyframes.tick(now) {
            let _ = engine.commands.send(Command::Keyframe);
        }
        for peer in &mut engine.peers {
            if peer.rtc.handle_input(Input::Timeout(now)).is_err() {
                peer.rtc.disconnect();
            }
        }
    }
}

impl Engine {
    /// A datagram to the peer that takes it.
    fn receive(&mut self, datagram: &[u8], source: SocketAddr) {
        self.refresh_locals(Instant::now());
        let Ok(contents) = datagram.try_into() else { return };
        let destination = self.arrived_on(source);
        let input = Input::Receive(Instant::now(), Receive { proto: Protocol::Udp, source, destination, contents });
        if let Some(peer) = self.peers.iter_mut().find(|p| p.rtc.accepts(&input)) {
            peer.remote = Some(source);
            if let Some(link) = &mut peer.link {
                link.alive();
            }
            if peer.rtc.handle_input(input).is_err() {
                peer.rtc.disconnect();
            }
        }
    }

    /// FFmpeg's packets to every peer, once the hub has opened them to media.
    fn fan_out(&mut self, batch: &[Packet]) {
        let Some(codec) = self.codec else { return };
        if self.air.lagged.swap(false, Ordering::Relaxed) {
            for peer in &mut self.peers {
                peer.lagged();
            }
            self.ask_keyframe(Instant::now());
        }
        for packet in batch {
            for peer in &mut self.peers {
                peer.forward(packet, codec, &self.sets);
            }
        }
    }

    /// A keyframe wanted: asked of FFmpeg now, or when the interval since the last one is over.
    fn ask_keyframe(&mut self, now: Instant) {
        if self.keyframes.request(now) {
            let _ = self.commands.send(Command::Keyframe);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
