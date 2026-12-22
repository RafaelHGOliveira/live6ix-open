//! The addresses the media hub offers Viewers (spec 2026-10-08-direct-mode-design.md 5, issue #76):
//! those of the adapters carrying the PC's real network. And the router of that network, which the
//! Reach module asks for its mappings.
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use windows::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS};
use windows::Win32::NetworkManagement::IpHelper::{
    GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211, IP_ADAPTER_ADDRESSES_LH,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR, SOCKADDR_IN, SOCKADDR_IN6};

struct Adapter {
    /// Only the tests read it: which adapters `pick` kept.
    #[cfg_attr(not(test), allow(dead_code))]
    name: String,
    if_type: u32,
    up: bool,
    gateway: bool,
    gateways: Vec<IpAddr>,
    addresses: Vec<IpAddr>,
}

/// Up Ethernet/Wi-Fi adapters with a default gateway, in input order. Tunnels, PPP, Tailscale/WireGuard
/// (types 53/131) and gatewayless host-only switches (WSL, VirtualBox, Hyper-V Default Switch) stay out.
fn pick(adapters: &[Adapter]) -> Vec<&Adapter> {
    adapters.iter().filter(|a| a.up && a.gateway && matches!(a.if_type, IF_TYPE_ETHERNET_CSMACD | IF_TYPE_IEEE80211)).collect()
}

/// An address a Viewer could reach: not loopback, not link-local (169.254/16, fe80::/10), not
/// unspecified.
fn usable(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => !(v4.is_loopback() || v4.is_link_local() || v4.is_unspecified()),
        IpAddr::V6(v6) => !(v6.is_loopback() || v6.is_unspecified() || v6.segments()[0] & 0xffc0 == 0xfe80),
    }
}

/// The addresses of the adapters the hub may offer, or `None` when Windows can't say (then the one its
/// default route leaves from).
pub fn lan_addresses() -> Option<Vec<IpAddr>> {
    Some(pick(&adapters()?).into_iter().flat_map(|a| a.addresses.iter().copied()).collect())
}

/// The router of the network this PC is on as `lan`, for NAT-PMP and PCP: `None` when Windows names none.
pub fn gateway(lan: Ipv4Addr) -> Option<Ipv4Addr> {
    gateway_of(&adapters()?, lan)
}

/// The first IPv4 gateway of the adapter that has the address `lan`.
fn gateway_of(adapters: &[Adapter], lan: Ipv4Addr) -> Option<Ipv4Addr> {
    let on = adapters.iter().find(|a| a.addresses.contains(&IpAddr::V4(lan)))?;
    on.gateways.iter().find_map(|g| match g {
        IpAddr::V4(v4) if !v4.is_unspecified() => Some(*v4),
        _ => None,
    })
}

/// This PC's adapters, or `None` when Windows can't say.
fn adapters() -> Option<Vec<Adapter>> {
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 16 * 1024;
    for _ in 0..3 {
        // u64 elements keep the buffer 8-aligned, as IP_ADAPTER_ADDRESSES_LH needs.
        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
        let head = buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
        let rc = unsafe { GetAdaptersAddresses(AF_UNSPEC.0 as u32, flags, None, Some(head), &mut size) };
        if rc == ERROR_BUFFER_OVERFLOW.0 {
            continue;
        }
        if rc != ERROR_SUCCESS.0 {
            return None;
        }
        let mut adapters = Vec::new();
        let mut cur = head as *const IP_ADAPTER_ADDRESSES_LH;
        while !cur.is_null() {
            let a = unsafe { &*cur };
            let mut addresses = Vec::new();
            let mut unicast = a.FirstUnicastAddress;
            while !unicast.is_null() {
                let u = unsafe { &*unicast };
                if let Some(ip) = unsafe { ip_of(u.Address.lpSockaddr) }.filter(usable) {
                    addresses.push(ip);
                }
                unicast = u.Next;
            }
            let mut gateways = Vec::new();
            let mut gateway = a.FirstGatewayAddress;
            while !gateway.is_null() {
                let g = unsafe { &*gateway };
                gateways.extend(unsafe { ip_of(g.Address.lpSockaddr) });
                gateway = g.Next;
            }
            adapters.push(Adapter {
                name: if a.FriendlyName.is_null() { String::new() } else { String::from_utf16_lossy(unsafe { a.FriendlyName.as_wide() }) },
                if_type: a.IfType,
                up: a.OperStatus == IfOperStatusUp,
                gateway: !a.FirstGatewayAddress.is_null(),
                gateways,
                addresses,
            });
            cur = a.Next;
        }
        return Some(adapters);
    }
    None
}

