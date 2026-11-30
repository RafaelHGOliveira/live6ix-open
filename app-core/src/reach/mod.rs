//! The Reach module (spec, "Reach module", issue #30): who can watch, behind one interface. Given
//! the App's local ports and the Link secret, `Reach::start` gives back the Reach (`State`), the
//! links and `stop`, which releases everything the module holds.
//!
//! Its checks run at launch and again whenever the network changes (the LAN address moves): STUN
//! for the public IPv4 and the mapping behavior, the router's WAN address over UPnP IGD or NAT-PMP,
//! and global IPv6. Comparing the WAN address with STUN's tells a public IPv4 from CGNAT or a
//! double NAT. No Path is tried yet (Mapped #31, IPv6 #32, Punched #33), so the Reach is the LAN's,
//! and the LAN link is always among the links. **[NAT assumption]**
use crate::control::Event;
use serde::Serialize;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

mod router;
mod stun;
#[cfg(test)]
pub(crate) mod stand_ins;

/// The STUN servers built in (spec): Google's and Cloudflare's. `config.json`'s `stun_servers`
/// overrides them; the Host page never shows them.
pub const STUN_SERVERS: [&str; 2] = ["stun.l.google.com:19302", "stun.cloudflare.com:3478"];
/// What the Card and the Host page say when only the LAN can watch.
pub const LAN_TEXT: &str = "Only people on this Wi-Fi can watch";

/// The App's local ports the Paths open to the internet: the network listener (TCP) and MediaMTX's
/// WebRTC UDP port.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ports {
    pub network: u16,
    pub media_udp: u16,
}

/// Where the checks go and how long they wait. `new` is the App's; the tests point it at stand-ins.
#[derive(Debug, Clone)]
pub struct Settings {
    /// `host:port` of each STUN server, asked in this order.
    pub stun: Vec<String>,
    /// Where SSDP's M-SEARCH goes: the multicast group, or a stand-in.
    pub ssdp: SocketAddr,
    /// The NAT-PMP gateway; none: `.1` of the LAN address's /24, where home routers sit.
    pub nat_pmp: Option<SocketAddr>,
    /// An outside IPv6 address the OS picks a source address for (no packet is sent).
    pub ipv6_route: SocketAddr,
    /// Each server's and router's wait for an answer.
    pub wait: Duration,
    /// How often the LAN address is looked at, for a network change.
    pub every: Duration,
    /// This PC's LAN address (`network::lan_ip`).
    pub lan: fn() -> Ipv4Addr,
}

impl Settings {
    /// The App's: the built-in STUN servers unless `stun` (the config's) names some.
    pub fn new(stun: Option<&[String]>) -> Settings {
        let stun = match stun {
            Some(servers) if !servers.is_empty() => servers.to_vec(),
            _ => STUN_SERVERS.iter().map(|s| s.to_string()).collect(),
        };
        Settings {
            stun,
            ssdp: SocketAddr::from(([239, 255, 255, 250], 1900)),
            nat_pmp: None,
            ipv6_route: SocketAddr::from((Ipv6Addr::new(0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8888), 53)),
            wait: Duration::from_secs(2),
            every: Duration::from_secs(5),
            lan: crate::network::lan_ip,
        }
    }
}

/// Who can watch: the Reach text's case. Each Path adds its own (#31, #32, #33).
#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Lan,
}

impl Scope {
    pub fn text(self) -> &'static str {
        match self {
            Scope::Lan => LAN_TEXT,
        }
    }
}

/// A way in for the Viewers; only the LAN's so far.
#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Path {
    Lan,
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

/// The Reach as the Host page gets it (reach.json): who can watch and its text, the Paths tried,
/// the links, and the checks (none while they run).
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct State {
    pub reach: Scope,
    pub text: String,
    pub tried: Vec<Path>,
    pub links: Vec<Link>,
    pub checks: Option<Checks>,
}

