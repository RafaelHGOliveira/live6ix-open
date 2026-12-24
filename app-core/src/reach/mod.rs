//! The Reach module (spec, "Reach module", issue #30): who can watch, behind one interface. Given
//! the App's local ports and the Link secret, `Reach::start` gives back the Reach (`State`), the
//! links and `stop`, which releases everything the module holds.
//!
//! Its checks run at launch and again whenever the network changes (the LAN address moves, or the
//! public one, which a held Path is asked about every `RECHECK`), when the router stops granting the
//! Path that held, and, with a backoff, while no Path holds: STUN
//! for the public IPv4 and the mapping behavior, the router's WAN address over UPnP IGD or NAT-PMP,
//! and global IPv6. Comparing the WAN address with STUN's tells a public IPv4 from CGNAT or a
//! double NAT. With a public IPv4 (or a router that wouldn't tell its WAN address while STUN saw
//! one), the Mapped path (`mapped`, issue #31) maps the App's ports and its link reaches Friends
//! anywhere; its mappings go on a network change, on `stop` and when the module is dropped. Only
//! when the Mapped path failed, a global IPv6 address gives the IPv6 path (issue #32): the network
//! listener and the media hub serve on IPv6 too, and inbound pinholes for both ports, over UPnP
//! IGDv2 or PCP, go and come back as the mappings do. Only when neither holds, at least one STUN server answered and at least one
//! public Nostr relay took the App's subscription, the Punched path (`punched`, issue #33) gives a
//! link to the Rendezvous page, the Link secret and this Live's room key in its fragment: the
//! Viewers signal over the relays and get through by hole punching, which some networks don't
//! allow. The router is still asked for the other two every `RECHECK`, and their link takes its place
//! once granted. Its subscription, once opened, stays for the links already sent, whatever Path holds
//! after it, until `stop` or the module is dropped. The
//! LAN link is always among the links. **[NAT assumption]**
use crate::control::Event;
use crate::interfaces::Interfaces;
use serde::Serialize;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;
use std::sync::Mutex;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

pub use punched::{Answer, Asked, Offer, RoomKey};

mod mapped;
pub(crate) mod punched;
mod router;
pub(crate) mod stun;
#[cfg(test)]
pub(crate) mod stand_ins;

/// The STUN servers built in (spec): Google's and Cloudflare's. `config.json`'s `stun_servers`
/// overrides them; the Host page never shows them.
pub const STUN_SERVERS: [&str; 2] = ["stun.l.google.com:19302", "stun.cloudflare.com:3478"];
/// What the Card and the Host page say while the checks run, with no link yet (issue #63).
pub const CHECKING_TEXT: &str = "Checking who can watch…";
/// What the Card and the Host page say when only the LAN can watch.
pub const LAN_TEXT: &str = "Only people on this Wi-Fi can watch";
/// What they say when a Path reaches every Viewer: the Mapped one or the IPv6 one.
pub const ANYWHERE_TEXT: &str = "Friends anywhere can watch";
/// What they say when a Path reaches most Viewers but not all: the Punched one.
pub const TRY_TEXT: &str = "Friends anywhere can try; some networks may not connect";
/// The one next step under each Reach text (issue #34, worded by Rafael): no jargon, and never the
/// router or UPnP, which only the README's troubleshooting may mention.
pub const LAN_STEP: &str = "Send the link to people on this Wi-Fi. To reach friends elsewhere, try again from another internet connection.";
pub const ANYWHERE_STEP: &str = "Copy the link and send it to your friends.";
pub const TRY_STEP: &str = "Send the link. If a friend can't connect, ask them to switch between Wi-Fi and mobile data.";
/// How long a mapping is asked for, renewed at half: a mapping left by an App that died goes by
/// itself, unless the router grants only permanent ones.
pub const LEASE: Duration = Duration::from_secs(3600);
/// How often a held Path is asked about: a new public IPv4 (a reconnection of the ISP's) kills the
/// link, and a router that restarted forgot its mappings, with nothing on this PC to tell.
pub const RECHECK: Duration = Duration::from_secs(5 * 60);
/// The first wait before trying again when the router failed or no Path held; it doubles up to `RECHECK`.
pub const RETRY: Duration = Duration::from_secs(30);

/// The App's local ports the Paths open to the internet: the network listener (TCP) and the media
/// hub's UDP port (`media::Media::port`), which also carries the Punched path's peers. `ipv6`:
/// whether both serve on IPv6 too; without the listener the IPv6 path's link would lead nowhere, and
/// without the hub its Viewers would get the page and never the media, so it isn't tried.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ports {
    pub network: u16,
    pub udp: u16,
    pub ipv6: bool,
}

impl Ports {
    pub fn of(network: &crate::network::Network, media: &crate::media::Media) -> Ports {
        Ports { network: network.port(), udp: media.port(), ipv6: network.on_ipv6() && media.on_ipv6() }
    }
}

/// Where the checks go and how long they wait. `new` is the App's; the tests point it at stand-ins.
#[derive(Debug, Clone)]
pub struct Settings {
    /// `host:port` of each STUN server, asked in this order.
    pub stun: Vec<String>,
    /// Where SSDP's M-SEARCH goes: the multicast group, or a stand-in.
    pub ssdp: SocketAddr,
    /// The NAT-PMP and PCP gateway; none: `router`'s.
    pub gateway: Option<SocketAddr>,
    /// The router of the network this PC is on as the LAN address given (the App's `net::gateway`);
    /// none: `.1` of its /24, where most home routers sit.
    pub router: fn(Ipv4Addr) -> Option<Ipv4Addr>,
    /// Where PCP's pinhole requests go over IPv6: the App's is PCP's IPv6 anycast address (RFC
    /// 7488), as no API of the standard library names the IPv6 default router.
    pub pcp6: SocketAddr,
    /// This PC's global IPv6 address (`routed_ipv6`).
    pub ipv6: fn() -> Option<Ipv6Addr>,
    /// Each server's and router's wait for an answer.
    pub wait: Duration,
    /// How often the LAN address is looked at, for a network change.
    pub every: Duration,
    /// The Mapped path's lease (`LEASE`).
    pub lease: Duration,
    /// How often a held Path is asked about, its public address too, whatever its lease (`RECHECK`).
    pub recheck: Duration,
    /// The first wait before trying again after a failure (`RETRY`), doubled up to `recheck`.
    pub retry: Duration,
    /// This PC's LAN address (`network::lan_ip`).
    pub lan: fn() -> Ipv4Addr,
    /// The Punched path's public Nostr relays (`ws://` or `wss://`), all at once.
    pub relays: Vec<String>,
    /// The Rendezvous page's address, which the Punched link's fragment follows.
    pub rendezvous: String,
    /// Where the Punched path's offers go (`channel::serve`); none: the Punched path isn't tried.
    pub offers: Option<mpsc::UnboundedSender<Asked>>,
}

impl Settings {
    /// The App's: the built-in STUN servers, Nostr relays and Rendezvous page, unless the config
    /// names others (`stun`, `relays`, `rendezvous`). The Punched path waits for its `offers`.
    pub fn new(stun: Option<&[String]>, relays: Option<&[String]>, rendezvous: Option<&str>) -> Settings {
        let given = |list: Option<&[String]>| list.filter(|l| !l.is_empty()).map(<[String]>::to_vec);
        let stun = given(stun).unwrap_or_else(|| STUN_SERVERS.iter().map(|s| s.to_string()).collect());
        let (page, built_in) = punched::built_in();
        Settings {
            stun,
            ssdp: SocketAddr::from(([239, 255, 255, 250], 1900)),
            gateway: None,
            router: |_| None,
            pcp6: SocketAddr::from((Ipv6Addr::new(0x2001, 1, 0, 0, 0, 0, 0, 1), 5351)),
            ipv6: routed_ipv6,
            wait: Duration::from_secs(2),
            every: Duration::from_secs(5),
            lease: LEASE,
            recheck: RECHECK,
            retry: RETRY,
            lan: crate::network::lan_ip,
            relays: given(relays).unwrap_or(built_in),
            rendezvous: rendezvous.filter(|r| !r.is_empty()).map_or(page, String::from),
            offers: None,
        }
    }

    /// The Windows e2e's (`SCREEN_SHARE_PUNCHED`): no router answers and no IPv6 address counts, so
    /// only the Punched path can hold, with these STUN servers and relays.
    pub fn punched_only(self) -> Settings {
        let silent = SocketAddr::from((Ipv4Addr::LOCALHOST, 9));
        Settings { ssdp: silent, gateway: Some(silent), pcp6: SocketAddr::from((Ipv6Addr::LOCALHOST, 9)), ipv6: || None, ..self }
    }

    /// The App's on loopback alone (`Interfaces::Loopback`): `punched_only`, and of the STUN servers
    /// only the ones there. With none the Reach is the LAN's, and nothing outside this PC is asked.
    pub fn loopback_only(self) -> Settings {
        let stun = self.stun.iter().filter(|s| s.parse::<SocketAddr>().is_ok_and(|addr| addr.ip().is_loopback())).cloned().collect();
        Settings { stun, ..self.punched_only() }
    }
}

/// Who can watch: the Reach text's case. The Mapped and IPv6 paths reach Friends anywhere; the
/// Punched one lets them try.
#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// The checks run: no link to send yet, not even the LAN's (issue #63).
    Checking,
    Lan,
    /// Friends anywhere can try: a Path that some networks can't get through.
    Try,
    Anywhere,
}

impl Scope {
    pub fn text(self) -> &'static str {
        match self {
            Scope::Checking => CHECKING_TEXT,
            Scope::Lan => LAN_TEXT,
            Scope::Try => TRY_TEXT,
            Scope::Anywhere => ANYWHERE_TEXT,
        }
    }

    /// The next step the Card and the Host page show under the text.
    pub fn step(self) -> &'static str {
        match self {
            Scope::Checking => "",
            Scope::Lan => LAN_STEP,
            Scope::Try => TRY_STEP,
            Scope::Anywhere => ANYWHERE_STEP,
        }
    }
}

/// A way in for the Viewers: the LAN's, the Mapped path's port mapping, the IPv6 path's global
/// address with its pinholes, or the Punched path's Rendezvous. The Paths are tried in this order,
/// the LAN's aside.
#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Path {
    Lan,
    Mapped,
    Ipv6,
    Punched,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Link {
    pub path: Path,
    pub url: String,
}

/// How the NAT maps one local socket, from two STUN servers' answers: the same public address for
/// both, or a new one for each destination (hole punching then rarely works).
#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Mapping {
    EndpointIndependent,
    EndpointDependent,
}

/// Which protocol gave the router's WAN address.
#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Router {
    Upnp,
    NatPmp,
}

/// What the WAN address and STUN's say together.
#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// The router's WAN address is the one the internet sees.
    PublicIpv4,
    /// The ISP's NAT: a WAN address in 100.64.0.0/10, or one STUN doesn't see.
    Cgnat,
    /// The router sits behind another router: its WAN address is private.
    DoubleNat,
    /// The router was silent, or no STUN server answered.
    Unknown,
}

