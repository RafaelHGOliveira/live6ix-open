//! The Punched path's data channel (issue #33, option (a) of its triage): the App's own
//! data-channel-only WebRTC peer with each Viewer, in Rust (str0m), next to MediaMTX's media
//! connection. The Viewer's data-channel offer comes over the Rendezvous (`reach::Asked`); the peer
//! answers it from one UDP port of its own (`PORT`, the second hole the Path punches), with a host
//! candidate on the LAN address and a server-reflexive one from the same public STUN servers as the
//! Reach checks. The Viewer's media offer, which comes the same way, goes to MediaMTX's WHEP as the
//! network listener's WHEP route takes it (`Room::whep`). **[NAT assumption]**
//!
//! The channel carries the Viewer socket's JSON messages unchanged, one per data-channel message,
//! and joins the same room as the socket's Viewers (`network::Room`): one room, one 15-Viewer limit,
//! one chat, one Presence log, the same bans. Where the socket closes with a code, the channel gets
//! the matching final message first (`removed` on Kick or Ban, `ended` at End stream), then `close`
//! with that code (close.json), then the peer goes. A Ban by IP matches the address the channel's
//! ICE selected.
use crate::network::{self, Out, Refused, Room};
use crate::reach::{Answer, Asked, Offer};
use crate::reach::stun;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use str0m::change::SdpOffer;
use str0m::channel::ChannelId;
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

/// The UDP port the peer asks for first, next to MediaMTX's (`direct::WEBRTC_UDP`) and the network
/// listener's; taken, any free one (the link doesn't name it).
pub const PORT: u16 = 8191;
/// Peers at once (LIMITS.md): twice the room's 15, for the Viewers reconnecting; another offer gets
/// no data-channel answer.
pub const MAX_PEERS: usize = 30;
/// A peer whose channel isn't open by then goes (hole punching failed).
const CONNECT_WAIT: Duration = Duration::from_secs(30);
/// How long the final messages have to leave before the peer goes.
const CLOSE_WAIT: Duration = Duration::from_secs(1);
/// How often the STUN servers are asked again: the server-reflexive address stays fresh and the
/// NAT's mapping of the port stays open.
const STUN_EVERY: Duration = Duration::from_secs(25);
/// One UDP datagram, read whole.
const DATAGRAM: usize = 2048;

/// Where the peer's candidates come from. `new` is the App's; the tests use loopback.
#[derive(Debug, Clone)]
pub struct Settings {
    /// `host:port` of each STUN server (`reach::Settings::stun`).
    pub stun: Vec<String>,
    /// This PC's address for the host candidate (`network::lan_ip`).
    pub host: fn() -> IpAddr,
}

impl Settings {
    pub fn new(stun: Vec<String>) -> Settings {
        Settings { stun, host: || IpAddr::V4(network::lan_ip()) }
    }
}

type Ask = (String, oneshot::Sender<Option<String>>);

/// The running peer. Dropping it closes every channel at once; `network::Network::end` tells the
/// Viewers first, through the room.
pub struct Channel {
    port: u16,
    asks: mpsc::UnboundedSender<Ask>,
    task: JoinHandle<()>,
    /// Its loop's turns so far: an idle peer must leave it asleep.
    #[cfg(test)]
    turns: Arc<AtomicU64>,
}

