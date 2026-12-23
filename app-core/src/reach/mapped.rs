//! The Mapped path (issue #31): the network listener's TCP port and the media hub's UDP port mapped
//! on the router, over UPnP IGD (`AddPortMapping`), then NAT-PMP (RFC 6886), then PCP (RFC 6887, MAP).
//! One protocol holds both; a protocol that grants only one has it removed, and the next is tried.
//!
//! A mapping counts only when the address the router maps on is the one STUN sees: anything else
//! is a NAT further out, and the mapping is removed. UDP must keep its port, as the hub advertises
//! it; TCP may get another, which the link then carries. Leases are `Settings::lease` and renewed
//! at half; a router that grants only permanent leases (UPnP's 725) gets one, removed all the same.
//!
//! The IPv6 path's inbound pinholes (issue #32) are held the same way, on the same two ports, for
//! the PC's global IPv6 address: UPnP IGDv2's `WANIPv6FirewallControl` (`AddPinhole`, renewed by
//! `UpdatePinhole`), then PCP's MAP over IPv6 (`Gateways::pcp6`). A pinhole counts only on that
//! address: no NAT stands in front of an IPv6 one. **[NAT assumption]**
use super::Ports;
use super::router::{self, FIREWALL_SERVICES, Igd, WAN_SERVICES};
use crate::interfaces::Interfaces;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;

/// How the mappings are named on the router's page.
const DESCRIPTION: &str = "Live6ix";
/// UPnP's OnlyPermanentLeasesSupported.
const PERMANENT_ONLY: u16 = 725;
/// The longest pinhole lease `AddPinhole` takes (WANIPv6FirewallControl:1).
const PINHOLE_LEASE: u32 = 86_400;

/// Where the mapping requests go.
pub(super) struct Gateways {
    pub ssdp: SocketAddr,
    /// NAT-PMP's and PCP's (they share UDP port 5351).
    pub gateway: SocketAddr,
    /// PCP's over IPv6, for the pinholes.
    pub pcp6: SocketAddr,
    /// This PC's LAN address: UPnP's internal client.
    pub lan: Ipv4Addr,
    pub wait: Duration,
    pub lease: Duration,
    /// True once the module quits.
    pub quit: watch::Receiver<bool>,
}

impl Gateways {
    fn quitting(&self) -> bool {
        *self.quit.borrow()
    }