/// The checks' results.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Checks {
    /// The public IPv4 STUN saw.
    pub stun: Option<Ipv4Addr>,
    pub mapping: Option<Mapping>,
    pub router: Option<Router>,
    /// The router's WAN address.
    pub wan: Option<Ipv4Addr>,
    pub verdict: Verdict,
    /// This PC's global IPv6 address.
    pub ipv6: Option<Ipv6Addr>,
}

/// The Reach as the Host page gets it (reach.json): who can watch, its text and next step, the
/// Paths tried, the links, and the checks (none while they run).
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct State {
    pub reach: Scope,
    pub text: String,
    pub step: String,
    pub tried: Vec<Path>,
    pub links: Vec<Link>,
    pub checks: Option<Checks>,
}

impl State {
    /// While the checks run: no link at all, so the Broadcaster never sends the LAN's for a few
    /// seconds before the internet's comes (issue #63).
    fn checking() -> State {
        State { reach: Scope::Checking, text: Scope::Checking.text().into(), step: Scope::Checking.step().into(), tried: Vec::new(), links: Vec::new(), checks: None }
    }

    #[cfg(test)]
    fn lan(url: String, checks: Option<Checks>) -> State {
        State { reach: Scope::Lan, text: Scope::Lan.text().into(), step: Scope::Lan.step().into(), tried: Vec::new(), links: vec![Link { path: Path::Lan, url }], checks }
    }

    /// The Reach once the checks are done: `internet`, the link of the Path that holds (Mapped,
    /// IPv6 or Punched), comes before the LAN's.
    fn checked(lan: String, internet: Option<Link>, tried: Vec<Path>, checks: Checks) -> State {
        let reach = match internet.as_ref().map(|l| l.path) {
            None => Scope::Lan,
            Some(Path::Punched) => Scope::Try,
            Some(_) => Scope::Anywhere,
        };
        let mut links: Vec<Link> = internet.into_iter().collect();
        links.push(Link { path: Path::Lan, url: lan });
        State { reach, text: reach.text().into(), step: reach.step().into(), tried, links, checks: Some(checks) }
    }

    /// The LAN link: always among the links.
    pub fn lan_link(&self) -> Option<&str> {
        self.links.iter().find(|l| l.path == Path::Lan).map(|l| l.url.as_str())
    }

    /// The link to send: the internet's when a Path holds, else the LAN's.
    pub fn link(&self) -> Option<&str> {
        self.links.first().map(|l| l.url.as_str())
    }
}

/// The address the media hub advertises for its UDP port while a Path holds: the Mapped path's
/// public IPv4 or the IPv6 path's global address. The hub reads it for each new peer
/// (`media::Settings::public`).
static ADVERTISED: Mutex<Option<IpAddr>> = Mutex::new(None);

pub fn advertised() -> Option<IpAddr> {
    *ADVERTISED.lock().unwrap()
}

fn advertise(public: Option<IpAddr>) {
    *ADVERTISED.lock().unwrap() = public;
}

pub fn verdict(stun: Option<Ipv4Addr>, wan: Option<Ipv4Addr>) -> Verdict {
    let Some(wan) = wan else { return Verdict::Unknown };
    // 100.64.0.0/10, RFC 6598's shared address space.
    if wan.octets()[0] == 100 && wan.octets()[1] & 0xc0 == 64 {
        return Verdict::Cgnat;
    }
    if wan.is_private() {
        return Verdict::DoubleNat;
    }
    match stun {
        Some(seen) if seen == wan => Verdict::PublicIpv4,
        Some(_) => Verdict::Cgnat,
        None => Verdict::Unknown,
    }
}

/// 2000::/3, the global unicast range, outside the documentation prefix 2001:db8::/32.
fn global(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    s[0] & 0xe000 == 0x2000 && !(s[0] == 0x2001 && s[1] == 0x0db8)
}

/// The global IPv6 address the OS would send to the internet from (no packet is sent).
pub fn routed_ipv6() -> Option<Ipv6Addr> {
    global_ipv6(SocketAddr::from((Ipv6Addr::new(0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8888), 53)))
}

/// The address the OS would send to `route` from, when it is a global one.
fn global_ipv6(route: SocketAddr) -> Option<Ipv6Addr> {
    let udp = std::net::UdpSocket::bind((Interfaces::here().v6(), 0)).ok()?;
    udp.connect(route).ok()?;
    match udp.local_addr().ok()? {
        SocketAddr::V6(local) if global(*local.ip()) => Some(*local.ip()),
        _ => None,
    }
}

/// NAT-PMP's and PCP's gateway: the settings', the router the OS names, or `.1` of `lan`'s /24.
fn gateway(settings: &Settings, lan: Ipv4Addr) -> SocketAddr {
    let o = lan.octets();
    settings.gateway.unwrap_or_else(|| {
        let router = (settings.router)(lan).unwrap_or(Ipv4Addr::new(o[0], o[1], o[2], 1));
        SocketAddr::V4(SocketAddrV4::new(router, 5351))
    })
}

/// The address to map on: STUN's, unless the router's WAN address says a NAT sits further out.
fn mappable(checks: &Checks) -> Option<Ipv4Addr> {
    checks.stun.filter(|_| matches!(checks.verdict, Verdict::PublicIpv4 | Verdict::Unknown))
}

async fn check(settings: &Settings, lan: Ipv4Addr) -> Checks {
    let gateway = gateway(settings, lan);
    let (seen, wan) = tokio::join!(stun::probe(&settings.stun, settings.wait), router::wan(settings.ssdp, Some(gateway), settings.wait));
    let ipv6 = (settings.ipv6)();
    Checks { stun: seen.public, mapping: seen.mapping, router: wan.map(|w| w.0), wan: wan.map(|w| w.1), verdict: verdict(seen.public, wan.map(|w| w.1)), ipv6 }
}

/// The running module. Drop it or `stop` it: its checks end and its mappings are removed.
pub struct Reach {
    state: watch::Receiver<State>,
    quit: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl Reach {
    /// Starts the checks at once; the Reach is Checking, with no link, until they end. The room
    /// key of the Punched link is new with each module, as the Link secret is with each Live.
    pub fn start(ports: Ports, secret: String, settings: Settings) -> Reach {
        let room = punched::Keys::new();
        let mut lan = (settings.lan)();
        let (tx, state) = watch::channel(State::checking());
        let (quit, quitting) = watch::channel(false);
        let task = tokio::spawn(async move {
            let (mut quitting, mut kept) = (quitting, Kept::default());
            loop {
                let gateways = mapped::Gateways { ssdp: settings.ssdp, gateway: gateway(&settings, lan), pcp6: settings.pcp6, lan, wait: settings.wait, lease: settings.lease, quit: quitting.clone() };
                // `hold` leaves the Reach Checking when it returns for a new network, and as it was
                // when it returns to try the same one again.
                if hold(ports, (&secret, &room), &settings, &mut lan, &mut kept, &gateways, &tx, &mut quitting).await {
                    return;
                }
            }
        });
        Reach { state, quit, task }
    }

    /// The Reach now and each change.
    pub fn state(&self) -> watch::Receiver<State> {
        self.state.clone()
    }

    /// Releases everything: the checks end and the mappings and pinholes are removed.
    pub async fn stop(mut self) {
        self.quit.send_replace(true);
        let _ = (&mut self.task).await;
    }
}

impl Drop for Reach {
    /// The task removes the mappings and ends, while the runtime runs.
    fn drop(&mut self) {
        self.quit.send_replace(true);
    }
}

/// The link on `ip`: an IPv6 address in brackets.
fn link(ip: impl Into<IpAddr>, port: u16, secret: &str) -> String {
    format!("http://{}/{secret}", SocketAddr::new(ip.into(), port))
}

/// The Punched path's link: the Rendezvous page, the Link secret and the room key in the fragment,
/// which no request carries (the page takes both out of the address bar at once).
fn punched_link(rendezvous: &str, secret: &str, key: &RoomKey) -> String {
    format!("{rendezvous}#{secret}.{}", key.text())
}

/// What one turn of `hold` leaves the next.
#[derive(Default)]
struct Kept {
    /// How many turns in a row found no Path.
    misses: u32,
    /// The Punched path's signaling, once it was needed: people may have its link, which stays good (the
    /// secret and the room key are the module's) whatever Path holds after it.
    rendezvous: Option<punched::Rendezvous>,
}

/// The Mapped path, then the IPv6 path when it failed: what the router can give. `tried` gets each.
async fn routed(ports: Ports, checks: &Checks, g: &mapped::Gateways, tried: &mut Vec<Path>) -> Option<mapped::Held> {
    if let Some(public) = mappable(checks) {
        tried.push(Path::Mapped);
        if let Some(held) = mapped::map(g, ports, public).await {
            return Some(held);
        }
    }
    let ipv6 = checks.ipv6.filter(|_| ports.ipv6)?;
    tried.push(Path::Ipv6);
    mapped::pinhole(g, ports, ipv6).await
}

/// One network's turn: the checks, the router's Paths (`routed`), then the Punched path when they
/// failed; then the mappings or pinholes held (renewed), until an address moves, the router stops
/// granting them or the module quits, and removed. While the Punched path holds, the router's are tried
/// again now and then and take its place once granted, and give it back when lost. With no Path, until
/// it is time to try again. True: quit.
#[allow(clippy::too_many_arguments)]
async fn hold(ports: Ports, (secret, room): (&str, &punched::Keys), settings: &Settings, lan: &mut Ipv4Addr, kept: &mut Kept, g: &mapped::Gateways, tx: &watch::Sender<State>, quitting: &mut watch::Receiver<bool>) -> bool {
    let checks = tokio::select! {
        checks = check(settings, *lan) => checks,
        _ = quitting.changed() => return true,
    };
    let mut tried = Vec::new();
    let mut held = routed(ports, &checks, g, &mut tried).await;
    // Neither holds: the Rendezvous, when STUN saw this PC from outside (the media's hole needs it)
    // and a relay takes the subscription. Hole punching may still fail, which the Reach text says.
    let mut punched = false;
    if held.is_none()
        && checks.stun.is_some()
        && !settings.relays.is_empty()
        && let Some(offers) = &settings.offers
    {
        tried.push(Path::Punched);
        // An earlier turn's goes first: both would answer each offer.
        kept.rendezvous = None;
        kept.rendezvous = tokio::select! {
            opened = punched::open(&settings.relays, room, secret, offers.clone(), settings.wait) => opened,
            _ = quitting.changed() => return true,
        };
        punched = kept.rendezvous.is_some();
    }
    // The network changed during the checks: their links would name the old one. Start over, Checking,
    // with nothing published.
    let now = (settings.lan)();
    if now != *lan {
        tell(tx, State::checking());
        advertise(None);
        if let Some(h) = held {
            h.remove(g).await;
        }
        (*lan, kept.misses) = (now, 0);
        return false;
    }
    let lan_link = link(*lan, ports.network, secret);
    let punched_link = punched.then(|| Link { path: Path::Punched, url: punched_link(&settings.rendezvous, secret, &room.room_key()) });
    let publish = |held: &Option<mapped::Held>, tried: &[Path], checks: &Checks| {
        advertise(held.as_ref().map(mapped::Held::public));
        let internet = held.as_ref().map(|h| {
            let path = if h.public().is_ipv6() { Path::Ipv6 } else { Path::Mapped };
            Link { path, url: link(h.public(), h.link_port(), secret) }
        });
        tell(tx, State::checked(lan_link.clone(), internet.or_else(|| punched_link.clone()), tried.to_vec(), checks.clone()));
    };
    publish(&held, &tried, &checks);
    // What comes next by itself: the mappings asked for again; over the Punched path, the router asked
    // for them; with no Path at all, the whole turn again.
    let mut next = match &held {
        Some(h) => due(h, settings),
        None if punched => climb_at(settings, 0),
        None => tokio::time::Instant::now() + backoff(settings, kept.misses),
    };
    kept.misses = if held.is_none() && !punched { kept.misses + 1 } else { 0 };
    // `falls`: how many times the router took back what replaced the Punched path.
    let (mut failures, mut refusals, mut falls) = (0, 0, 0);
    let over = loop {
        if *quitting.borrow() {
            break Over::Quit;
        }
        tokio::select! {
            _ = quitting.changed() => break Over::Quit,
            _ = tokio::time::sleep(settings.every) => {
                let now = (settings.lan)();
                if now != *lan {
                    *lan = now;
                    break Over::Moved;
                }
            }
            _ = tokio::time::sleep_until(next) => {
                let Some(h) = held.as_mut() else {
                    if !punched {
                        break Over::Again;
                    }
                    let checks = tokio::select! {
                        checks = check(settings, *lan) => checks,
                        _ = quitting.changed() => break Over::Quit,
                    };
                    let mut tried = Vec::new();
                    held = routed(ports, &checks, g, &mut tried).await;
                    let now = (settings.lan)();
                    if now != *lan {
                        *lan = now;
                        break Over::Moved;
                    }
                    next = climb_at(settings, falls);
                    // Only once granted: until then the Punched link is the one shown. It goes on working
                    // after that, for whoever has it.
                    if let Some(h) = &held {
                        (failures, refusals, next) = (0, 0, due(h, settings));
                        publish(&held, &tried, &checks);
                    }
                    continue;
                };
                let still = tokio::select! {
                    still = still(h, g, settings) => still,
                    _ = quitting.changed() => break Over::Quit,
                };
                match still {
                    Still::Holds => {
                        (failures, refusals) = (0, 0);
                        next = due(h, settings);
                    }
                    Still::Moved => break Over::Moved,
                    // The link stays while it may work: a router silent for a moment cuts nobody.
                    Still::Unknown { internet } => {
                        refusals += u32::from(internet);
                        if refusals < REFUSALS {
                            next = tokio::time::Instant::now() + backoff(settings, failures);
                            failures += 1;
                            continue;
                        }
                        if !punched {
                            break Over::Again;
                        }
                        // Back to the Punched link, the same one, never gone.
                        falls += 1;
                        next = climb_at(settings, falls);
                        let lost = held.take();
                        publish(&held, &tried, &checks);
                        if let Some(h) = lost {
                            h.remove(g).await;
                        }
                    }
                }
            }
        }
    };
    if over == Over::Moved {
        // Checking at once: the old links stop being offered before the old router's mappings are
        // removed, which may wait on it.
        tell(tx, State::checking());
        kept.misses = 0;
    }
    // Again: the link stays as it is until the new turn publishes its own, the same one if it holds.
    if over != Over::Again {
        advertise(None);
    }
    if let Some(h) = held {
        h.remove(g).await;
    }
    over == Over::Quit
}

/// Failed renewals in a row, with the internet there, after which the Paths are tried again.
const REFUSALS: u32 = 3;

/// Why a turn of `hold` ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Over {
    Quit,
    /// The LAN or the public address changed: every link of this turn is dead.
    Moved,
    /// No Path held, or the router stopped granting this one: the same network, tried again.
    Again,
}