impl Channel {
    /// Binds every IPv4 interface on `port` (taken: any free port; 0: any) and serves until dropped.
    pub async fn start(port: u16, settings: Settings, room: Room) -> std::io::Result<Channel> {
        let socket = match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)).await {
            Err(_) if port != 0 => UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?,
            bound => bound?,
        };
        let port = socket.local_addr()?.port();
        let (asks, asked) = mpsc::unbounded_channel();
        let turns = Arc::new(AtomicU64::new(0));
        let task = tokio::spawn(run(Arc::new(socket), port, settings, room, asked, turns.clone()));
        Ok(Channel {
            port,
            asks,
            task,
            #[cfg(test)]
            turns,
        })
    }

    /// The UDP port it answers from (`reach::Ports::channel`).
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Answers each of the Punched path's offers (`reach::Settings::offers`): the data-channel offer
    /// from this peer, the media offer from MediaMTX's WHEP through the room. Ends with `offers`.
    pub fn serve(&self, room: Room, mut offers: mpsc::UnboundedReceiver<Asked>) -> impl Future<Output = ()> + Send + 'static {
        let asks = self.asks.clone();
        async move {
            while let Some(Asked { offer, reply }) = offers.recv().await {
                let (asks, room) = (asks.clone(), room.clone());
                tokio::spawn(async move {
                    let _ = reply.send(answer(&asks, &room, offer).await);
                });
            }
        }
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn answer(asks: &mpsc::UnboundedSender<Ask>, room: &Room, offer: Offer) -> Answer {
    let data = match offer.data {
        Some(sdp) => {
            let (tx, rx) = oneshot::channel();
            let _ = asks.send((sdp, tx));
            rx.await.ok().flatten()
        }
        None => None,
    };
    let (media, status) = match offer.media {
        Some(sdp) => {
            let whep = room.whep(&offer.token, sdp).await;
            (whep.sdp, Some(whep.status))
        }
        None => (None, None),
    };
    Answer { data, media, status }
}

/// A Viewer's offer without its mDNS candidates (`….local`), which only its own LAN could resolve:
/// its server-reflexive ones and the peer-reflexive one its checks reveal are what get through.
fn without_mdns(sdp: &str) -> String {
    sdp.split_inclusive('\n').filter(|line| !(line.starts_with("a=candidate:") && line.split(' ').nth(4).is_some_and(|host| host.ends_with(".local")))).collect()
}

/// One Viewer's peer.
struct Peer {
    rtc: Rtc,
    /// Its key in the room's messages to it (`outs`).
    key: u64,
    born: Instant,
    channel: Option<ChannelId>,
    opened: Option<Instant>,
    /// Where its last datagram came from: the address its ICE selected, once connected.
    remote: Option<SocketAddr>,
    /// Its id in the room, once its `hello` let it in.
    joined: Option<u64>,
    /// After its final message: when it goes.
    closing: Option<Instant>,
    forward: Option<JoinHandle<()>>,
}

impl Peer {
    fn send(&mut self, text: &str) {
        if let Some(mut channel) = self.channel.and_then(|id| self.rtc.channel(id)) {
            let _ = channel.write(false, text.as_bytes());
        }
    }

    /// The final `close` with the socket's code, then the peer goes.
    fn close(&mut self, code: u16) {
        if self.closing.is_none() {
            self.send(&serde_json::json!({ "type": "close", "code": code }).to_string());
            self.closing = Some(Instant::now() + CLOSE_WAIT);
        }
    }

