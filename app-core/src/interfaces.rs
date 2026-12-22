//! Where the App's sockets open (issue #90): on every interface, as its Viewers and its router need,
//! or on loopback alone, in a test. Windows asks for a Firewall rule once for each exe that opens one
//! outside loopback, and each worktree's App and each test binary is another exe. Every bind that
//! isn't on loopback by nature takes its address from here.
use std::ffi::OsStr;
use std::net::{Ipv4Addr, Ipv6Addr};

/// Set, to anything, no socket of the App opens outside loopback: the Windows e2e (app/tests/). Only
/// this PC can watch then.
pub const LOOPBACK_ONLY: &str = "SCREEN_SHARE_DIRECT_LOOPBACK";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interfaces {
    Every,
    Loopback,
}

impl Interfaces {
    /// This process's: every one, unless `LOOPBACK_ONLY` is set. This crate's unit tests are on
    /// loopback without it; tests/interfaces.rs checks what the App gets.
    pub fn here() -> Interfaces {
        if cfg!(test) { Interfaces::Loopback } else { Interfaces::of(std::env::var_os(LOOPBACK_ONLY).as_deref()) }
    }

    /// What `LOOPBACK_ONLY`'s value (none: not set) asks for.
    fn of(value: Option<&OsStr>) -> Interfaces {
        if value.is_some() { Interfaces::Loopback } else { Interfaces::Every }
    }

    /// The IPv4 address to bind.
    pub fn v4(self) -> Ipv4Addr {
        match self {
            Interfaces::Every => Ipv4Addr::UNSPECIFIED,
            Interfaces::Loopback => Ipv4Addr::LOCALHOST,
        }
    }

    /// The IPv6 address to bind.
    pub fn v6(self) -> Ipv6Addr {
        match self {
            Interfaces::Every => Ipv6Addr::UNSPECIFIED,
            Interfaces::Loopback => Ipv6Addr::LOCALHOST,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{media, network};
    use std::net::IpAddr;

    #[tokio::test]
    async fn the_listener_and_the_media_hub_bind_every_interface_and_with_the_variable_loopback_alone() {
        let (every, alone) = (Interfaces::of(None), Interfaces::of(Some(OsStr::new("1"))));
        assert_eq!((every.v4(), every.v6()), (Ipv4Addr::UNSPECIFIED, Ipv6Addr::UNSPECIFIED), "a Broadcaster's run");
        assert_eq!((alone.v4(), alone.v6()), (Ipv4Addr::LOCALHOST, Ipv6Addr::LOCALHOST), "the e2e's");
        assert_eq!(Interfaces::here(), alone, "these tests, with no variable");
        for on in [every, alone] {
            // Windows would ask for a Firewall rule for this very test: there only the addresses above count.
            if cfg!(windows) && on == every {
                continue;
            }
            let (tcp, tcp6) = (network::ipv4_listener(0, on).await.unwrap(), network::ipv6_listener(0, on).expect("this host has IPv6 loopback"));
            let (udp, udp6) = (media::bind(0, on).unwrap(), media::bind_v6(0, on).expect("this host has IPv6 loopback"));
            let bound = [tcp.local_addr(), tcp6.local_addr(), udp.local_addr(), udp6.local_addr()].map(|addr| addr.unwrap().ip());
            let (v4, v6) = (IpAddr::V4(on.v4()), IpAddr::V6(on.v6()));
            assert_eq!(bound, [v4, v6, v4, v6], "{on:?}");
        }
    }
}