    /// `Igd::find`, given up at once when the module quits: it maps nothing, so nothing is left behind.
    /// A mapping request isn't cut short (its grant would be lost), but no other follows it.
    async fn find(&self, services: &[&str]) -> Option<Igd> {
        let mut quit = self.quit.clone();
        tokio::select! {
            igd = Igd::find(self.ssdp, self.wait, services) => igd,
            _ = quit.wait_for(|q| *q) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Transport {
    Tcp,
    Udp,
}

impl Transport {
    fn upnp(self) -> &'static str {
        match self {
            Transport::Tcp => "TCP",
            Transport::Udp => "UDP",
        }
    }

    fn nat_pmp(self) -> u8 {
        match self {
            Transport::Udp => 1,
            Transport::Tcp => 2,
        }
    }

    fn iana(self) -> u8 {
        match self {
            Transport::Tcp => 6,
            Transport::Udp => 17,
        }
    }
}

enum Way {
    Upnp(Igd),
    NatPmp,
    Pcp,
    /// IGDv2's IPv6 firewall service, opening pinholes for the address.
    Pinhole(Igd, Ipv6Addr),
    /// PCP over IPv6 (`Gateways::pcp6`), for the address.
    Pcp6(Ipv6Addr),
}

/// One mapping the router granted.
struct Grant {
    transport: Transport,
    port: u16,
    external: u16,
    /// Seconds; 0: permanent, never renewed.
    lifetime: u32,
    /// PCP's: its renewals and its removal name the mapping by it.
    nonce: [u8; 12],
    /// A UPnP pinhole's `UniqueID`: its renewals and its removal name it by it.
    id: String,
}

/// What asking for the mappings again gave (`Held::renew`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Renewal {
    /// Every one is held, on the address and the port the link carries.
    Same,
    /// The router maps on another public address or port now: the link leads nowhere.
    Moved,
    /// The router refused one or didn't answer: the mappings may still hold.
    Failed,
}

/// The mappings (or pinholes) held: TCP and UDP, for the whole Live.
pub(super) struct Held {
    way: Way,
    tcp: Grant,
    udp: Option<Grant>,
    public: IpAddr,
    renew_at: Option<Instant>,
}

/// Maps `ports` on the router, trying UPnP IGD, then NAT-PMP, then PCP; none when no protocol
/// granted both on `public`, the address STUN sees.
pub(super) async fn map(g: &Gateways, ports: Ports, public: Ipv4Addr) -> Option<Held> {
    let public = IpAddr::V4(public);
    if let Some(igd) = g.find(&WAN_SERVICES).await
        && let Some(held) = try_way(g, Way::Upnp(igd), ports, public).await
    {
        return Some(held);
    }
    if let Some(held) = try_way(g, Way::NatPmp, ports, public).await {
        return Some(held);
    }
    try_way(g, Way::Pcp, ports, public).await
}

/// Opens inbound pinholes for `ports` on `ipv6`, trying UPnP IGDv2, then PCP over IPv6; none when
/// the router has neither or refused one of the two.
pub(super) async fn pinhole(g: &Gateways, ports: Ports, ipv6: Ipv6Addr) -> Option<Held> {
    if let Some(igd) = g.find(&FIREWALL_SERVICES).await
        && let Some(held) = try_way(g, Way::Pinhole(igd, ipv6), ports, IpAddr::V6(ipv6)).await
    {
        return Some(held);
    }
    try_way(g, Way::Pcp6(ipv6), ports, IpAddr::V6(ipv6)).await
}

async fn try_way(g: &Gateways, way: Way, ports: Ports, public: IpAddr) -> Option<Held> {
    if g.quitting() {
        return None;
    }
    let (tcp, address) = way.add(g, Transport::Tcp, ports.network, None).await?;
    let mut held = Held { way, tcp, udp: None, public, renew_at: None };
    if g.quitting() || address != Some(public) || !held.map_udp(g, ports.udp).await {
        held.remove(g).await;
        return None;
    }
    Some(held)
}

impl Held {
    pub fn public(&self) -> IpAddr {
        self.public
    }

    /// The port the link carries.
    pub fn link_port(&self) -> u16 {
        self.tcp.external
    }

    /// When the leases need renewing; none when every one is permanent.
    pub fn renew_at(&self) -> Option<Instant> {
        self.renew_at
    }

    fn schedule(&mut self) {
        let shortest = [Some(&self.tcp), self.udp.as_ref()].into_iter().flatten().map(|m| m.lifetime).filter(|&l| l > 0).min();
        self.renew_at = shortest.map(|l| Instant::now() + Duration::from_secs(l as u64) / 2);
    }

    /// Asks for every mapping again, the permanent ones too: a router that restarted forgot them. Nothing
    /// is removed here, so a router that is silent for a moment cuts nobody.
    pub async fn renew(&mut self, g: &Gateways) -> Renewal {
        for grant in [Some(&mut self.tcp), self.udp.as_mut()].into_iter().flatten() {
            let Some((again, on)) = self.way.add(g, grant.transport, grant.port, Some(&*grant)).await else { return Renewal::Failed };
            if on.is_some_and(|on| on.is_unspecified()) {
                // A router whose own connection is down names no address: not another one.
                return Renewal::Failed;
            }
            let moved = again.external != grant.external || on.is_some_and(|on| on != self.public);
            *grant = again;
            if moved {
                return Renewal::Moved;
            }
        }
        self.schedule();
        Renewal::Same
    }

    /// The media hub's UDP port mapped, on the same port; false when the router refused it or gave
    /// another (the hub advertises its own).
    async fn map_udp(&mut self, g: &Gateways, port: u16) -> bool {
        let Some((grant, _)) = self.way.add(g, Transport::Udp, port, None).await else { return false };
        let kept = grant.external == port;
        if kept {
            self.udp = Some(grant);
        } else {
            self.way.delete(g, &grant).await;
        }
        self.schedule();
        kept
    }