    fn take(&mut self, room: &Room, outs: &mpsc::UnboundedSender<(u64, Out)>, text: &str) {
        if self.closing.is_some() {
            return;
        }
        if let Some(id) = self.joined {
            room.take(id, text);
            return;
        }
        let Some(browser) = network::viewer_hello(text) else { return self.close(network::NO_HELLO) };
        let (tx, mut rx) = mpsc::unbounded_channel();
        let ip = self.remote.map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |r| r.ip());
        match room.join(tx, ip, browser) {
            Ok(id) => {
                self.joined = Some(id);
                let (key, outs) = (self.key, outs.clone());
                self.forward = Some(tokio::spawn(async move {
                    while let Some(out) = rx.recv().await {
                        if outs.send((key, out)).is_err() {
                            return;
                        }
                    }
                }));
            }
            Err(Refused::Banned) => self.out(Out::Removed(true)),
            Err(Refused::Full) => self.close(network::FULL),
        }
    }

    /// What the room sends: as the socket sends it, the closes as final messages.
    fn out(&mut self, out: Out) {
        if self.closing.is_some() {
            return;
        }
        match out {
            Out::Text(text) => self.send(&text),
            Out::Removed(banned) => {
                self.send(&serde_json::json!({ "type": "removed", "banned": banned }).to_string());
                self.close(network::REMOVED);
            }
            Out::End => {
                self.send(r#"{"type":"ended","reason":"app_closed"}"#);
                self.close(1000);
            }
        }
    }

    fn event(&mut self, event: Event, room: &Room, outs: &mpsc::UnboundedSender<(u64, Out)>) {
        match event {
            Event::ChannelOpen(id, _) if self.channel.is_none() => {
                self.channel = Some(id);
                self.opened = Some(Instant::now());
            }
            Event::ChannelData(data) if Some(data.id) == self.channel && !data.binary => {
                if let Ok(text) = std::str::from_utf8(&data.data) {
                    let text = text.to_string();
                    self.take(room, outs, &text);
                }
            }
            Event::ChannelClose(id) if Some(id) == self.channel => self.rtc.disconnect(),
            Event::IceConnectionStateChange(IceConnectionState::Disconnected) => self.rtc.disconnect(),
            _ => {}
        }
    }

    /// Whether it should go now: dead, done closing, never connected, or silent past its `hello`.
    fn over(&mut self, now: Instant) -> bool {
        if self.closing.is_some_and(|at| now >= at) {
            self.rtc.disconnect();
        }
        if self.opened.is_none() && now.duration_since(self.born) > CONNECT_WAIT {
            self.rtc.disconnect();
        }
        if self.joined.is_none() && self.opened.is_some_and(|at| now.duration_since(at) > network::HELLO_WAIT) {
            self.close(network::NO_HELLO);
        }
        !self.rtc.is_alive()
    }

    /// When `over` next has something to check: the end of its closing, else its `hello`'s deadline
    /// while its channel is open and it hasn't joined, else the connection's while it isn't open.
    /// None once it joined: only str0m's own timers wake it then. A deadline `over` already acted
    /// on is never given again, so the loop doesn't spin on one in the past.
    fn deadline(&self) -> Option<Instant> {
        match (self.closing, self.opened, self.joined) {
            (Some(at), _, _) => Some(at),
            (None, _, Some(_)) => None,
            (None, Some(opened), None) => Some(opened + network::HELLO_WAIT),
            (None, None, None) => Some(self.born + CONNECT_WAIT),
        }
    }

    /// Everything the peer has to send now, and its events; when it next needs time.
    async fn drive(&mut self, socket: &UdpSocket, room: &Room, outs: &mpsc::UnboundedSender<(u64, Out)>) -> Instant {
        loop {
            if !self.rtc.is_alive() {
                return Instant::now();
            }
            match self.rtc.poll_output() {
                Ok(Output::Timeout(at)) => return at,
                Ok(Output::Transmit(t)) => {
                    let _ = socket.send_to(&t.contents, t.destination).await;
                }
                Ok(Output::Event(event)) => self.event(event, room, outs),
                Err(_) => self.rtc.disconnect(),
            }
        }
    }
}

/// The STUN requests of one round: their ids, and where each went.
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