/// The IP address a `SOCKADDR` holds, when it is IPv4 or IPv6.
///
/// # Safety
/// `sockaddr` is null or points at a valid `SOCKADDR` of the length its family says (which
/// `GetAdaptersAddresses` guarantees for the addresses it returns).
unsafe fn ip_of(sockaddr: *const SOCKADDR) -> Option<IpAddr> {
    if sockaddr.is_null() {
        return None;
    }
    let family = unsafe { (*sockaddr).sa_family };
    if family == AF_INET {
        let v4 = unsafe { &*(sockaddr as *const SOCKADDR_IN) };
        Some(IpAddr::V4(Ipv4Addr::from(u32::from_be(unsafe { v4.sin_addr.S_un.S_addr }))))
    } else if family == AF_INET6 {
        let v6 = unsafe { &*(sockaddr as *const SOCKADDR_IN6) };
        Some(IpAddr::V6(Ipv6Addr::from(unsafe { v6.sin6_addr.u.Byte })))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(name: &str, if_type: u32, up: bool, gateway: bool) -> Adapter {
        Adapter { name: name.into(), if_type, up, gateway, gateways: vec![], addresses: vec![] }
    }

    #[test]
    fn the_gateway_is_the_one_of_the_adapter_with_the_lan_address() {
        let on = |name: &str, gateways: &[&str], addresses: &[&str]| Adapter {
            gateways: gateways.iter().map(|g| g.parse().unwrap()).collect(),
            addresses: addresses.iter().map(|g| g.parse().unwrap()).collect(),
            ..a(name, 6, true, !gateways.is_empty())
        };
        let list = [on("vEthernet", &[], &["172.20.0.1"]), on("Ethernet", &["10.9.9.1"], &["10.9.9.4"]), on("Wi-Fi", &["fe80::1", "192.168.1.254"], &["fd00::7", "192.168.1.20"])];
        assert_eq!(gateway_of(&list, Ipv4Addr::new(192, 168, 1, 20)), Some(Ipv4Addr::new(192, 168, 1, 254)));
        assert_eq!(gateway_of(&list, Ipv4Addr::new(172, 20, 0, 1)), None, "an adapter with none");
        assert_eq!(gateway_of(&list, Ipv4Addr::new(192, 168, 1, 21)), None, "no such adapter");
    }

    fn names(list: &[Adapter]) -> Vec<&str> {
        pick(list).into_iter().map(|a| a.name.as_str()).collect()
    }

    #[test]
    fn pick_keeps_ethernet_and_wifi_with_a_gateway() {
        let list = [a("Ethernet", 6, true, true), a("Wi-Fi", 71, true, true)];
        assert_eq!(names(&list), ["Ethernet", "Wi-Fi"]);
    }

    #[test]
    fn pick_drops_vpn_virtual_and_gatewayless() {
        let list = [
            a("Tailscale", 53, true, true),
            a("WireGuard", 131, true, true),
            a("vEthernet (WSL)", 6, true, false),
            a("Ethernet 2", 6, false, true),
            a("Loopback Pseudo-Interface 1", 24, true, false),
        ];
        assert!(names(&list).is_empty());
    }

    #[test]
    fn only_addresses_a_viewer_could_reach_are_offered() {
        for good in ["192.168.1.20", "10.0.0.7", "100.72.1.9", "2804:14c:5b80::1a2b", "fd00::7"] {
            assert!(usable(&good.parse().unwrap()), "{good}");
        }
        for bad in ["127.0.0.1", "169.254.12.3", "0.0.0.0", "::1", "::", "fe80::1", "febf::1"] {
            assert!(!usable(&bad.parse().unwrap()), "{bad}");
        }
    }

    #[test]
    fn this_pcs_addresses_are_listed() {
        let addresses = lan_addresses().expect("GetAdaptersAddresses failed");
        println!("lan_addresses: {addresses:?}");
        assert!(addresses.iter().all(usable));
        // Not `network::lan_ip`: it opens a socket outside loopback, and a test opens none (issue #90).
        let lan = addresses.iter().find_map(|ip| match ip {
            IpAddr::V4(v4) => Some(*v4),
            IpAddr::V6(_) => None,
        });
        println!("gateway: {:?}", lan.and_then(gateway));
    }
}