impl State {
    fn lan(url: String, checks: Option<Checks>) -> State {
        State { reach: Scope::Lan, text: Scope::Lan.text().into(), tried: Vec::new(), links: vec![Link { path: Path::Lan, url }], checks }
    }

    /// The LAN link: always among the links.
    pub fn lan_link(&self) -> Option<&str> {
        self.links.iter().find(|l| l.path == Path::Lan).map(|l| l.url.as_str())
    }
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

/// The address the OS would send to `route` from, when it is a global one.
fn global_ipv6(route: SocketAddr) -> Option<Ipv6Addr> {
    let udp = std::net::UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).ok()?;
    udp.connect(route).ok()?;
    match udp.local_addr().ok()? {
        SocketAddr::V6(local) if global(*local.ip()) => Some(*local.ip()),
        _ => None,
    }
}

async fn check(settings: &Settings, lan: Ipv4Addr) -> Checks {
    let o = lan.octets();
    let gateway = settings.nat_pmp.unwrap_or_else(|| SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(o[0], o[1], o[2], 1), 5351)));
    let (seen, wan) = tokio::join!(stun::probe(&settings.stun, settings.wait), router::wan(settings.ssdp, Some(gateway), settings.wait));
    let ipv6 = global_ipv6(settings.ipv6_route);
    Checks { stun: seen.public, mapping: seen.mapping, router: wan.map(|w| w.0), wan: wan.map(|w| w.1), verdict: verdict(seen.public, wan.map(|w| w.1)), ipv6 }
}

/// The running module. Drop it or `stop` it: its checks end and what it holds is released.
pub struct Reach {
    state: watch::Receiver<State>,
    task: JoinHandle<()>,
}

impl Reach {
    /// Starts the checks at once; the Reach is the LAN's from the first moment.
    pub fn start(ports: Ports, secret: String, settings: Settings) -> Reach {
        let link = move |lan: Ipv4Addr| format!("http://{lan}:{}/{secret}", ports.network);
        let mut lan = (settings.lan)();
        let (tx, state) = watch::channel(State::lan(link(lan), None));
        let task = tokio::spawn(async move {
            loop {
                let checks = check(&settings, lan).await;
                tx.send_replace(State::lan(link(lan), Some(checks)));
                loop {
                    tokio::time::sleep(settings.every).await;
                    let now = (settings.lan)();
                    if now != lan {
                        lan = now;
                        break;
                    }
                }
                tx.send_replace(State::lan(link(lan), None));
            }
        });
        Reach { state, task }
    }

    /// The Reach now and each change.
    pub fn state(&self) -> watch::Receiver<State> {
        self.state.clone()
    }

    /// Releases everything: the checks end (the Paths' mappings will go here too).
    pub async fn stop(mut self) {
        self.task.abort();
        let _ = (&mut self.task).await;
    }
}