/// What asking about a held Path said (`still`).
enum Still {
    Holds,
    Moved,
    /// The router refused or was silent. `internet`: a STUN server answered meanwhile.
    Unknown { internet: bool },
}

/// Whether `h` still holds: its mappings asked for again and the router's own word for the public
/// address, STUN's when the router didn't answer, and for the IPv6 path the PC's address.
async fn still(h: &mut mapped::Held, g: &mapped::Gateways, settings: &Settings) -> Still {
    if let IpAddr::V6(ip) = h.public()
        && gone(ip, (settings.ipv6)(), |ip| std::net::UdpSocket::bind((ip, 0)).is_ok())
    {
        return Still::Moved;
    }
    match h.renew(g).await {
        mapped::Renewal::Same => Still::Holds,
        mapped::Renewal::Moved => Still::Moved,
        mapped::Renewal::Failed => match (stun::probe(&settings.stun, settings.wait).await.public, h.public()) {
            (Some(seen), IpAddr::V4(ip)) if seen != ip => Still::Moved,
            (seen, _) => Still::Unknown { internet: seen.is_some() },
        },
    }
}

/// Whether the IPv6 path's address no longer reaches this PC, whose global address is `now`. In
/// another /64 the ISP gave a new prefix: the old address is still on the PC, and still binds, until
/// its lifetime ends, but nothing is routed to it. In the same /64 (or with none now) it is one
/// Windows may only have stopped preferring, a temporary one: its link works while the PC has it.
fn gone(held: Ipv6Addr, now: Option<Ipv6Addr>, binds: impl Fn(Ipv6Addr) -> bool) -> bool {
    match now {
        Some(now) if now == held => false,
        Some(now) if now.segments()[..4] != held.segments()[..4] => true,
        _ => !binds(held),
    }
}

/// When a held Path is asked about next: at half its lease, and every `recheck` at the latest.
fn due(h: &mapped::Held, settings: &Settings) -> tokio::time::Instant {
    let slow = tokio::time::Instant::now() + settings.recheck;
    h.renew_at().map_or(slow, |at| at.min(slow))
}

/// When the router is asked again while the Punched path holds: every `recheck`, twice as far apart
/// after each time it took a mapping back (`falls`), so the link doesn't go back and forth.
fn climb_at(settings: &Settings, falls: u32) -> tokio::time::Instant {
    tokio::time::Instant::now() + settings.recheck.saturating_mul(1 << falls.min(6))
}

/// The wait before try `n` (from 0) again: `retry`, doubled each time up to `recheck`.
fn backoff(settings: &Settings, n: u32) -> Duration {
    settings.retry.saturating_mul(1 << n.min(16)).min(settings.recheck)
}

/// `state` to whoever follows it, only when it is another one: a turn that found the same says nothing.
fn tell(tx: &watch::Sender<State>, state: State) {
    tx.send_if_modified(|now| {
        let other = *now != state;
        *now = state;
        other
    });
}