async fn run(socket: Arc<UdpSocket>, port: u16, settings: Settings, room: Room, mut asks: mpsc::UnboundedReceiver<Ask>, turns: Arc<AtomicU64>) {
    let crypto = Arc::new(str0m::crypto::from_feature_flags());
    let (outs_tx, mut outs) = mpsc::unbounded_channel::<(u64, Out)>();
    let mut peers: Vec<Peer> = Vec::new();
    let mut base = SocketAddr::new((settings.host)(), port);
    let mut reflexive: Option<SocketAddr> = None;
    let mut stun_ids: Vec<[u8; 12]> = Vec::new();
    let mut next_stun = Instant::now();
    let mut next_key = 0u64;
    let mut buf = vec![0u8; DATAGRAM];
    loop {
        turns.fetch_add(1, Ordering::Relaxed);
        let now = Instant::now();
        if now >= next_stun {
            stun_ids = ask_stun(&socket, &settings.stun);
            next_stun = now + STUN_EVERY;
        }
        let mut wake = next_stun;
        for peer in &mut peers {
            wake = wake.min(peer.drive(&socket, &room, &outs_tx).await);
        }
        peers.retain_mut(|peer| {
            if !peer.over(Instant::now()) {
                return true;
            }
            if let Some(id) = peer.joined {
                room.leave(id);
            }
            if let Some(forward) = &peer.forward {
                forward.abort();
            }
            false
        });
        // A closing peer, or one waiting for its channel or its hello, needs a look at its deadline.
        for at in peers.iter().filter_map(Peer::deadline) {
            wake = wake.min(at);
        }
        tokio::select! {
            received = socket.recv_from(&mut buf) => {
                // Windows reports an ICMP unreachable as an error on the next receive: read on.
                let Ok((n, source)) = received else { continue };
                let datagram = &buf[..n];
                if let Some(seen) = stun_ids.iter().find_map(|id| stun::mapped(datagram, id)) {
                    reflexive = Some(SocketAddr::V4(seen));
                    continue;
                }
                let Ok(contents) = datagram.try_into() else { continue };
                let input = Input::Receive(Instant::now(), Receive { proto: Protocol::Udp, source, destination: base, contents });
                if let Some(peer) = peers.iter_mut().find(|p| p.rtc.accepts(&input)) {
                    peer.remote = Some(source);
                    if peer.rtc.handle_input(input).is_err() {
                        peer.rtc.disconnect();
                    }
                }
            }
            ask = asks.recv() => {
                let Some((sdp, reply)) = ask else { return };
                base = SocketAddr::new((settings.host)(), port);
                let _ = reply.send(accept(&sdp, base, reflexive, &crypto, peers.len()).map(|(rtc, answer)| {
                    next_key += 1;
                    peers.push(Peer { rtc, key: next_key, born: Instant::now(), channel: None, opened: None, remote: None, joined: None, closing: None, forward: None });
                    answer
                }));
            }
            Some((key, out)) = outs.recv() => {
                if let Some(peer) = peers.iter_mut().find(|p| p.key == key) {
                    peer.out(out);
                }
            }
            _ = tokio::time::sleep_until(tokio::time::Instant::from_std(wake)) => {}
        }
        let now = Instant::now();
        for peer in &mut peers {
            if peer.rtc.handle_input(Input::Timeout(now)).is_err() {
                peer.rtc.disconnect();
            }
        }
    }
}