impl Drop for Reach {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Each Reach to the Host pages and the headless stdout (`Event::Reach`), and to `card`; the LAN
/// link to the link field (`Event::Link`) whenever it changes. Ends with the module or `events`.
pub async fn forward(mut state: watch::Receiver<State>, events: mpsc::UnboundedSender<Event>, card: impl Fn(&State)) {
    let mut link = None;
    loop {
        let now = state.borrow_and_update().clone();
        card(&now);
        if let Some(lan) = now.lan_link().filter(|l| link.as_deref() != Some(*l)) {
            link = Some(lan.to_string());
            let _ = events.send(Event::Link { url: lan.to_string() });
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
    const PORTS: Ports = Ports { network: 8190, media_udp: 8189 };

    fn lan() -> Ipv4Addr {
        Ipv4Addr::new(192, 168, 1, 20)
    }

    /// Settings with every check on a stand-in (or a silent address), short waits.
    fn settings(stun: Vec<String>, ssdp: SocketAddr, nat_pmp: SocketAddr) -> Settings {
        let _ = rustls::crypto::ring::default_provider().install_default();
        Settings { stun, ssdp, nat_pmp: Some(nat_pmp), ipv6_route: "[::1]:9".parse().unwrap(), wait: Duration::from_millis(600), every: Duration::from_millis(20), lan }
    }

    /// The first Reach with its checks done.
    async fn checked(reach: &Reach) -> State {
        let mut state = reach.state();
        tokio::time::timeout(Duration::from_secs(10), state.wait_for(|s| s.checks.is_some())).await.expect("checks in time").unwrap().clone()
    }

    fn only_lan(state: &State) {
        assert_eq!((state.reach, state.text.as_str()), (Scope::Lan, "Only people on this Wi-Fi can watch"));
        assert_eq!(state.links, [Link { path: Path::Lan, url: format!("http://192.168.1.20:8190/{SECRET}") }], "the LAN link, always");
        assert!(state.tried.is_empty());
    }

    async fn two_stuns(seen: Ipv4Addr) -> Vec<String> {
        vec![stand_ins::stun(SocketAddrV4::new(seen, 40000)).await, stand_ins::stun(SocketAddrV4::new(seen, 40000)).await]
    }

    #[tokio::test]
    async fn a_wan_address_stun_also_sees_is_a_public_ipv4() {
        let igd = stand_ins::igd(PUBLIC).await;
        let (_quiet, nat_pmp) = stand_ins::silent().await;
        let reach = Reach::start(PORTS, SECRET.into(), settings(two_stuns(PUBLIC).await, igd.ssdp, nat_pmp));
        only_lan(&reach.state().borrow());
        let state = checked(&reach).await;
        let checks = Checks { stun: Some(PUBLIC), mapping: Some(Mapping::EndpointIndependent), router: Some(Router::Upnp), wan: Some(PUBLIC), verdict: Verdict::PublicIpv4, ipv6: None };
        assert_eq!(state.checks, Some(checks));
        only_lan(&state);
        assert_eq!(igd.actions.lock().unwrap().as_slice(), ["urn:schemas-upnp-org:service:WANIPConnection:1#GetExternalIPAddress"]);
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
        let moved = tokio::time::timeout(Duration::from_secs(10), state.wait_for(|s| s.lan_link() == Some(&format!("http://10.0.0.5:8190/{SECRET}")) && s.checks.is_some())).await.expect("checked again").unwrap().clone();
        assert_eq!(moved.checks.unwrap().verdict, Verdict::PublicIpv4);
        reach.stop().await;
        assert!(state.changed().await.is_err(), "nothing runs after stop");
    }

    #[tokio::test]
    async fn forward_sends_each_reach_and_the_lan_link_once_per_change() {
        let (tx, state) = watch::channel(State::lan("http://192.168.1.20:8190/a".into(), None));
        let (events, mut seen) = mpsc::unbounded_channel();
        let cards = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let card = cards.clone();
        let task = tokio::spawn(forward(state, events, move |s: &State| card.lock().unwrap().push(s.text.clone())));
        assert_eq!(seen.recv().await, Some(Event::Link { url: "http://192.168.1.20:8190/a".into() }));
        assert!(matches!(seen.recv().await, Some(Event::Reach(s)) if s.checks.is_none()));
        let checks = Checks { stun: None, mapping: None, router: None, wan: None, verdict: Verdict::Unknown, ipv6: None };
        tx.send_replace(State::lan("http://192.168.1.20:8190/a".into(), Some(checks)));
        assert!(matches!(seen.recv().await, Some(Event::Reach(s)) if s.checks.is_some()), "the same link isn't sent again");
        drop(tx);
        task.await.unwrap();
        assert_eq!(cards.lock().unwrap().as_slice(), [LAN_TEXT, LAN_TEXT]);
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
        assert_eq!(Settings::new(None).stun, ["stun.l.google.com:19302", "stun.cloudflare.com:3478"]);
        assert_eq!(Settings::new(Some(&[])).stun, STUN_SERVERS, "an empty list is no override");
        assert_eq!(Settings::new(Some(&["stun.example.net:3478".to_string()])).stun, ["stun.example.net:3478"]);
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
}