/// Each Reach to the Host pages and the headless stdout (`Event::Reach`), and to `card`; the link
/// to send (`State::link`: the internet's, else the LAN's) to the link field (`Event::Link`)
/// whenever it changes. Ends with the module or `events`.
pub async fn forward(mut state: watch::Receiver<State>, events: mpsc::UnboundedSender<Event>, card: impl Fn(&State)) {
    let mut link = None;
    loop {
        let now = state.borrow_and_update().clone();
        card(&now);
        if let Some(url) = now.link().filter(|l| link.as_deref() != Some(*l)) {
            link = Some(url.to_string());
            let _ = events.send(Event::Link { url: url.to_string() });
        }
        if events.send(Event::Reach(now)).is_err() || state.changed().await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    const PUBLIC: Ipv4Addr = Ipv4Addr::new(203, 0, 113, 7);
    const SECRET: &str = "abcdefghijklmnopqrstuvwxyz";
    const PORTS: Ports = Ports { network: 8190, udp: 8189, ipv6: true };

    fn lan() -> Ipv4Addr {
        Ipv4Addr::new(192, 168, 1, 20)
    }

    /// Settings with every check on a stand-in (or a silent address). The wait is what a stand-in
    /// that answers may take on a busy host (the suite runs niced beside the VPS's services), and
    /// what a silent one costs.
    fn settings(stun: Vec<String>, ssdp: SocketAddr, nat_pmp: SocketAddr) -> Settings {
        let _ = rustls::crypto::ring::default_provider().install_default();
        Settings { stun, ssdp, gateway: Some(nat_pmp), router: |_| None, pcp6: "[::1]:9".parse().unwrap(), ipv6: || None, wait: Duration::from_millis(1500), every: Duration::from_millis(20), lease: LEASE, recheck: RECHECK, retry: RETRY, lan, relays: Vec::new(), rendezvous: RENDEZVOUS.into(), offers: None }
    }

    /// The first Reach with its checks done.
    async fn checked(reach: &Reach) -> State {
        let mut state = reach.state();
        tokio::time::timeout(Duration::from_secs(30), state.wait_for(|s| s.checks.is_some())).await.expect("checks in time").unwrap().clone()
    }

    fn only_lan(state: &State) {
        assert_eq!((state.reach, state.text.as_str()), (Scope::Lan, "Only people on this Wi-Fi can watch"));
        assert_eq!(state.links, [Link { path: Path::Lan, url: format!("http://192.168.1.20:8190/{SECRET}") }], "the LAN link, always");
    }

    async fn two_stuns(seen: Ipv4Addr) -> Vec<String> {
        vec![stand_ins::stun(SocketAddrV4::new(seen, 40000)).await, stand_ins::stun(SocketAddrV4::new(seen, 40000)).await]
    }

    #[tokio::test]
    async fn a_wan_address_stun_also_sees_is_a_public_ipv4() {
        let igd = stand_ins::igd(PUBLIC).await;
        let (_quiet, nat_pmp) = stand_ins::silent().await;
        let reach = Reach::start(PORTS, SECRET.into(), settings(two_stuns(PUBLIC).await, igd.ssdp, nat_pmp));
        assert_eq!(*reach.state().borrow(), State::checking(), "no link while the checks run, not even the LAN's");
        let state = checked(&reach).await;
        let checks = Checks { stun: Some(PUBLIC), mapping: Some(Mapping::EndpointIndependent), router: Some(Router::Upnp), wan: Some(PUBLIC), verdict: Verdict::PublicIpv4, ipv6: None };
        assert_eq!(state.checks, Some(checks));
        assert_eq!((state.reach, state.text.as_str(), state.tried.as_slice()), (Scope::Lan, LAN_TEXT, [Path::Mapped].as_slice()), "this IGD maps nothing");
        assert_eq!(igd.actions.lock().unwrap()[..2], ["upnp GetExternalIPAddress", "upnp AddPortMapping TCP 8190 3600"]);
        reach.stop().await;
    }

    #[tokio::test]
    async fn a_wan_address_in_100_64_is_cgnat() {
        let igd = stand_ins::igd(Ipv4Addr::new(100, 72, 1, 9)).await;
        let (_quiet, nat_pmp) = stand_ins::silent().await;
        let reach = Reach::start(PORTS, SECRET.into(), settings(two_stuns(PUBLIC).await, igd.ssdp, nat_pmp));
        let checks = checked(&reach).await.checks.unwrap();
        assert_eq!((checks.router, checks.wan, checks.verdict), (Some(Router::Upnp), Some(Ipv4Addr::new(100, 72, 1, 9)), Verdict::Cgnat));
    }

    #[tokio::test]
    async fn a_wan_address_stun_does_not_see_is_cgnat_and_nat_pmp_answers_a_router_without_upnp() {
        let (_quiet, ssdp) = stand_ins::silent().await;
        let nat_pmp = stand_ins::nat_pmp(Ipv4Addr::new(198, 51, 100, 4)).await;
        let reach = Reach::start(PORTS, SECRET.into(), settings(two_stuns(PUBLIC).await, ssdp, nat_pmp));
        let state = checked(&reach).await;
        let checks = state.checks.clone().unwrap();
        assert_eq!((checks.stun, checks.router, checks.wan, checks.verdict), (Some(PUBLIC), Some(Router::NatPmp), Some(Ipv4Addr::new(198, 51, 100, 4)), Verdict::Cgnat));
        only_lan(&state);
        assert!(state.tried.is_empty(), "a NAT further out: nothing to map");
    }

    #[tokio::test]
    async fn a_private_wan_address_is_a_double_nat() {
        let igd = stand_ins::igd(Ipv4Addr::new(192, 168, 0, 10)).await;
        let (_quiet, nat_pmp) = stand_ins::silent().await;
        let reach = Reach::start(PORTS, SECRET.into(), settings(two_stuns(PUBLIC).await, igd.ssdp, nat_pmp));
        let checks = checked(&reach).await.checks.unwrap();
        assert_eq!((checks.wan, checks.verdict), (Some(Ipv4Addr::new(192, 168, 0, 10)), Verdict::DoubleNat));
    }

    #[tokio::test]
    async fn a_silent_router_leaves_the_verdict_unknown_and_stun_still_tells_the_mapping() {
        let (_quiet, ssdp) = stand_ins::silent().await;
        let (_still, nat_pmp) = stand_ins::silent().await;
        let stun = vec![stand_ins::stun(SocketAddrV4::new(PUBLIC, 40000)).await, stand_ins::stun(SocketAddrV4::new(PUBLIC, 40001)).await];
        let reach = Reach::start(PORTS, SECRET.into(), settings(stun, ssdp, nat_pmp));
        let state = checked(&reach).await;
        let checks = Checks { stun: Some(PUBLIC), mapping: Some(Mapping::EndpointDependent), router: None, wan: None, verdict: Verdict::Unknown, ipv6: None };
        assert_eq!(state.checks, Some(checks));
        only_lan(&state);
    }

    #[tokio::test]
    async fn silent_stun_servers_and_router_still_give_the_lan_its_link() {
        let (_a, stun) = stand_ins::silent().await;
        let (_b, other) = stand_ins::silent().await;
        let (_c, ssdp) = stand_ins::silent().await;
        let (_d, nat_pmp) = stand_ins::silent().await;
        let reach = Reach::start(PORTS, SECRET.into(), settings(vec![stun.to_string(), other.to_string()], ssdp, nat_pmp));
        let state = checked(&reach).await;
        assert_eq!(state.checks.as_ref().map(|c| (c.stun, c.mapping, c.verdict)), Some((None, None, Verdict::Unknown)));
        only_lan(&state);
    }

    static LAN: AtomicU32 = AtomicU32::new(0xc0a8_0114);

    #[tokio::test]
    async fn a_network_change_checks_again_with_the_new_lan_link_and_stop_ends_it() {
        let (_quiet, ssdp) = stand_ins::silent().await;
        let nat_pmp = stand_ins::nat_pmp(PUBLIC).await;
        let s = Settings { lan: || Ipv4Addr::from(LAN.load(Ordering::Relaxed)), ..settings(two_stuns(PUBLIC).await, ssdp, nat_pmp) };
        let reach = Reach::start(PORTS, SECRET.into(), s);
        assert_eq!(checked(&reach).await.checks.unwrap().verdict, Verdict::PublicIpv4);
        LAN.store(u32::from(Ipv4Addr::new(10, 0, 0, 5)), Ordering::Relaxed);
        let mut state = reach.state();
        let moved = tokio::time::timeout(Duration::from_secs(30), state.wait_for(|s| s.lan_link() == Some(&format!("http://10.0.0.5:8190/{SECRET}")) && s.checks.is_some())).await.expect("checked again").unwrap().clone();
        assert_eq!(moved.checks.unwrap().verdict, Verdict::PublicIpv4);
        reach.stop().await;
        assert!(state.changed().await.is_err(), "nothing runs after stop");
    }

    static SWITCHED: AtomicU32 = AtomicU32::new(0xc0a8_0114);

    #[tokio::test]
    async fn a_network_change_during_the_checks_never_publishes_the_old_lan_link() {
        let (_a, stun) = stand_ins::silent().await;
        let (_b, ssdp) = stand_ins::silent().await;
        let (_c, nat_pmp) = stand_ins::silent().await;
        let s = Settings { lan: || Ipv4Addr::from(SWITCHED.load(Ordering::Relaxed)), ..settings(vec![stun.to_string()], ssdp, nat_pmp) };
        let reach = Reach::start(PORTS, SECRET.into(), s);
        // The silent checks take `wait`: the PC moves to another network meanwhile.
        SWITCHED.store(u32::from(Ipv4Addr::new(10, 0, 0, 5)), Ordering::Relaxed);
        let state = checked(&reach).await;
        assert_eq!(state.lan_link(), Some(format!("http://10.0.0.5:8190/{SECRET}").as_str()), "never the old network's link");
        reach.stop().await;
    }

    #[tokio::test]
    async fn forward_sends_each_reach_and_the_link_once_per_change() {
        let (tx, state) = watch::channel(State::checking());
        let (events, mut seen) = mpsc::unbounded_channel();
        let cards = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let card = cards.clone();
        let task = tokio::spawn(forward(state, events, move |s: &State| card.lock().unwrap().push(s.text.clone())));
        assert!(matches!(seen.recv().await, Some(Event::Reach(s)) if s.reach == Scope::Checking), "no link while checking");
        let checks = Checks { stun: None, mapping: None, router: None, wan: None, verdict: Verdict::Unknown, ipv6: None };
        tx.send_replace(State::lan("http://192.168.1.20:8190/a".into(), Some(checks.clone())));
        assert_eq!(seen.recv().await, Some(Event::Link { url: "http://192.168.1.20:8190/a".into() }));
        assert!(matches!(seen.recv().await, Some(Event::Reach(s)) if s.checks.is_some()));
        tx.send_replace(State::lan("http://192.168.1.20:8190/a".into(), Some(checks)));
        assert!(matches!(seen.recv().await, Some(Event::Reach(s)) if s.checks.is_some()), "the same link isn't sent again");
        drop(tx);
        task.await.unwrap();
        assert_eq!(cards.lock().unwrap().as_slice(), [CHECKING_TEXT, LAN_TEXT, LAN_TEXT]);
    }

    #[test]
    fn the_checking_reach_message_is_reach_checking_json() {
        let fixture: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(format!("{}/../docs/protocol/reach-checking.json", env!("CARGO_MANIFEST_DIR"))).unwrap()).unwrap();
        assert_eq!(serde_json::to_value(Event::Reach(State::checking())).unwrap(), fixture);
    }

    use stand_ins::{Grants, Speaks};

    fn speaks(upnp: Option<Grants>, nat_pmp: Option<Grants>, pcp: Option<Grants>) -> Speaks {
        Speaks { upnp, nat_pmp, pcp, ..Speaks::default() }
    }

    /// A Reach on `router`, with STUN seeing `PUBLIC`.
    async fn on(router: &stand_ins::FakeRouter) -> Reach {
        Reach::start(PORTS, SECRET.into(), settings(two_stuns(PUBLIC).await, router.ssdp, router.gateway))
    }

    fn mapped(state: &State) {
        assert_eq!((state.reach, state.text.as_str(), state.tried.as_slice()), (Scope::Anywhere, "Friends anywhere can watch", [Path::Mapped].as_slice()));
        let links = [Link { path: Path::Mapped, url: format!("http://203.0.113.7:8190/{SECRET}") }, Link { path: Path::Lan, url: format!("http://192.168.1.20:8190/{SECRET}") }];
        assert_eq!(state.links, links, "the internet link first, the LAN link stays");
        assert_eq!(state.link(), Some(links[0].url.as_str()));
    }

    /// Waits until `router`'s log holds `entries`, in order, after what it held before.
    async fn logged(router: &stand_ins::FakeRouter, entries: &[&str]) {
        let ok = || {
            let log = router.log();
            let mut rest = log.iter();
            entries.iter().all(|e| rest.any(|l| l == e))
        };
        for _ in 0..1500 {
            if ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("{entries:?} not in {:?}", router.log());
    }

    fn mapping_requests(router: &stand_ins::FakeRouter) -> Vec<String> {
        router.log().into_iter().filter(|l| !l.ends_with("GetExternalIPAddress") && l != "nat-pmp address").collect()
    }

    #[tokio::test]
    async fn a_public_ipv4_with_upnp_maps_both_ports_and_friends_anywhere_can_watch() {
        let router = stand_ins::router(PUBLIC, speaks(Some(Grants::All), None, None)).await;
        let reach = on(&router).await;
        let state = checked(&reach).await;
        assert_eq!(state.checks.as_ref().map(|c| c.verdict), Some(Verdict::PublicIpv4));
        mapped(&state);
        reach.stop().await;
        assert_eq!(mapping_requests(&router), [TCP_ADD, ADD, DELETE, TCP_DELETE], "UDP mapped with the TCP, both removed on stop");
    }

    #[tokio::test]
    async fn upnp_then_nat_pmp_then_pcp_and_a_half_grant_is_removed() {
        let router = stand_ins::router(PUBLIC, speaks(Some(Grants::Tcp), Some(Grants::Refuses), Some(Grants::All))).await;
        let reach = on(&router).await;
        mapped(&checked(&reach).await);
        reach.stop().await;
        let order = [
            "upnp AddPortMapping TCP 8190 3600",
            "upnp AddPortMapping UDP 8189 3600",
            "upnp DeletePortMapping TCP 8190",
            "nat-pmp map TCP 8190 3600",
            "pcp map TCP 8190 3600",
            "pcp map UDP 8189 3600",
            "pcp map UDP 8189 0",
            "pcp map TCP 8190 0",
        ];
        assert_eq!(mapping_requests(&router), order);
    }

    #[tokio::test]
    async fn nat_pmp_maps_when_the_router_has_no_upnp() {
        let router = stand_ins::router(PUBLIC, speaks(None, Some(Grants::All), None)).await;
        let reach = on(&router).await;
        mapped(&checked(&reach).await);
        reach.stop().await;
        assert_eq!(mapping_requests(&router), ["nat-pmp map TCP 8190 3600", "nat-pmp map UDP 8189 3600", "nat-pmp map UDP 8189 0", "nat-pmp map TCP 8190 0"]);
    }

    #[tokio::test]
    async fn a_router_that_refuses_every_mapping_leaves_the_lan_s_reach() {
        let router = stand_ins::router(PUBLIC, speaks(Some(Grants::Refuses), Some(Grants::Refuses), Some(Grants::Refuses))).await;
        let reach = on(&router).await;
        let state = checked(&reach).await;
        only_lan(&state);
        assert_eq!(state.tried, [Path::Mapped]);
        assert_eq!(mapping_requests(&router), ["upnp AddPortMapping TCP 8190 3600", "nat-pmp map TCP 8190 3600", "pcp map TCP 8190 3600"]);
        reach.stop().await;
    }

    #[tokio::test]
    async fn a_permanent_lease_only_router_gets_permanent_mappings_removed_all_the_same() {
        let router = stand_ins::router(PUBLIC, speaks(Some(Grants::PermanentOnly), None, None)).await;
        let reach = on(&router).await;
        mapped(&checked(&reach).await);
        reach.stop().await;
        let order = [
            "upnp AddPortMapping TCP 8190 3600",
            "upnp AddPortMapping TCP 8190 0",
            "upnp AddPortMapping UDP 8189 3600",
            "upnp AddPortMapping UDP 8189 0",
            "upnp DeletePortMapping UDP 8189",
            "upnp DeletePortMapping TCP 8190",
        ];
        assert_eq!(mapping_requests(&router), order);
    }

    #[tokio::test]
    async fn a_wan_address_stun_does_not_see_maps_nothing() {
        let router = stand_ins::router(Ipv4Addr::new(198, 51, 100, 4), speaks(Some(Grants::All), Some(Grants::All), Some(Grants::All))).await;
        let reach = on(&router).await;
        let state = checked(&reach).await;
        assert_eq!(state.checks.as_ref().map(|c| c.verdict), Some(Verdict::Cgnat));
        only_lan(&state);
        assert!(state.tried.is_empty());
        assert!(mapping_requests(&router).is_empty(), "{:?}", router.log());
        reach.stop().await;
    }

    #[tokio::test]
    async fn a_mapping_on_another_address_than_stun_s_does_not_count_and_is_removed() {
        // A PCP-only router: no WAN address from the checks, and its mapping names a NAT further out.
        let router = stand_ins::router(PUBLIC, Speaks { pcp_on: Some(Ipv4Addr::new(198, 51, 100, 4)), ..speaks(None, None, Some(Grants::All)) }).await;
        let reach = on(&router).await;
        let state = checked(&reach).await;
        assert_eq!(state.checks.as_ref().map(|c| c.verdict), Some(Verdict::Unknown));
        only_lan(&state);
        assert_eq!(state.tried, [Path::Mapped]);
        assert_eq!(mapping_requests(&router), ["pcp map TCP 8190 3600", "pcp map TCP 8190 0"]);
        reach.stop().await;
    }

    #[tokio::test]
    async fn a_pcp_router_maps_on_stun_s_address() {
        let router = stand_ins::router(PUBLIC, speaks(None, None, Some(Grants::All))).await;
        let reach = on(&router).await;
        mapped(&checked(&reach).await);
        reach.stop().await;
    }

    const ADD: &str = "upnp AddPortMapping UDP 8189 3600";
    const DELETE: &str = "upnp DeletePortMapping UDP 8189";
    const TCP_ADD: &str = "upnp AddPortMapping TCP 8190 3600";
    const TCP_DELETE: &str = "upnp DeletePortMapping TCP 8190";

    #[tokio::test]
    async fn the_udp_port_stays_mapped_for_the_whole_run_and_goes_with_the_module() {
        let router = stand_ins::router(PUBLIC, speaks(Some(Grants::All), None, None)).await;
        let reach = on(&router).await;
        mapped(&checked(&reach).await);
        assert_eq!(mapping_requests(&router), [TCP_ADD, ADD], "the media hub runs as long as the App: no Start needed");
        reach.stop().await;
        assert_eq!(mapping_requests(&router), [TCP_ADD, ADD, DELETE, TCP_DELETE], "nothing removed twice");
    }

    static MOVED: AtomicU32 = AtomicU32::new(0xc0a8_0114);

    #[tokio::test]
    async fn a_network_change_removes_both_mappings_and_the_new_turn_maps_them_again() {
        let router = stand_ins::router(PUBLIC, speaks(Some(Grants::All), None, None)).await;
        let s = Settings { lan: || Ipv4Addr::from(MOVED.load(Ordering::Relaxed)), ..settings(two_stuns(PUBLIC).await, router.ssdp, router.gateway) };
        let reach = Reach::start(PORTS, SECRET.into(), s);
        mapped(&checked(&reach).await);
        MOVED.store(u32::from(Ipv4Addr::new(10, 0, 0, 5)), Ordering::Relaxed);
        let mut state = reach.state();
        tokio::time::timeout(Duration::from_secs(30), state.wait_for(|s| s.lan_link() == Some(&format!("http://10.0.0.5:8190/{SECRET}")) && s.checks.is_some())).await.expect("checked again").unwrap();
        reach.stop().await;
        let turn = [TCP_ADD, ADD];
        let gone = [DELETE, TCP_DELETE];
        assert_eq!(mapping_requests(&router), [&turn[..], &gone[..], &turn[..], &gone[..]].concat());
    }

    static MOVING: AtomicU32 = AtomicU32::new(0xc0a8_0114);

    #[tokio::test]
    async fn a_network_change_removes_the_mappings_and_maps_again() {
        let router = stand_ins::router(PUBLIC, speaks(None, Some(Grants::All), None)).await;
        let s = Settings { lan: || Ipv4Addr::from(MOVING.load(Ordering::Relaxed)), ..settings(two_stuns(PUBLIC).await, router.ssdp, router.gateway) };
        let reach = Reach::start(PORTS, SECRET.into(), s);
        mapped(&checked(&reach).await);
        MOVING.store(u32::from(Ipv4Addr::new(10, 0, 0, 5)), Ordering::Relaxed);
        let mut state = reach.state();
        let moved = tokio::time::timeout(Duration::from_secs(30), state.wait_for(|s| s.lan_link() == Some(&format!("http://10.0.0.5:8190/{SECRET}")) && s.checks.is_some())).await.expect("checked again").unwrap().clone();
        assert_eq!(moved.reach, Scope::Anywhere);
        reach.stop().await;
        let twice = ["nat-pmp map TCP 8190 3600", "nat-pmp map UDP 8189 3600", "nat-pmp map UDP 8189 0", "nat-pmp map TCP 8190 0"];
        assert_eq!(mapping_requests(&router), [twice, twice].concat());
    }

    #[tokio::test]
    async fn dropping_the_module_removes_its_mappings_too() {
        let router = stand_ins::router(PUBLIC, speaks(None, Some(Grants::All), None)).await;
        let reach = on(&router).await;
        mapped(&checked(&reach).await);
        drop(reach);
        logged(&router, &["nat-pmp map UDP 8189 0", "nat-pmp map TCP 8190 0"]).await;
    }

    #[tokio::test]
    async fn a_finite_lease_is_renewed_at_half() {
        let router = stand_ins::router(PUBLIC, speaks(None, Some(Grants::All), None)).await;
        let s = Settings { lease: Duration::from_secs(1), ..settings(two_stuns(PUBLIC).await, router.ssdp, router.gateway) };
        let reach = Reach::start(PORTS, SECRET.into(), s);
        mapped(&checked(&reach).await);
        logged(&router, &["nat-pmp map TCP 8190 1", "nat-pmp map UDP 8189 1", "nat-pmp map TCP 8190 1", "nat-pmp map UDP 8189 1"]).await;
        reach.stop().await;
    }

    /// The public address after the ISP's reconnection.
    const NEXT: Ipv4Addr = Ipv4Addr::new(203, 0, 113, 99);
    const GRANTS: Speaks = Speaks { upnp: None, nat_pmp: Some(Grants::All), pcp: None, pcp_on: None, pinhole: None, pcp6: None };
    const REFUSES: Speaks = Speaks { nat_pmp: Some(Grants::Refuses), ..GRANTS };

    /// A Reach on a NAT-PMP `router`, asked about again every 300 ms, whose STUN sees what the lock
    /// holds, and every Reach it told from its first checked one on.
    struct Held {
        reach: Reach,
        stun: std::sync::Arc<Mutex<Option<SocketAddrV4>>>,
        told: std::sync::Arc<Mutex<Vec<State>>>,
        /// The Punched path's offers.
        asked: mpsc::UnboundedReceiver<Asked>,
    }

    impl Held {
        async fn on(router: &stand_ins::FakeRouter, relays: Vec<String>) -> Held {
            let seen = std::sync::Arc::new(Mutex::new(Some(SocketAddrV4::new(PUBLIC, 40000))));
            let short = Duration::from_millis(300);
            let (offers, asked) = mpsc::unbounded_channel();
            let s = Settings { recheck: short, retry: short, relays, offers: Some(offers), ..settings(vec![stand_ins::stun_moving(seen.clone()).await], router.ssdp, router.gateway) };
            let reach = Reach::start(PORTS, SECRET.into(), s);
            checked(&reach).await;
            let (told, mut state) = (std::sync::Arc::new(Mutex::new(Vec::new())), reach.state());
            let all = told.clone();
            tokio::spawn(async move {
                loop {
                    let now = state.borrow_and_update().clone();
                    all.lock().unwrap().push(now);
                    if state.changed().await.is_err() {
                        return;
                    }
                }
            });
            Held { reach, stun: seen, told, asked }
        }

        /// A Viewer opens the Punched `link`: its offer reaches the App once, and the answer comes back.
        async fn answers(&mut self, relay: &stand_ins::FakeRelay, link: &str, id: &str) {
            let key = RoomKey::from_text(link.rsplit_once('.').unwrap().1).unwrap();
            let offer = serde_json::json!({ "v": punched::VERSION, "type": "offer", "id": id, "secret": SECRET, "data": "v=0" });
            let urls = [relay.url.clone()];
            let page = tokio::spawn(async move { punched::ask(&urls, &key, offer, Duration::from_millis(500), Duration::from_secs(10)).await });
            let Asked { reply, .. } = tokio::time::timeout(Duration::from_secs(10), self.asked.recv()).await.expect("the offer in time").unwrap();
            let _ = reply.send(Answer { data: Some(id.into()) });
            assert_eq!(page.await.unwrap().expect("an answer")["data"], id);
            assert!(self.asked.try_recv().is_err(), "one Rendezvous, not two");
        }

        async fn until(&self, want: impl Fn(&State) -> bool) -> State {
            let mut state = self.reach.state();
            tokio::time::timeout(Duration::from_secs(60), state.wait_for(|s| want(s))).await.expect("in time").unwrap().clone()
        }

        fn scopes(&self) -> Vec<Scope> {
            self.told.lock().unwrap().iter().map(|s| s.reach).collect()
        }
    }

    /// Waits until `router` was asked `n` times for the TCP mapping.
    async fn asked(router: &stand_ins::FakeRouter, n: usize) {
        logged(router, &vec!["nat-pmp map TCP 8190 3600"; n]).await;
    }

    #[tokio::test]
    async fn a_new_public_address_gives_a_new_link_without_an_app_restart() {
        let router = stand_ins::router(PUBLIC, GRANTS).await;
        let held = Held::on(&router, Vec::new()).await;
        *held.stun.lock().unwrap() = Some(SocketAddrV4::new(NEXT, 40000));
        router.becomes(NEXT, GRANTS);
        let state = held.until(|s| s.link() == Some(&format!("http://203.0.113.99:8190/{SECRET}"))).await;
        assert_eq!((state.reach, state.checks.and_then(|c| c.stun)), (Scope::Anywhere, Some(NEXT)));
        assert_eq!(held.scopes(), [Scope::Anywhere, Scope::Checking, Scope::Anywhere], "the dead link goes before the checks run");
        held.reach.stop().await;
    }

    #[tokio::test]
    async fn a_router_that_fails_for_a_moment_or_the_internet_gone_keeps_the_link_and_the_mappings() {
        let router = stand_ins::router(PUBLIC, GRANTS).await;
        let held = Held::on(&router, Vec::new()).await;
        let before = router.log().len();
        let times = || router.log().iter().filter(|l| l.contains("map TCP")).count();
        router.becomes(PUBLIC, REFUSES);
        asked(&router, times() + 1).await;
        router.becomes(PUBLIC, GRANTS);
        asked(&router, times() + 2).await;
        // The ISP's line drops: STUN is silent and the router names no address, for more tries than REFUSALS.
        *held.stun.lock().unwrap() = None;
        router.becomes(Ipv4Addr::UNSPECIFIED, GRANTS);
        asked(&router, times() + REFUSALS as usize + 2).await;
        *held.stun.lock().unwrap() = Some(SocketAddrV4::new(PUBLIC, 40000));
        router.becomes(PUBLIC, GRANTS);
        asked(&router, times() + 2).await;
        assert_eq!(held.scopes(), [Scope::Anywhere], "told once: the link never changed");
        assert!(router.log()[before..].iter().all(|l| !l.ends_with(" 0")), "no mapping was removed: {:?}", router.log());
        held.reach.stop().await;
    }

    #[tokio::test]
    async fn a_router_that_stops_granting_leaves_the_link_until_the_punched_path_takes_over() {
        let router = stand_ins::router(PUBLIC, GRANTS).await;
        let relay = stand_ins::relay().await;
        let held = Held::on(&router, vec![relay.url.clone()]).await;
        router.becomes(PUBLIC, REFUSES);
        punched(&held.until(|s| s.reach == Scope::Try).await, &[Path::Mapped, Path::Punched]);
        assert_eq!(held.scopes(), [Scope::Anywhere, Scope::Try], "no moment without a link");
        held.reach.stop().await;
    }

    #[tokio::test]
    async fn a_mapping_granted_later_takes_the_punched_path_s_place_and_its_link_goes_on_working() {
        let router = stand_ins::router(PUBLIC, REFUSES).await;
        let relay = stand_ins::relay().await;
        let mut held = Held::on(&router, vec![relay.url.clone()]).await;
        let sent = punched(&held.until(|s| s.checks.is_some()).await, &[Path::Mapped, Path::Punched]);
        asked(&router, 3).await;
        assert_eq!(held.scopes(), [Scope::Try], "a router that refuses again changes nothing");
        router.becomes(PUBLIC, GRANTS);
        mapped(&held.until(|s| s.reach == Scope::Anywhere).await);
        held.answers(&relay, &sent, "after-the-climb").await;
        router.becomes(PUBLIC, REFUSES);
        assert_eq!(punched(&held.until(|s| s.reach == Scope::Try).await, &[Path::Mapped, Path::Punched]), sent, "back to the very link they have");
        router.becomes(PUBLIC, GRANTS);
        held.until(|s| s.reach == Scope::Anywhere).await;
        // Even through a new public address, whose turn finds the mapping at once.
        *held.stun.lock().unwrap() = Some(SocketAddrV4::new(NEXT, 40000));
        router.becomes(NEXT, GRANTS);
        held.until(|s| s.link() == Some(&format!("http://203.0.113.99:8190/{SECRET}"))).await;
        held.answers(&relay, &sent, "after-the-move").await;
        assert_eq!(held.scopes(), [Scope::Try, Scope::Anywhere, Scope::Try, Scope::Anywhere, Scope::Checking, Scope::Anywhere], "one step at a time, never back and forth");
        held.reach.stop().await;
    }

    #[test]
    fn a_mapping_taken_back_is_asked_for_half_as_often_each_time() {
        let s = Settings::new(None, None, None);
        let wait = |falls| (climb_at(&s, falls) - tokio::time::Instant::now()).as_secs_f64().round() as u64 / 60;
        assert_eq!([0, 1, 2, 6, 60].map(wait), [5, 10, 20, 320, 320]);
    }

    #[tokio::test]
    async fn with_no_path_the_checks_run_again_until_one_holds() {
        let router = stand_ins::router(PUBLIC, REFUSES).await;
        let held = Held::on(&router, Vec::new()).await;
        only_lan(&held.until(|s| s.checks.is_some()).await);
        asked(&router, 2).await;
        router.becomes(PUBLIC, GRANTS);
        mapped(&held.until(|s| s.reach == Scope::Anywhere).await);
        assert_eq!(held.scopes(), [Scope::Lan, Scope::Anywhere], "the tries that found nothing said nothing");
        held.reach.stop().await;
    }

    #[tokio::test]
    async fn quitting_while_the_router_is_looked_for_asks_it_for_no_mapping() {
        // UPnP silent: after the checks' answer, `map` waits for an IGD before it asks for a mapping.
        let router = stand_ins::router(PUBLIC, GRANTS).await;
        let reach = on(&router).await;
        logged(&router, &["nat-pmp address"]).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let started = tokio::time::Instant::now();
        reach.stop().await;
        assert!(mapping_requests(&router).is_empty(), "{:?}", router.log());
        assert!(started.elapsed() < Duration::from_millis(800), "at once: {:?}", started.elapsed());
    }

    #[tokio::test]
    async fn a_permanent_mapping_is_asked_for_again_too() {
        let router = stand_ins::router(PUBLIC, speaks(Some(Grants::PermanentOnly), None, None)).await;
        let s = Settings { recheck: Duration::from_millis(300), ..settings(two_stuns(PUBLIC).await, router.ssdp, router.gateway) };
        let reach = Reach::start(PORTS, SECRET.into(), s);
        mapped(&checked(&reach).await);
        logged(&router, &["upnp AddPortMapping TCP 8190 0", "upnp AddPortMapping UDP 8189 0", "upnp AddPortMapping TCP 8190 0", "upnp AddPortMapping UDP 8189 0"]).await;
        reach.stop().await;
    }

    #[test]
    fn the_router_the_os_names_is_asked_and_dot_1_only_without_one() {
        let s = Settings::new(None, None, None);
        assert_eq!(gateway(&s, lan()), "192.168.1.1:5351".parse().unwrap());
        let named = Settings { router: |lan| (lan == Ipv4Addr::new(192, 168, 1, 20)).then_some(Ipv4Addr::new(192, 168, 1, 254)), ..s };
        assert_eq!(gateway(&named, lan()), "192.168.1.254:5351".parse().unwrap());
        assert_eq!(gateway(&named.punched_only(), lan()), "127.0.0.1:9".parse().unwrap(), "the e2e's silent one still wins");
    }

    #[test]
    fn an_ipv6_address_is_gone_with_its_prefix_even_while_it_still_binds() {
        let ip = |s: &str| s.parse::<Ipv6Addr>().unwrap();
        let held = ip("2804:14c:5b80:1::1a2b");
        let (binds, not) = (|_| true, |_| false);
        assert!(gone(held, Some(ip("2804:14c:5b80:2::1a2b")), binds), "a new prefix: the old address only lingers");
        assert!(!gone(held, Some(ip("2804:14c:5b80:1::ffff")), binds), "another temporary address of the same network");
        assert!(gone(held, Some(ip("2804:14c:5b80:1::ffff")), not), "and this one expired");
        assert!(!gone(held, Some(held), not) && !gone(held, None, binds) && gone(held, None, not));
    }

    #[test]
    fn the_waits_double_up_to_the_recheck() {
        let s = Settings::new(None, None, None);
        let waits: Vec<u64> = [0, 1, 2, 3, 4, 40].into_iter().map(|n| backoff(&s, n).as_secs()).collect();
        assert_eq!(waits, [30, 60, 120, 240, 300, 300]);
    }

    #[test]
    fn only_stun_s_address_with_no_nat_further_out_is_mapped() {
        let checks = |verdict| Checks { stun: Some(PUBLIC), mapping: None, router: None, wan: None, verdict, ipv6: None };
        assert_eq!(mappable(&checks(Verdict::PublicIpv4)), Some(PUBLIC));
        assert_eq!(mappable(&checks(Verdict::Unknown)), Some(PUBLIC), "a router that wouldn't tell its WAN address may still map");
        assert_eq!(mappable(&checks(Verdict::Cgnat)), None);
        assert_eq!(mappable(&checks(Verdict::DoubleNat)), None);
        assert_eq!(mappable(&Checks { stun: None, ..checks(Verdict::Unknown) }), None);
    }

    #[test]
    fn the_verdicts() {
        let at = |a, b, c, d| Some(Ipv4Addr::new(a, b, c, d));
        assert_eq!(verdict(Some(PUBLIC), Some(PUBLIC)), Verdict::PublicIpv4);
        assert_eq!(verdict(Some(PUBLIC), at(100, 64, 0, 1)), Verdict::Cgnat);
        assert_eq!(verdict(Some(PUBLIC), at(100, 127, 255, 254)), Verdict::Cgnat);
        assert_eq!(verdict(Some(PUBLIC), at(100, 128, 0, 1)), Verdict::Cgnat, "public, but not what STUN sees");
        assert_eq!(verdict(Some(PUBLIC), at(198, 51, 100, 4)), Verdict::Cgnat);
        assert_eq!(verdict(Some(PUBLIC), at(10, 0, 0, 2)), Verdict::DoubleNat);
        assert_eq!(verdict(Some(PUBLIC), at(172, 16, 5, 1)), Verdict::DoubleNat);
        assert_eq!(verdict(None, at(192, 168, 0, 10)), Verdict::DoubleNat);
        assert_eq!(verdict(Some(PUBLIC), None), Verdict::Unknown, "router silent");
        assert_eq!(verdict(None, Some(PUBLIC)), Verdict::Unknown, "STUN silent");
    }

    #[test]
    fn only_a_global_unicast_ipv6_counts() {
        assert!(global("2804:14c:5b80::1a2b".parse().unwrap()));
        for local in ["::1", "fe80::1", "fd00::5", "2001:db8::20"] {
            assert!(!global(local.parse().unwrap()), "{local}");
        }
        assert_eq!(global_ipv6("[::1]:9".parse().unwrap()), None, "loopback");
    }

    #[test]
    fn the_built_in_stun_servers_unless_the_config_names_some() {
        assert_eq!(Settings::new(None, None, None).stun, ["stun.l.google.com:19302", "stun.cloudflare.com:3478"]);
        assert_eq!(Settings::new(Some(&[]), None, None).stun, STUN_SERVERS, "an empty list is no override");
        assert_eq!(Settings::new(Some(&["stun.example.net:3478".to_string()]), None, None).stun, ["stun.example.net:3478"]);
    }

    #[test]
    fn on_loopback_alone_no_router_and_no_stun_server_outside_this_pc_is_asked() {
        let given = ["stun.example.net:3478", "203.0.113.7:3478", "127.0.0.1:3478"].map(String::from);
        let s = Settings::new(Some(&given), None, None).loopback_only();
        assert_eq!(s.stun, ["127.0.0.1:3478"], "the rendezvous e2e's own");
        assert!(s.ssdp.ip().is_loopback() && gateway(&s, lan()).ip().is_loopback() && s.pcp6.ip().is_loopback());
        assert_eq!(((s.lan)(), (s.ipv6)()), (Ipv4Addr::LOCALHOST, None), "the LAN link is on the one address the listener has");
        assert!(Settings::new(None, None, None).loopback_only().stun.is_empty(), "none of the built-in ones");
    }

    #[test]
    fn the_built_in_relays_and_rendezvous_page_unless_the_config_names_others() {
        let (page, relays) = punched::built_in();
        let s = Settings::new(None, Some(&[]), Some(""));
        assert_eq!((s.relays, s.rendezvous), (relays, page.clone()));
        assert_eq!(page, "https://rafaelhgoliveira.github.io/live6ix-open/", "the repo's GitHub Pages address");
        let s = Settings::new(None, Some(&["ws://127.0.0.1:7000/".to_string()]), Some("http://127.0.0.1:8000/"));
        assert_eq!((s.relays.as_slice(), s.rendezvous.as_str()), (&["ws://127.0.0.1:7000/".to_string()][..], "http://127.0.0.1:8000/"));
        assert!(s.offers.is_none(), "the Punched path waits for what serves it");
    }

    /// Each Reach text with its next step, word for word (issue #34), from this one source.
    #[test]
    fn each_reach_text_has_its_next_step_and_neither_mentions_the_router() {
        let pairs: Vec<(&str, &str)> = [Scope::Anywhere, Scope::Try, Scope::Lan].into_iter().map(|s| (s.text(), s.step())).collect();
        assert_eq!(pairs, [
            ("Friends anywhere can watch", "Copy the link and send it to your friends."),
            ("Friends anywhere can try; some networks may not connect", "Send the link. If a friend can't connect, ask them to switch between Wi-Fi and mobile data."),
            ("Only people on this Wi-Fi can watch", "Send the link to people on this Wi-Fi. To reach friends elsewhere, try again from another internet connection."),
        ]);
        for line in pairs.iter().flat_map(|(text, step)| [text, step]) {
            let lower = line.to_lowercase();
            assert!(!lower.contains("upnp") && !lower.contains("router"), "{line}");
        }
        let lan = State::lan("http://192.168.1.20:8190/abc".into(), None);
        assert_eq!((lan.text.as_str(), lan.step.as_str()), (LAN_TEXT, LAN_STEP), "the state carries the step beside its text");
    }

    #[test]
    fn the_reach_message_is_reach_json() {
        let fixture: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(format!("{}/../docs/protocol/reach.json", env!("CARGO_MANIFEST_DIR"))).unwrap()).unwrap();
        let checks = Checks {
            stun: Some(PUBLIC),
            mapping: Some(Mapping::EndpointIndependent),
            router: Some(Router::Upnp),
            wan: Some(Ipv4Addr::new(100, 72, 1, 9)),
            verdict: Verdict::Cgnat,
            ipv6: Some("2804:14c:5b80::1a2b".parse().unwrap()),
        };
        let state = State::lan("http://192.168.1.20:8190/abcdefghijklmnopqrstuvwxyz".into(), Some(checks));
        assert_eq!(serde_json::to_value(Event::Reach(state)).unwrap(), fixture);
    }

    #[test]
    fn the_mapped_path_s_reach_message_is_reach_mapped_json() {
        let fixture: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(format!("{}/../docs/protocol/reach-mapped.json", env!("CARGO_MANIFEST_DIR"))).unwrap()).unwrap();
        let checks = Checks { stun: Some(PUBLIC), mapping: Some(Mapping::EndpointIndependent), router: Some(Router::Upnp), wan: Some(PUBLIC), verdict: Verdict::PublicIpv4, ipv6: None };
        let lan = "http://192.168.1.20:8190/abcdefghijklmnopqrstuvwxyz".to_string();
        let internet = Link { path: Path::Mapped, url: link(PUBLIC, 8190, "abcdefghijklmnopqrstuvwxyz") };
        let state = State::checked(lan, Some(internet), vec![Path::Mapped], checks);
        assert_eq!(state.link(), Some("http://203.0.113.7:8190/abcdefghijklmnopqrstuvwxyz"), "the link to send");
        assert_eq!(serde_json::to_value(Event::Reach(state)).unwrap(), fixture);
    }

    #[test]
    fn the_punched_path_s_reach_message_is_reach_punched_json() {
        let fixture: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(format!("{}/../docs/protocol/reach-punched.json", env!("CARGO_MANIFEST_DIR"))).unwrap()).unwrap();
        let checks = Checks { stun: Some(PUBLIC), mapping: Some(Mapping::EndpointIndependent), router: Some(Router::Upnp), wan: Some(Ipv4Addr::new(100, 72, 1, 9)), verdict: Verdict::Cgnat, ipv6: None };
        let lan = "http://192.168.1.20:8190/abcdefghijklmnopqrstuvwxyz".to_string();
        let key = RoomKey::from_text("Am1sqsJIr5b2r6f5BPVQJToPPvP1qi_mg4qVshZpFGji").unwrap();
        let internet = Link { path: Path::Punched, url: punched_link("https://rafaelhgoliveira.github.io/live6ix-open/", "abcdefghijklmnopqrstuvwxyz", &key) };
        let state = State::checked(lan, Some(internet), vec![Path::Punched], checks);
        assert_eq!(state.link(), Some("https://rafaelhgoliveira.github.io/live6ix-open/#abcdefghijklmnopqrstuvwxyz.Am1sqsJIr5b2r6f5BPVQJToPPvP1qi_mg4qVshZpFGji"), "the Rendezvous page, the secret and the key in the fragment");
        assert_eq!(serde_json::to_value(Event::Reach(state)).unwrap(), fixture);
    }

    #[test]
    fn the_ipv6_path_s_reach_message_is_reach_ipv6_json() {
        let fixture: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(format!("{}/../docs/protocol/reach-ipv6.json", env!("CARGO_MANIFEST_DIR"))).unwrap()).unwrap();
        let checks = Checks { stun: Some(PUBLIC), mapping: Some(Mapping::EndpointIndependent), router: Some(Router::Upnp), wan: Some(PUBLIC), verdict: Verdict::PublicIpv4, ipv6: Some(V6) };
        let lan = "http://192.168.1.20:8190/abcdefghijklmnopqrstuvwxyz".to_string();
        let internet = Link { path: Path::Ipv6, url: link(V6, 8190, "abcdefghijklmnopqrstuvwxyz") };
        let state = State::checked(lan, Some(internet), vec![Path::Mapped, Path::Ipv6], checks);
        assert_eq!(state.link(), Some("http://[2804:14c:5b80::1a2b]:8190/abcdefghijklmnopqrstuvwxyz"), "the link to send, the address in brackets");
        assert_eq!(serde_json::to_value(Event::Reach(state)).unwrap(), fixture);
    }

    /// The PC's global IPv6 address in the IPv6 path's tests.
    const V6: Ipv6Addr = Ipv6Addr::new(0x2804, 0x14c, 0x5b80, 0, 0, 0, 0, 0x1a2b);

    /// A Reach on `router` from a PC with the global IPv6 address `V6`, STUN seeing `PUBLIC`.
    async fn on6(router: &stand_ins::FakeRouter, lease: Duration) -> Reach {
        let s = Settings { pcp6: router.pcp6, ipv6: || Some(V6), lease, ..settings(two_stuns(PUBLIC).await, router.ssdp, router.gateway) };
        Reach::start(PORTS, SECRET.into(), s)
    }

    /// The IPv6 path holds: its link first, after the Mapped path was tried.
    fn ipv6(state: &State, tried: &[Path]) {
        assert_eq!((state.reach, state.text.as_str(), state.tried.as_slice()), (Scope::Anywhere, "Friends anywhere can watch", tried));
        let links = [Link { path: Path::Ipv6, url: format!("http://[2804:14c:5b80::1a2b]:8190/{SECRET}") }, Link { path: Path::Lan, url: format!("http://192.168.1.20:8190/{SECRET}") }];
        assert_eq!(state.links, links, "the IPv6 link first, the LAN link stays");
        assert_eq!(state.link(), Some(links[0].url.as_str()));
        assert_eq!(state.checks.as_ref().and_then(|c| c.ipv6), Some(V6));
    }

    const PIN_TCP: &str = "upnp AddPinhole TCP 8190 3600";
    const PIN_UDP: &str = "upnp AddPinhole UDP 8189 3600";
    const UNPIN_TCP: &str = "upnp DeletePinhole TCP 8190";
    const UNPIN_UDP: &str = "upnp DeletePinhole UDP 8189";

    #[tokio::test]
    async fn when_the_mapping_fails_an_igdv2_pinhole_gives_the_ipv6_link_and_stop_removes_it() {
        let router = stand_ins::router(PUBLIC, Speaks { upnp: Some(Grants::Refuses), pinhole: Some(Grants::All), ..Speaks::default() }).await;
        let reach = on6(&router, LEASE).await;
        let state = checked(&reach).await;
        ipv6(&state, &[Path::Mapped, Path::Ipv6]);
        reach.stop().await;
        assert_eq!(mapping_requests(&router), [TCP_ADD, PIN_TCP, PIN_UDP, UNPIN_UDP, UNPIN_TCP], "both pinholes opened, both closed on stop");
    }

    #[tokio::test]
    async fn the_mapped_path_wins_and_no_pinhole_is_asked_for() {
        let router = stand_ins::router(PUBLIC, Speaks { upnp: Some(Grants::All), pinhole: Some(Grants::All), pcp6: Some(Grants::All), ..Speaks::default() }).await;
        let reach = on6(&router, LEASE).await;
        let state = checked(&reach).await;
        mapped(&state);
        assert_eq!(state.checks.as_ref().and_then(|c| c.ipv6), Some(V6));
        reach.stop().await;
        assert_eq!(mapping_requests(&router), [TCP_ADD, ADD, DELETE, TCP_DELETE]);
    }

    #[tokio::test]
    async fn pcp_over_ipv6_opens_the_pinholes_when_the_router_has_no_igdv2() {
        let router = stand_ins::router(PUBLIC, Speaks { nat_pmp: Some(Grants::Refuses), pcp6: Some(Grants::All), ..Speaks::default() }).await;
        let reach = on6(&router, LEASE).await;
        ipv6(&checked(&reach).await, &[Path::Mapped, Path::Ipv6]);
        reach.stop().await;
        let order = ["nat-pmp map TCP 8190 3600", "pcp6 map TCP 8190 3600", "pcp6 map UDP 8189 3600", "pcp6 map UDP 8189 0", "pcp6 map TCP 8190 0"];
        assert_eq!(mapping_requests(&router), order);
    }

    #[tokio::test]
    async fn a_router_that_refuses_the_pinholes_leaves_the_lan_s_reach() {
        let router = stand_ins::router(PUBLIC, Speaks { upnp: Some(Grants::Refuses), pinhole: Some(Grants::Refuses), pcp6: Some(Grants::Refuses), ..Speaks::default() }).await;
        let reach = on6(&router, LEASE).await;
        let state = checked(&reach).await;
        only_lan(&state);
        assert_eq!(state.tried, [Path::Mapped, Path::Ipv6]);
        reach.stop().await;
        assert_eq!(mapping_requests(&router), [TCP_ADD, PIN_TCP, "pcp6 map TCP 8190 3600"]);
    }

    #[tokio::test]
    async fn a_router_with_neither_igdv2_nor_pcp_opens_no_pinhole() {
        let router = stand_ins::router(PUBLIC, speaks(Some(Grants::Refuses), None, None)).await;
        let reach = on6(&router, LEASE).await;
        let state = checked(&reach).await;
        only_lan(&state);
        assert_eq!(state.tried, [Path::Mapped, Path::Ipv6]);
        reach.stop().await;
        assert_eq!(mapping_requests(&router), [TCP_ADD], "an IGDv1 and no PCP: nothing to ask for a pinhole");
    }

    #[tokio::test]
    async fn without_a_global_ipv6_address_the_ipv6_path_is_not_tried() {
        let router = stand_ins::router(PUBLIC, Speaks { upnp: Some(Grants::Refuses), pinhole: Some(Grants::All), ..Speaks::default() }).await;
        let reach = on(&router).await;
        let state = checked(&reach).await;
        only_lan(&state);
        assert_eq!(state.tried, [Path::Mapped]);
        reach.stop().await;
        assert_eq!(mapping_requests(&router), [TCP_ADD]);
    }

    #[tokio::test]
    async fn without_an_ipv6_listener_the_ipv6_path_is_not_tried() {
        let router = stand_ins::router(PUBLIC, Speaks { upnp: Some(Grants::Refuses), pinhole: Some(Grants::All), pcp6: Some(Grants::All), ..Speaks::default() }).await;
        let s = Settings { pcp6: router.pcp6, ipv6: || Some(V6), ..settings(two_stuns(PUBLIC).await, router.ssdp, router.gateway) };
        let reach = Reach::start(Ports { ipv6: false, ..PORTS }, SECRET.into(), s);
        let state = checked(&reach).await;
        only_lan(&state);
        assert_eq!(state.tried, [Path::Mapped]);
        assert_eq!(state.checks.as_ref().and_then(|c| c.ipv6), Some(V6), "the address is still reported");
        reach.stop().await;
        assert_eq!(mapping_requests(&router), [TCP_ADD], "no pinhole for a listener that isn't there");
    }

    #[tokio::test]
    async fn both_pinholes_stay_open_for_the_whole_run_and_dropping_the_module_closes_them() {
        let router = stand_ins::router(PUBLIC, Speaks { pinhole: Some(Grants::All), ..Speaks::default() }).await;
        let reach = on6(&router, LEASE).await;
        ipv6(&checked(&reach).await, &[Path::Mapped, Path::Ipv6]);
        assert_eq!(mapping_requests(&router), [PIN_TCP, PIN_UDP]);
        drop(reach);
        logged(&router, &[PIN_TCP, PIN_UDP, UNPIN_UDP, UNPIN_TCP]).await;
        assert_eq!(mapping_requests(&router), [PIN_TCP, PIN_UDP, UNPIN_UDP, UNPIN_TCP]);
    }

    #[tokio::test]
    async fn a_pinhole_s_lease_is_renewed_at_half_with_update_pinhole() {
        let router = stand_ins::router(PUBLIC, Speaks { pinhole: Some(Grants::All), ..Speaks::default() }).await;
        let reach = on6(&router, Duration::from_secs(1)).await;
        ipv6(&checked(&reach).await, &[Path::Mapped, Path::Ipv6]);
        logged(&router, &["upnp AddPinhole TCP 8190 1", "upnp AddPinhole UDP 8189 1", "upnp UpdatePinhole TCP 8190 1", "upnp UpdatePinhole UDP 8189 1"]).await;
        reach.stop().await;
    }

    const RENDEZVOUS: &str = "https://rendezvous.invalid/live/";

    /// What serves the Punched path in the Reach's tests: nothing answers, nothing has to.
    fn offers() -> Option<mpsc::UnboundedSender<Asked>> {
        let (tx, rx) = mpsc::unbounded_channel();
        std::mem::forget(rx);
        Some(tx)
    }

    /// Settings on `router`, STUN seeing `PUBLIC` (or nothing answering) and the relays given.
    async fn punching(router: &stand_ins::FakeRouter, stun: bool, relays: Vec<String>) -> Settings {
        let stun = if stun { two_stuns(PUBLIC).await } else { vec![stand_ins::silent().await.1.to_string()] };
        Settings { relays, offers: offers(), ..settings(stun, router.ssdp, router.gateway) }
    }

    /// The Punched path holds: its link first, the LAN link stays.
    fn punched(state: &State, tried: &[Path]) -> String {
        assert_eq!((state.reach, state.text.as_str(), state.step.as_str(), state.tried.as_slice()), (Scope::Try, "Friends anywhere can try; some networks may not connect", TRY_STEP, tried));
        assert_eq!(state.links.len(), 2);
        assert_eq!(state.links[0].path, Path::Punched);
        assert_eq!(state.links[1], Link { path: Path::Lan, url: format!("http://192.168.1.20:8190/{SECRET}") }, "the LAN link stays");
        let url = state.links[0].url.clone();
        assert_eq!(state.link(), Some(url.as_str()), "the Punched link is the one to send");
        let fragment = url.strip_prefix(&format!("{RENDEZVOUS}#{SECRET}.")).unwrap_or_else(|| panic!("{url}"));
        assert!(RoomKey::from_text(fragment).is_some(), "a room key after the Link secret: {url}");
        url
    }

    #[tokio::test]
    async fn when_the_mapped_path_fails_stun_and_a_relay_give_the_punched_link() {
        let router = stand_ins::router(Ipv4Addr::new(100, 72, 1, 9), speaks(Some(Grants::Refuses), None, None)).await;
        let relay = stand_ins::relay().await;
        let reach = Reach::start(PORTS, SECRET.into(), punching(&router, true, vec![relay.url.clone()]).await);
        let state = checked(&reach).await;
        assert_eq!(state.checks.as_ref().map(|c| c.verdict), Some(Verdict::Cgnat));
        let first = punched(&state, &[Path::Punched]);
        reach.stop().await;
        let other = Reach::start(PORTS, SECRET.into(), punching(&router, true, vec![relay.url.clone()]).await);
        assert_ne!(punched(&checked(&other).await, &[Path::Punched]), first, "a new room key with each module");
    }

    #[tokio::test]
    async fn a_refused_mapping_then_the_punched_path_and_one_relay_down_is_enough() {
        let router = stand_ins::router(PUBLIC, speaks(Some(Grants::Refuses), None, None)).await;
        let (up, down) = (stand_ins::relay().await, stand_ins::relay().await);
        down.stop();
        let reach = Reach::start(PORTS, SECRET.into(), punching(&router, true, vec![down.url.clone(), up.url.clone()]).await);
        let state = checked(&reach).await;
        assert_eq!(state.checks.as_ref().map(|c| c.verdict), Some(Verdict::PublicIpv4));
        punched(&state, &[Path::Mapped, Path::Punched]);
        reach.stop().await;
    }

    #[tokio::test]
    async fn punched_only_leaves_the_router_alone_and_only_the_punched_path_holds() {
        let router = stand_ins::router(PUBLIC, Speaks { upnp: Some(Grants::All), pinhole: Some(Grants::All), ..Speaks::default() }).await;
        let relay = stand_ins::relay().await;
        let s = Settings { ipv6: || Some(V6), ..punching(&router, true, vec![relay.url.clone()]).await }.punched_only();
        let reach = Reach::start(PORTS, SECRET.into(), s);
        let state = checked(&reach).await;
        punched(&state, &[Path::Mapped, Path::Punched]);
        assert_eq!(state.checks.as_ref().map(|c| (c.verdict, c.ipv6)), Some((Verdict::Unknown, None)));
        reach.stop().await;
        assert!(router.log().is_empty(), "{:?}", router.log());
    }

    #[tokio::test]
    async fn the_mapped_path_holding_gives_no_punched_link_and_no_relay_is_asked() {
        let router = stand_ins::router(PUBLIC, speaks(Some(Grants::All), None, None)).await;
        let relay = stand_ins::relay().await;
        let reach = Reach::start(PORTS, SECRET.into(), punching(&router, true, vec![relay.url.clone()]).await);
        let state = checked(&reach).await;
        mapped(&state);
        assert!(state.links.iter().all(|l| l.path != Path::Punched));
        reach.stop().await;
    }

    #[tokio::test]
    async fn no_stun_answer_or_no_relay_up_leaves_the_lan_s_reach() {
        let router = stand_ins::router(Ipv4Addr::new(100, 72, 1, 9), speaks(Some(Grants::Refuses), None, None)).await;
        let relay = stand_ins::relay().await;
        let reach = Reach::start(PORTS, SECRET.into(), punching(&router, false, vec![relay.url.clone()]).await);
        let state = checked(&reach).await;
        only_lan(&state);
        assert!(state.tried.is_empty(), "nothing seen from outside: no Path to try");
        reach.stop().await;
        relay.stop();
        let reach = Reach::start(PORTS, SECRET.into(), punching(&router, true, vec![relay.url.clone()]).await);
        let state = checked(&reach).await;
        only_lan(&state);
        assert_eq!(state.tried, [Path::Punched], "tried, but no relay took the subscription");
        reach.stop().await;
        let reach = Reach::start(PORTS, SECRET.into(), Settings { offers: None, ..punching(&router, true, vec![stand_ins::relay().await.url]).await });
        assert!(checked(&reach).await.tried.is_empty(), "nobody to answer the offers: the Punched path isn't tried");
    }
}