/// A new peer for the Viewer's data-channel offer, and its answer; none past `MAX_PEERS` or for an
/// offer it can't take.
fn accept(sdp: &str, base: SocketAddr, reflexive: Option<SocketAddr>, crypto: &Arc<str0m::config::CryptoProvider>, peers: usize) -> Option<(Rtc, String)> {
    if peers >= MAX_PEERS || sdp.len() > network::MAX_SDP {
        return None;
    }
    let offer = SdpOffer::from_sdp_string(&without_mdns(sdp)).ok()?;
    let mut rtc = Rtc::builder().set_crypto_provider(crypto.clone()).build(Instant::now());
    rtc.add_local_candidate(Candidate::host(base, "udp").ok()?);
    if let Some(public) = reflexive.filter(|r| r.is_ipv4() == base.is_ipv4() && *r != base)
        && let Ok(candidate) = Candidate::server_reflexive(public, base, "udp")
    {
        rtc.add_local_candidate(candidate);
    }
    let answer = rtc.sdp_api().accept_offer(offer).ok()?;
    Some((rtc, answer.to_sdp_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::{Command, Event as AppEvent};
    use crate::direct::{self, Reader};
    use crate::network::Network;
    use crate::reach::stand_ins;
    use crate::reports::Report;
    use crate::room::ToRoom;
    use futures_util::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use tokio_tungstenite::tungstenite;

    const WAIT: Duration = Duration::from_secs(15);

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{}/../docs/protocol/{name}.json", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    fn loopback() -> Settings {
        Settings { stun: Vec::new(), host: || IpAddr::V4(Ipv4Addr::LOCALHOST) }
    }

    /// A test Viewer on the Punched path: its own str0m peer on loopback, which offers a data
    /// channel over the Rendezvous and then speaks the Viewer socket's messages over it.
    struct Viewer {
        to: mpsc::UnboundedSender<String>,
        from: mpsc::UnboundedReceiver<Value>,
        task: JoinHandle<()>,
    }

    impl Drop for Viewer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    impl Viewer {
        async fn join(relay: &str, link: &str) -> Viewer {
            let (secret, key) = fragment(link);
            let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let local = socket.local_addr().unwrap();
            let mut rtc = Rtc::builder().set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags())).build(Instant::now());
            rtc.add_local_candidate(Candidate::host(local, "udp").unwrap());
            let mut change = rtc.sdp_api();
            let id = change.add_channel("room".into());
            let (offer, pending) = change.apply().unwrap();
            let payload = json!({ "v": 1, "type": "offer", "id": crate::local::base32(16), "secret": secret, "data": offer.to_sdp_string() });
            let answer = crate::reach::punched::ask(&[relay.to_string()], &key, payload, Duration::from_millis(500), WAIT).await.expect("the App answered");
            let answer = str0m::change::SdpAnswer::from_sdp_string(answer["data"].as_str().expect("a data-channel answer")).unwrap();
            rtc.sdp_api().accept_answer(pending, answer).unwrap();
            let (to, mut outgoing) = mpsc::unbounded_channel::<String>();
            let (incoming, from) = mpsc::unbounded_channel();
            let task = tokio::spawn(async move {
                let mut buf = vec![0u8; DATAGRAM];
                let mut open = false;
                let mut queued: Vec<String> = Vec::new();
                loop {
                    let wake = loop {
                        match rtc.poll_output() {
                            Ok(Output::Timeout(at)) => break at,
                            Ok(Output::Transmit(t)) => {
                                let _ = socket.send_to(&t.contents, t.destination).await;
                            }
                            Ok(Output::Event(Event::ChannelOpen(..))) => open = true,
                            Ok(Output::Event(Event::ChannelData(d))) => {
                                let _ = incoming.send(serde_json::from_slice::<Value>(&d.data).unwrap());
                            }
                            Ok(Output::Event(Event::ChannelClose(_))) => {
                                let _ = incoming.send(json!({ "channel": "closed" }));
                            }
                            Ok(Output::Event(_)) => {}
                            Err(_) => return,
                        }
                    };
                    if open {
                        for text in queued.drain(..) {
                            rtc.channel(id).unwrap().write(false, text.as_bytes()).unwrap();
                        }
                    }
                    tokio::select! {
                        received = socket.recv_from(&mut buf) => {
                            let Ok((n, source)) = received else { continue };
                            let Ok(contents) = buf[..n].try_into() else { continue };
                            let _ = rtc.handle_input(Input::Receive(Instant::now(), Receive { proto: Protocol::Udp, source, destination: local, contents }));
                        }
                        text = outgoing.recv() => match text {
                            Some(text) => queued.push(text),
                            None => return,
                        },
                        _ = tokio::time::sleep_until(tokio::time::Instant::from_std(wake)) => {}
                    }
                    let _ = rtc.handle_input(Input::Timeout(Instant::now()));
                }
            });
            Viewer { to, from, task }
        }

        fn send(&self, text: &str) {
            self.to.send(text.to_string()).unwrap();
        }

        async fn next(&mut self) -> Value {
            tokio::time::timeout(WAIT, self.from.recv()).await.expect("a message in time").expect("the peer runs")
        }

        async fn until(&mut self, want: impl Fn(&Value) -> bool) -> Value {
            loop {
                let m = self.next().await;
                if want(&m) {
                    return m;
                }
            }
        }

        /// A media offer with its WHEP token, over the Rendezvous.
        async fn whep(&self, relay: &str, link: &str, token: &str, sdp: &str) -> Value {
            let (secret, key) = fragment(link);
            let payload = json!({ "v": 1, "type": "offer", "id": crate::local::base32(16), "secret": secret, "media": sdp, "token": token });
            crate::reach::punched::ask(&[relay.to_string()], &key, payload, Duration::from_millis(500), WAIT).await.expect("an answer")
        }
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

    /// Everything on loopback: the network listener (its room), the channel, a local relay and the
    /// Reach module on stand-ins that leave only the Punched path; its link.
    struct Live {
        network: Network,
        events: mpsc::UnboundedSender<AppEvent>,
        commands: mpsc::UnboundedReceiver<Command>,
        relay: stand_ins::FakeRelay,
        link: String,
        _channel: Channel,
        _reach: crate::reach::Reach,
    }

    async fn live() -> Live {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let (events, network_events) = mpsc::unbounded_channel();
        let (commands_tx, commands) = mpsc::unbounded_channel();
        let network = Network::start(0, network_events, commands_tx).await.unwrap();
        let channel = Channel::start(0, loopback(), network.room()).await.unwrap();
        let (offers, asked) = mpsc::unbounded_channel();
        tokio::spawn(channel.serve(network.room(), asked));
        let relay = stand_ins::relay().await;
        let router = stand_ins::router(Ipv4Addr::new(100, 72, 1, 9), stand_ins::Speaks::default()).await;
        let stun = vec![stand_ins::stun(std::net::SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 7), 40000)).await];
        let settings = crate::reach::Settings {
            stun,
            ssdp: router.ssdp,
            gateway: Some(router.gateway),
            pcp6: "[::1]:9".parse().unwrap(),
            ipv6: || None,
            wait: Duration::from_millis(1500),
            every: Duration::from_secs(60),
            lease: crate::reach::LEASE,
            lan: || Ipv4Addr::LOCALHOST,
            relays: vec![relay.url.clone()],
            rendezvous: "http://127.0.0.1:9/rendezvous/".into(),
            offers: Some(offers),
        };
        let ports = crate::reach::Ports { network: network.port(), media_udp: 9, channel: channel.port(), ipv6: false };
        let reach = crate::reach::Reach::start(ports, network.secret().into(), settings);
        let mut state = reach.state();
        let state = tokio::time::timeout(WAIT, state.wait_for(|s| s.checks.is_some())).await.unwrap().unwrap().clone();
        assert_eq!(state.text, "Friends anywhere can try; some networks may not connect");
        let link = state.link().unwrap().to_string();
        assert!(link.starts_with(&format!("http://127.0.0.1:9/rendezvous/#{}.", network.secret())), "{link}");
        Live { network, events, commands, relay, link, _channel: channel, _reach: reach }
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

        /// A Viewer through the data channel, past `hello`: its WHEP token.
        async fn viewer(&self, browser: &str) -> (Viewer, String) {
            let mut viewer = Viewer::join(&self.relay.url, &self.link).await;
            viewer.send(&fixture("hello-viewer").replace("5f0c6a1e-3b7d-4c2a-9e8f-1a2b3c4d5e6f", browser));
            let hello_ok = viewer.next().await;
            assert_eq!(hello_ok["type"], "hello_ok", "{hello_ok}");
            (viewer, hello_ok["token"].as_str().unwrap().to_string())
        }
    }

    #[tokio::test]
    async fn a_viewer_on_the_punched_path_joins_the_room_chats_reports_and_is_kicked_through_the_data_channel() {
        use crate::platform::testing::{FAKE_WHEP, FAKE_WHEP_SECRET, WHEP_REQUESTS};
        let mut live = live().await;
        let (mut viewer, token) = live.viewer("8f14e45f-0000-467f-a8f8-1ad2ab1d2e4c").await;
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

        // Its media offer reaches WHEP with its token and the answer comes back; refusals as the route's.
        let path = "channel-whep-test";
        assert_eq!(viewer.whep(&live.relay.url, &live.link, &token, "v=0 early").await["status"], 404, "no MediaMTX yet");
        live.events.send(AppEvent::Reader(Some(Reader { endpoint: direct::Endpoint::new(0, *FAKE_WHEP, FAKE_WHEP_SECRET), path: path.into() }))).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(viewer.whep(&live.relay.url, &live.link, "not-a-token", "v=0 stranger").await["status"], 403);
        let answer = viewer.whep(&live.relay.url, &live.link, &token, "v=0 punched offer").await;
        assert_eq!((answer["status"].as_u64(), answer["media"].as_str()), (Some(201), Some("v=0\r\no=- answer\r\n")));
        let seen: Vec<String> = WHEP_REQUESTS.lock().unwrap().iter().filter(|r| r.path.starts_with(&format!("/{path}/"))).map(|r| r.body.clone()).collect();
        assert_eq!(seen, ["v=0 punched offer"], "only the right token's offer reached MediaMTX");

        // Kick: `removed`, then the close the socket would get, then the channel goes; out of the room.
        live.events.send(AppEvent::ToRoom(ToRoom::Kick { id: "1b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed".into(), ban: false })).unwrap();
        assert_eq!(viewer.until(|m| m["type"] == "removed").await, json!({ "type": "removed", "banned": false }));
        assert_eq!(viewer.next().await, json!({ "type": "close", "code": 4403 }));
        socket_next(&mut ws, |m| m["type"] == "count" && m["viewers"] == json!([{ "name": "tavinho", "you": true }])).await;
        assert_eq!(viewer.whep(&live.relay.url, &live.link, &token, "v=0 after").await["status"], 403, "its token admits nothing more");
    }

    #[tokio::test]
    async fn end_stream_ends_a_punched_viewer_and_a_ban_keeps_it_out() {
        let mut live = live().await;
        let (mut viewer, _) = live.viewer("8f14e45f-1111-467f-a8f8-1ad2ab1d2e4c").await;
        viewer.send(&fixture("capabilities"));
        live.command(|c| matches!(c, Command::Room(r) if r.len() == 1)).await;
        live.events.send(AppEvent::ToRoom(ToRoom::Kick { id: "1b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed".into(), ban: true })).unwrap();
        assert_eq!(viewer.until(|m| m["type"] == "removed").await, json!({ "type": "removed", "banned": true }));
        assert_eq!(viewer.next().await, json!({ "type": "close", "code": 4403 }));
        // The same browser again: banned before it joins.
        let mut again = Viewer::join(&live.relay.url, &live.link).await;
        again.send(&fixture("hello-viewer").replace("5f0c6a1e-3b7d-4c2a-9e8f-1a2b3c4d5e6f", "8f14e45f-1111-467f-a8f8-1ad2ab1d2e4c"));
        assert_eq!(again.next().await, json!({ "type": "removed", "banned": true }));
        assert_eq!(again.next().await, json!({ "type": "close", "code": 4403 }));
        // Another browser from loopback: the Ban by IP holds it out too (loopback is one address).
        let mut other = Viewer::join(&live.relay.url, &live.link).await;
        other.send(&fixture("hello-viewer").replace("5f0c6a1e-3b7d-4c2a-9e8f-1a2b3c4d5e6f", "aaaaaaaa-2222-467f-a8f8-1ad2ab1d2e4c"));
        assert_eq!(other.next().await["type"], "removed", "the IP its channel's ICE selected is banned");
        let Command::Bans(bans) = live.command(|c| matches!(c, Command::Bans(_))).await else { unreachable!() };
        live.events.send(AppEvent::ToRoom(ToRoom::Unban { id: bans[0].id.clone() })).unwrap();
        live.command(|c| matches!(c, Command::Bans(b) if b.is_empty())).await;
        let (mut last, _) = live.viewer("aaaaaaaa-3333-467f-a8f8-1ad2ab1d2e4c").await;
        last.until(|m| m["type"] == "count").await;
        live.network.end().await;
        assert_eq!(last.until(|m| m["type"] == "ended").await, serde_json::from_str::<Value>(&fixture("ended")).unwrap());
        assert_eq!(last.next().await, serde_json::from_str::<Value>(&fixture("close")).unwrap(), "close.json: the End's code");
    }

    #[tokio::test]
    async fn no_hello_first_closes_with_4400_and_the_16th_viewer_with_4429() {
        let live = live().await;
        let mut rude = Viewer::join(&live.relay.url, &live.link).await;
        rude.send(r#"{"type":"chat_send","text":"hi"}"#);
        assert_eq!(rude.next().await, json!({ "type": "close", "code": 4400 }));
        let mut viewers = Vec::new();
        for i in 0..network::MAX_VIEWERS {
            let (secret, _) = fragment(&live.link);
            let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{}/api/ws/{secret}", live.network.port())).await.unwrap();
            ws.send(tungstenite::Message::Text(fixture("hello-viewer").replace("5f0c6a1e-3b7d", &format!("{i:08}-3b7d")).into())).await.unwrap();
            socket_next(&mut ws, |m| m["type"] == "hello_ok").await;
            viewers.push(ws);
        }
        let mut sixteenth = Viewer::join(&live.relay.url, &live.link).await;
        sixteenth.send(&fixture("hello-viewer"));
        assert_eq!(sixteenth.next().await, json!({ "type": "close", "code": 4429 }), "one limit for both transports");
    }

    /// An open, joined Viewer that says nothing: past its `hello`'s deadline, the loop wakes only
    /// for str0m's own timers and the Viewer's datagrams, never in a busy loop.
    #[tokio::test]
    async fn an_idle_joined_viewer_leaves_the_loop_asleep() {
        let live = live().await;
        let (mut viewer, _) = live.viewer("8f14e45f-4444-467f-a8f8-1ad2ab1d2e4c").await;
        viewer.send(&fixture("capabilities"));
        viewer.until(|m| m["type"] == "count" && m["watching"] == 1).await;
        tokio::time::sleep(network::HELLO_WAIT + Duration::from_secs(1)).await;
        let before = live._channel.turns.load(Ordering::Relaxed);
        tokio::time::sleep(Duration::from_secs(2)).await;
        let turns = live._channel.turns.load(Ordering::Relaxed) - before;
        assert!(turns < 100, "{turns} turns in 2 s of an idle Viewer");
        viewer.send(r#"{"type":"chat_send","text":"still here"}"#);
        assert_eq!(viewer.until(|m| m["type"] == "chat").await["text"], "still here", "and it still serves the Viewer");
    }

    #[test]
    fn mdns_candidates_are_dropped_from_an_offer() {
        let sdp = "v=0\r\na=candidate:1 1 udp 2113937151 0b4c1a2e-1111-2222-3333-444455556666.local 54321 typ host\r\na=candidate:2 1 udp 1677729535 198.51.100.4 54321 typ srflx raddr 0.0.0.0 rport 0\r\na=end-of-candidates\r\n";
        assert_eq!(without_mdns(sdp), "v=0\r\na=candidate:2 1 udp 1677729535 198.51.100.4 54321 typ srflx raddr 0.0.0.0 rport 0\r\na=end-of-candidates\r\n");
    }

    #[tokio::test]
    async fn the_answer_carries_the_host_and_server_reflexive_candidates() {
        let (_events, network_events) = mpsc::unbounded_channel();
        let (commands, _commands) = mpsc::unbounded_channel();
        let network = Network::start(0, network_events, commands).await.unwrap();
        let seen = std::net::SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 7), 40000);
        let settings = Settings { stun: vec![stand_ins::stun(seen).await], host: || IpAddr::V4(Ipv4Addr::LOCALHOST) };
        let channel = Channel::start(0, settings, network.room()).await.unwrap();
        let mut viewer = Rtc::builder().set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags())).build(Instant::now());
        viewer.add_local_candidate(Candidate::host("127.0.0.1:5000".parse().unwrap(), "udp").unwrap());
        let mut change = viewer.sdp_api();
        change.add_channel("room".into());
        let (offer, _) = change.apply().unwrap();
        let (offers, asked) = mpsc::unbounded_channel();
        tokio::spawn(channel.serve(network.room(), asked));
        let mut answer = Answer::default();
        for _ in 0..50 {
            let (reply, got) = oneshot::channel();
            offers.send(Asked { offer: Offer { data: Some(offer.to_sdp_string()), media: None, token: String::new() }, reply }).unwrap();
            answer = got.await.unwrap();
            if answer.data.as_deref().is_some_and(|a| a.contains("typ srflx")) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let sdp = answer.data.expect("a data-channel answer");
        assert!(sdp.contains(&format!("127.0.0.1 {} typ host", channel.port())), "{sdp}");
        assert!(sdp.contains("203.0.113.7 40000 typ srflx"), "what STUN saw from the channel's port: {sdp}");
        assert_eq!((answer.media, answer.status), (None, None), "no media offer, no media answer");
        let (reply, got) = oneshot::channel();
        offers.send(Asked { offer: Offer { data: Some("not an sdp".into()), ..Offer::default() }, reply }).unwrap();
        assert_eq!(got.await.unwrap(), Answer::default(), "an offer it can't take: no answer");
    }
}
