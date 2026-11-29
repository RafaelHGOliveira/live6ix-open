//! The adapters whose addresses Direct mode's MediaMTX may offer viewers (spec
//! 2026-10-08-direct-mode-design.md 5): the ones carrying the PC's real network.
use windows::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS};
use windows::Win32::NetworkManagement::IpHelper::{
    GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211, IP_ADAPTER_ADDRESSES_LH,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Networking::WinSock::AF_UNSPEC;

struct Adapter {
    name: String,
    if_type: u32,
    up: bool,
    gateway: bool,
}

/// Up Ethernet/Wi-Fi adapters with a default gateway, in input order. Tunnels, PPP, Tailscale/WireGuard
/// (types 53/131) and gatewayless host-only switches (WSL, VirtualBox, Hyper-V Default Switch) stay out.
fn pick(adapters: &[Adapter]) -> Vec<String> {
    adapters.iter().filter(|a| a.up && a.gateway && matches!(a.if_type, IF_TYPE_ETHERNET_CSMACD | IF_TYPE_IEEE80211)).map(|a| a.name.clone()).collect()
}

/// The adapters MediaMTX may offer, or `None` when Windows can't say (then every interface, as before).
pub fn lan_interfaces() -> Option<Vec<String>> {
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
            adapters.push(Adapter {
                name: if a.FriendlyName.is_null() { String::new() } else { String::from_utf16_lossy(unsafe { a.FriendlyName.as_wide() }) },
                if_type: a.IfType,
                up: a.OperStatus == IfOperStatusUp,
                gateway: !a.FirstGatewayAddress.is_null(),
            });
            cur = a.Next;
        }
        return Some(pick(&adapters));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(name: &str, if_type: u32, up: bool, gateway: bool) -> Adapter {
        Adapter { name: name.into(), if_type, up, gateway }
    }

    #[test]
    fn pick_keeps_ethernet_and_wifi_with_a_gateway() {
        let list = [a("Ethernet", 6, true, true), a("Wi-Fi", 71, true, true)];
        assert_eq!(pick(&list), ["Ethernet", "Wi-Fi"]);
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
        assert!(pick(&list).is_empty());
    }

    #[test]
    fn this_pcs_adapters_are_listed() {
        let names = lan_interfaces().expect("GetAdaptersAddresses failed");
        println!("lan_interfaces: {names:?}");
    }
}
