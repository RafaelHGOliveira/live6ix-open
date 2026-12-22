//! A STUN Binding request (RFC 5389) from one UDP socket to each server in turn: the address each
//! one saw gives the public IPv4, and comparing them gives the mapping behavior.
use super::Mapping;
use crate::interfaces::Interfaces;
use ring::rand::SecureRandom;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;
use tokio::net::UdpSocket;

pub(crate) const MAGIC: u32 = 0x2112_A442;
pub(crate) const BINDING_REQUEST: u16 = 0x0001;
pub(crate) const BINDING_SUCCESS: u16 = 0x0101;
pub(crate) const XOR_MAPPED_ADDRESS: u16 = 0x0020;
const MAPPED_ADDRESS: u16 = 0x0001;
/// A lost request or answer is sent again after this, until the server's wait runs out.
const RESEND: Duration = Duration::from_millis(500);

/// What the STUN servers said: the public IPv4 the first answer named, and the mapping behavior
/// once two answered.
#[derive(Debug, Default, PartialEq)]
pub struct Probe {
    pub public: Option<Ipv4Addr>,
    pub mapping: Option<Mapping>,
}

/// Asks each of `servers` (`host:port`), each within `wait`.
pub async fn probe(servers: &[String], wait: Duration) -> Probe {
    let Ok(socket) = UdpSocket::bind((Interfaces::here().v4(), 0)).await else { return Probe::default() };
    let mut seen: Vec<SocketAddrV4> = Vec::new();
    for server in servers {
        let resolved = tokio::time::timeout(wait, tokio::net::lookup_host(server.as_str())).await;
        let Some(addr) = resolved.ok().and_then(Result::ok).and_then(|mut all| all.find(SocketAddr::is_ipv4)) else { continue };
        if let Some(mapped) = query(&socket, addr, wait).await {
            seen.push(mapped);
        }
    }
    let mapping = (seen.len() >= 2).then(|| if seen.iter().all(|m| *m == seen[0]) { Mapping::EndpointIndependent } else { Mapping::EndpointDependent });
    Probe { public: seen.first().map(|m| *m.ip()), mapping }
}

async fn query(socket: &UdpSocket, server: SocketAddr, wait: Duration) -> Option<SocketAddrV4> {
    let mut id = [0u8; 12];
    ring::rand::SystemRandom::new().fill(&mut id).ok()?;
    let request = request(&id);
    let deadline = tokio::time::Instant::now() + wait;
    let mut buf = [0u8; 1500];
    while tokio::time::Instant::now() < deadline {
        // A failed send (no route) is the server silent.
        socket.send_to(&request, server).await.ok()?;
        let resend = (tokio::time::Instant::now() + RESEND).min(deadline);
        // Windows reports an ICMP unreachable as an error on the next receive: read on.
        while let Ok(received) = tokio::time::timeout_at(resend, socket.recv_from(&mut buf)).await {
            if let Ok((n, from)) = received
                && from == server
                && let Some(mapped) = mapped(&buf[..n], &id)
            {
                return Some(mapped);
            }
        }
    }
    None
}

pub(crate) fn request(id: &[u8; 12]) -> [u8; 20] {
    let mut r = [0u8; 20];
    r[..2].copy_from_slice(&BINDING_REQUEST.to_be_bytes());
    r[4..8].copy_from_slice(&MAGIC.to_be_bytes());
    r[8..].copy_from_slice(id);
    r
}

/// The address a Binding success answer to `id` names; none for anything else.
pub(crate) fn mapped(answer: &[u8], id: &[u8; 12]) -> Option<SocketAddrV4> {
    if answer.len() < 20 || answer[..2] != BINDING_SUCCESS.to_be_bytes() || answer[4..8] != MAGIC.to_be_bytes() || answer[8..20] != id[..] {
        return None;
    }
    let mut plain = None;
    let mut at = 20;
    while at + 4 <= answer.len() {
        let kind = u16::from_be_bytes([answer[at], answer[at + 1]]);
        let len = u16::from_be_bytes([answer[at + 2], answer[at + 3]]) as usize;
        let value = answer.get(at + 4..at + 4 + len)?;
        // Family 1 is IPv4: one reserved byte, the family, the port, the address.
        if value.len() == 8 && value[1] == 0x01 {
            let port = u16::from_be_bytes([value[2], value[3]]);
            let ip = u32::from_be_bytes([value[4], value[5], value[6], value[7]]);
            match kind {
                XOR_MAPPED_ADDRESS => return Some(SocketAddrV4::new(Ipv4Addr::from(ip ^ MAGIC), port ^ (MAGIC >> 16) as u16)),
                MAPPED_ADDRESS => plain = Some(SocketAddrV4::new(Ipv4Addr::from(ip), port)),
                _ => {}
            }
        }
        at += 4 + len.div_ceil(4) * 4;
    }
    plain
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_counts_only_for_its_own_request() {
        let id = [7u8; 12];
        let at = SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 7), 40000);
        let answer = super::super::stand_ins::stun_answer(&id, at);
        assert_eq!(mapped(&answer, &id), Some(at));
        assert_eq!(mapped(&answer, &[8u8; 12]), None, "another transaction");
        assert_eq!(mapped(&answer[..20], &id), None, "no address in it");
        assert_eq!(mapped(&request(&id), &id), None, "a request is no answer");
    }

    #[test]
    fn a_plain_mapped_address_is_read_when_no_xor_one_comes() {
        let id = [1u8; 12];
        let mut answer = request(&id).to_vec();
        answer[..2].copy_from_slice(&BINDING_SUCCESS.to_be_bytes());
        answer[2..4].copy_from_slice(&12u16.to_be_bytes());
        answer.extend_from_slice(&[0x00, 0x01, 0x00, 0x08, 0x00, 0x01, 0x1f, 0x90, 198, 51, 100, 4]);
        assert_eq!(mapped(&answer, &id), Some(SocketAddrV4::new(Ipv4Addr::new(198, 51, 100, 4), 8080)));
    }
}