    /// Removes every mapping held.
    pub async fn remove(self, g: &Gateways) {
        if let Some(udp) = &self.udp {
            self.way.delete(g, udp).await;
        }
        self.way.delete(g, &self.tcp).await;
    }
}

/// 96 random bits from the OS: a PCP mapping's nonce.
fn nonce() -> [u8; 12] {
    use ring::rand::SecureRandom;
    let mut bytes = [0u8; 12];
    let _ = ring::rand::SystemRandom::new().fill(&mut bytes);
    bytes
}

/// The address this PC sends to `gateway` from: PCP's client address over IPv4.
fn source(gateway: SocketAddr) -> Option<Ipv4Addr> {
    let udp = std::net::UdpSocket::bind((Interfaces::here().v4(), 0)).ok()?;
    udp.connect(gateway).ok()?;
    match udp.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) => Some(ip),
        std::net::IpAddr::V6(_) => None,
    }
}

/// Where a PCP request goes and who it is for.
struct Pcp {
    server: SocketAddr,
    /// The client address: IPv4-mapped over IPv4.
    client: Ipv6Addr,
    /// The external address suggested: IPv4's or IPv6's "any".
    suggested: Ipv6Addr,
}

impl Pcp {
    fn v4(g: &Gateways) -> Option<Pcp> {
        Some(Pcp { server: g.gateway, client: source(g.gateway)?.to_ipv6_mapped(), suggested: Ipv4Addr::UNSPECIFIED.to_ipv6_mapped() })
    }

    fn v6(g: &Gateways, ipv6: Ipv6Addr) -> Pcp {
        Pcp { server: g.pcp6, client: ipv6, suggested: Ipv6Addr::UNSPECIFIED }
    }
}

impl Way {
    fn pcp(&self, g: &Gateways) -> Option<Pcp> {
        match self {
            Way::Pcp6(ipv6) => Some(Pcp::v6(g, *ipv6)),
            _ => Pcp::v4(g),
        }
    }

    /// Maps `port` (or renews `again`, its grant): the grant and the address it is on.
    async fn add(&self, g: &Gateways, transport: Transport, port: u16, again: Option<&Grant>) -> Option<(Grant, Option<IpAddr>)> {
        let lease = u32::try_from(g.lease.as_secs()).unwrap_or(u32::MAX).max(1);
        match self {
            Way::Upnp(igd) => {
                let mut lifetime = lease;
                let args = |lifetime: u32| {
                    [
                        ("NewRemoteHost", String::new()),
                        ("NewExternalPort", port.to_string()),
                        ("NewProtocol", transport.upnp().to_string()),
                        ("NewInternalPort", port.to_string()),
                        ("NewInternalClient", g.lan.to_string()),
                        ("NewEnabled", "1".to_string()),
                        ("NewPortMappingDescription", DESCRIPTION.to_string()),
                        ("NewLeaseDuration", lifetime.to_string()),
                    ]
                };
                match igd.call("AddPortMapping", &args(lifetime)).await {
                    Ok(_) => {}
                    Err(PERMANENT_ONLY) => {
                        lifetime = 0;
                        igd.call("AddPortMapping", &args(0)).await.ok()?;
                    }
                    Err(_) => return None,
                }
                let grant = Grant { transport, port, external: port, lifetime, nonce: [0; 12], id: String::new() };
                Some((grant, igd.external_ip().await.map(IpAddr::V4)))
            }
            Way::NatPmp => {
                let answer = nat_pmp_map(g, transport, port, port, lease).await?;
                let lifetime = u32::from_be_bytes(answer[12..16].try_into().ok()?);
                if lifetime == 0 {
                    return None;
                }
                let grant = Grant { transport, port, external: u16::from_be_bytes([answer[10], answer[11]]), lifetime, nonce: [0; 12], id: String::new() };
                Some((grant, router::nat_pmp(g.gateway, g.wait).await.map(IpAddr::V4)))
            }
            Way::Pcp | Way::Pcp6(_) => {
                let nonce = again.map_or_else(self::nonce, |a| a.nonce);
                let answer = pcp_map(g.wait, &self.pcp(g)?, transport, port, port, lease, nonce).await?;
                let lifetime = u32::from_be_bytes(answer[4..8].try_into().ok()?);
                if lifetime == 0 {
                    return None;
                }
                let grant = Grant { transport, port, external: u16::from_be_bytes([answer[42], answer[43]]), lifetime, nonce, id: String::new() };
                let ip = Ipv6Addr::from(<[u8; 16]>::try_from(&answer[44..60]).ok()?);
                let on = match self {
                    Way::Pcp6(_) => Some(IpAddr::V6(ip)),
                    _ => ip.to_ipv4_mapped().map(IpAddr::V4),
                };
                Some((grant, on))
            }
            Way::Pinhole(igd, ipv6) => {
                let lifetime = lease.min(PINHOLE_LEASE);
                let id = match again {
                    Some(held) => {
                        igd.call("UpdatePinhole", &[("UniqueID", held.id.clone()), ("NewLeaseTime", lifetime.to_string())]).await.ok()?;
                        held.id.clone()
                    }
                    None => {
                        let args = [
                            ("RemoteHost", String::new()),
                            ("RemotePort", "0".to_string()),
                            ("InternalClient", ipv6.to_string()),
                            ("InternalPort", port.to_string()),
                            ("Protocol", transport.iana().to_string()),
                            ("LeaseTime", lifetime.to_string()),
                        ];
                        router::tag(&igd.call("AddPinhole", &args).await.ok()?, "UniqueID")?.to_string()
                    }
                };
                Some((Grant { transport, port, external: port, lifetime, nonce: [0; 12], id }, Some(IpAddr::V6(*ipv6))))
            }
        }
    }

    async fn delete(&self, g: &Gateways, grant: &Grant) {
        match self {
            Way::Upnp(igd) => {
                let args = [("NewRemoteHost", String::new()), ("NewExternalPort", grant.external.to_string()), ("NewProtocol", grant.transport.upnp().to_string())];
                let _ = igd.call("DeletePortMapping", &args).await;
            }
            Way::NatPmp => {
                let _ = nat_pmp_map(g, grant.transport, grant.port, 0, 0).await;
            }
            Way::Pcp | Way::Pcp6(_) => {
                if let Some(pcp) = self.pcp(g) {
                    let _ = pcp_map(g.wait, &pcp, grant.transport, grant.port, 0, 0, grant.nonce).await;
                }
            }
            Way::Pinhole(igd, _) => {
                let _ = igd.call("DeletePinhole", &[("UniqueID", grant.id.clone())]).await;
            }
        }
    }
}

/// NAT-PMP's mapping request (lifetime 0 removes it): the successful answer only.
async fn nat_pmp_map(g: &Gateways, transport: Transport, port: u16, external: u16, lifetime: u32) -> Option<Vec<u8>> {
    let op = transport.nat_pmp();
    let mut request = vec![0, op, 0, 0];
    request.extend_from_slice(&port.to_be_bytes());
    request.extend_from_slice(&external.to_be_bytes());
    request.extend_from_slice(&lifetime.to_be_bytes());
    // Version 0, opcode 128 + op, result, epoch, the internal port asked.
    let answer = router::ask(g.gateway, &request, g.wait, |a| a.len() >= 16 && a[..2] == [0, 128 + op] && a[8..10] == port.to_be_bytes()).await?;
    (answer[2..4] == [0, 0]).then_some(answer)
}

/// PCP's MAP request to `pcp` (lifetime 0 removes it): the successful answer naming `nonce` only.
/// A NAT-PMP-only router's answer (version 0) refuses at once.
async fn pcp_map(wait: Duration, pcp: &Pcp, transport: Transport, port: u16, external: u16, lifetime: u32, nonce: [u8; 12]) -> Option<Vec<u8>> {
    let mut request = vec![2, 1, 0, 0];
    request.extend_from_slice(&lifetime.to_be_bytes());
    request.extend_from_slice(&pcp.client.octets());
    request.extend_from_slice(&nonce);
    request.extend_from_slice(&[transport.iana(), 0, 0, 0]);
    request.extend_from_slice(&port.to_be_bytes());
    request.extend_from_slice(&external.to_be_bytes());
    request.extend_from_slice(&pcp.suggested.octets());
    let answer = router::ask(pcp.server, &request, wait, |a| (a.len() >= 2 && a[0] == 0) || (a.len() >= 60 && a[..2] == [2, 0x81] && a[24..36] == nonce)).await?;
    (answer[0] == 2 && answer[3] == 0).then_some(answer)
}
