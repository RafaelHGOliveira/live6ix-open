//! The router's WAN address: UPnP IGD first (SSDP, its description, `GetExternalIPAddress`), then
//! NAT-PMP (RFC 6886, opcode 0). Only the router that answered is believed: an IGD's description
//! and control URL must be on the address its SSDP answer came from, a NAT-PMP answer from the
//! gateway asked. The Mapped path (`mapped`) speaks to the same IGD and gateway, and the IPv6
//! path to an IGDv2's IPv6 firewall service (`FIREWALL_SERVICES`).
use super::Router;
use crate::interfaces::Interfaces;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;
use tokio::net::UdpSocket;

/// The IGD's description and SOAP answer: more is no router's.
const MAX_BODY: usize = 64 * 1024;
/// SSDP's search for an IGD (IGD v2 routers answer it too).
const SEARCH: &str = "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\n\r\n";
const RESEND: Duration = Duration::from_millis(500);
/// The WAN connection services that answer `GetExternalIPAddress` and map ports.
pub(super) const WAN_SERVICES: [&str; 3] = ["urn:schemas-upnp-org:service:WANIPConnection:2", "urn:schemas-upnp-org:service:WANIPConnection:1", "urn:schemas-upnp-org:service:WANPPPConnection:1"];
/// IGDv2's IPv6 firewall service, which opens inbound pinholes (`AddPinhole`).
pub(super) const FIREWALL_SERVICES: [&str; 1] = ["urn:schemas-upnp-org:service:WANIPv6FirewallControl:1"];

/// The router's WAN address and how it was learned; none when no router answered within `wait`.
pub async fn wan(ssdp: SocketAddr, natpmp: Option<SocketAddr>, wait: Duration) -> Option<(Router, Ipv4Addr)> {
    if let Some(ip) = upnp(ssdp, wait).await {
        return Some((Router::Upnp, ip));
    }
    nat_pmp(natpmp?, wait).await.map(|ip| (Router::NatPmp, ip))
}

async fn upnp(ssdp: SocketAddr, wait: Duration) -> Option<Ipv4Addr> {
    Igd::find(ssdp, wait, &WAN_SERVICES).await?.external_ip().await
}

/// One of a UPnP IGD's services, found over SSDP: what its SOAP actions go to.
pub(super) struct Igd {
    http: reqwest::Client,
    control: reqwest::Url,
    service: String,
}

impl Igd {
    /// The first IGD that answers an M-SEARCH to `ssdp` within `wait`, with its description and
    /// the control URL of one of `services` on the address that answered.
    pub(super) async fn find(ssdp: SocketAddr, wait: Duration, services: &[&str]) -> Option<Igd> {
        let location = discover(ssdp, wait).await?;
        let http = reqwest::Client::builder().no_proxy().timeout(wait).redirect(reqwest::redirect::Policy::none()).build().ok()?;
        let description = body(http.get(location.clone()).send().await.ok()?).await?;
        let (service, control) = control_url(&description, services)?;
        let control = location.join(&control).ok().filter(|c| c.scheme() == "http" && c.host() == location.host() && c.port_or_known_default() == location.port_or_known_default())?;
        Some(Igd { http, control, service })
    }

    /// `action` with `args`: the answer's body, or the UPnP error code of its fault (0 when the
    /// router named none or didn't answer).
    pub(super) async fn call(&self, action: &str, args: &[(&str, String)]) -> Result<String, u16> {
        let service = &self.service;
        let args: String = args.iter().map(|(name, value)| format!("<{name}>{value}</{name}>")).collect();
        let envelope = format!(
            r#"<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><s:Body><u:{action} xmlns:u="{service}">{args}</u:{action}></s:Body></s:Envelope>"#
        );
        let answer = self
            .http
            .post(self.control.clone())
            .header("Content-Type", r#"text/xml; charset="utf-8""#)
            .header("SOAPAction", format!(r#""{service}#{action}""#))
            .body(envelope)
            .send()
            .await
            .map_err(|_| 0u16)?;
        let ok = answer.status().is_success();
        let text = body(answer).await.ok_or(0u16)?;
        if ok {
            Ok(text)
        } else {
            Err(tag(&text, "errorCode").and_then(|c| c.parse().ok()).unwrap_or(0))
        }
    }

    /// The WAN address, `GetExternalIPAddress`.
    pub(super) async fn external_ip(&self) -> Option<Ipv4Addr> {
        tag(&self.call("GetExternalIPAddress", &[]).await.ok()?, "NewExternalIPAddress")?.parse().ok()
    }
}

/// The `LOCATION` of the first IGD that answers an M-SEARCH sent to `ssdp`, when it names the
/// address that answered.
async fn discover(ssdp: SocketAddr, wait: Duration) -> Option<reqwest::Url> {
    let socket = UdpSocket::bind((Interfaces::here().v4(), 0)).await.ok()?;
    let deadline = tokio::time::Instant::now() + wait;
    let mut buf = [0u8; 2048];
    while tokio::time::Instant::now() < deadline {
        socket.send_to(SEARCH.as_bytes(), ssdp).await.ok()?;
        let resend = (tokio::time::Instant::now() + RESEND).min(deadline);
        while let Ok(received) = tokio::time::timeout_at(resend, socket.recv_from(&mut buf)).await {
            let Ok((n, from)) = received else { continue };
            if let Some(location) = location(&String::from_utf8_lossy(&buf[..n]))
                && location.scheme() == "http"
                && location.host_str().and_then(|h| h.parse::<IpAddr>().ok()) == Some(from.ip())
            {
                return Some(location);
            }
        }
    }
    None
}

fn location(answer: &str) -> Option<reqwest::Url> {
    let mut lines = answer.lines();
    lines.next().filter(|status| status.starts_with("HTTP/1.1 200"))?;
    let value = lines.filter_map(|l| l.split_once(':')).find(|(k, _)| k.trim().eq_ignore_ascii_case("location"))?.1;
    reqwest::Url::parse(value.trim()).ok()
}

async fn body(mut response: reqwest::Response) -> Option<String> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() > MAX_BODY {
            return None;
        }
    }
    String::from_utf8(bytes).ok()
}

/// The first of `services` in an IGD's description: its type and control URL.
fn control_url(description: &str, services: &[&str]) -> Option<(String, String)> {
    description.split("<service>").skip(1).find_map(|block| {
        let block = block.split("</service>").next()?;
        let service = tag(block, "serviceType")?;
        if !services.contains(&service) {
            return None;
        }
        Some((service.to_string(), tag(block, "controlURL")?.to_string()))
    })
}

/// The text of the first `<name>` element, trimmed, with or without a namespace prefix.
pub(super) fn tag<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let open = xml.match_indices('<').map(|(i, _)| i).find(|&i| {
        let rest = &xml[i + 1..];
        let local = rest.split_once(':').filter(|(prefix, _)| !prefix.contains(['>', '/', ' '])).map_or(rest, |(_, after)| after);
        local.strip_prefix(name).is_some_and(|after| after.starts_with('>'))
    })?;
    let start = open + xml[open..].find('>')? + 1;
    let end = start + xml[start..].find("</")?;
    Some(xml[start..end].trim())
}

/// NAT-PMP's external address request; the answer must come from `gateway`.
pub(super) async fn nat_pmp(gateway: SocketAddr, wait: Duration) -> Option<Ipv4Addr> {
    // Version 0, opcode 128, result 0 (success), the epoch, the address.
    let answer = ask(gateway, &[0, 0], wait, |a| a.len() >= 12 && a[..2] == [0, 128]).await?;
    (answer[2..4] == [0, 0]).then(|| Ipv4Addr::new(answer[8], answer[9], answer[10], answer[11]))
}

/// Sends `request` to `gateway` (NAT-PMP's and PCP's port), again every `RESEND`, until an answer
/// from `gateway` that `answers` takes, within `wait`. An IPv6 gateway is asked over IPv6.
pub(super) async fn ask(gateway: SocketAddr, request: &[u8], wait: Duration, answers: impl Fn(&[u8]) -> bool) -> Option<Vec<u8>> {
    let on = Interfaces::here();
    let any = if gateway.is_ipv6() { IpAddr::V6(on.v6()) } else { IpAddr::V4(on.v4()) };
    let socket = UdpSocket::bind((any, 0)).await.ok()?;
    let deadline = tokio::time::Instant::now() + wait;
    let mut buf = [0u8; 1100];
    while tokio::time::Instant::now() < deadline {
        socket.send_to(request, gateway).await.ok()?;
        let resend = (tokio::time::Instant::now() + RESEND).min(deadline);
        while let Ok(received) = tokio::time::timeout_at(resend, socket.recv_from(&mut buf)).await {
            let Ok((n, from)) = received else { continue };
            if from == gateway && answers(&buf[..n]) {
                return Some(buf[..n].to_vec());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wan_service_and_its_control_url_come_out_of_the_description() {
        let description = super::super::stand_ins::description(Some("/ctl/IPConn"), None);
        assert_eq!(control_url(&description, &WAN_SERVICES), Some(("urn:schemas-upnp-org:service:WANIPConnection:1".into(), "/ctl/IPConn".into())));
        assert_eq!(control_url(&description, &FIREWALL_SERVICES), None, "an IGDv1: no pinholes");
        assert_eq!(control_url("<root><service><serviceType>urn:schemas-upnp-org:service:Layer3Forwarding:1</serviceType><controlURL>/l3f</controlURL></service></root>", &WAN_SERVICES), None);
    }

    #[test]
    fn an_igdv2_s_ipv6_firewall_service_comes_out_of_its_description() {
        let description = super::super::stand_ins::description(Some("/ctl/IPConn"), Some("/ctl/IP6FCtl"));
        assert_eq!(control_url(&description, &FIREWALL_SERVICES), Some(("urn:schemas-upnp-org:service:WANIPv6FirewallControl:1".into(), "/ctl/IP6FCtl".into())));
        assert_eq!(control_url(&description, &WAN_SERVICES).map(|s| s.1), Some("/ctl/IPConn".into()));
        let firewall_only = super::super::stand_ins::description(None, Some("/ctl/IP6FCtl"));
        assert_eq!(control_url(&firewall_only, &WAN_SERVICES), None);
    }

    #[test]
    fn tags_are_read_with_or_without_a_prefix() {
        assert_eq!(tag("<s:Body><u:R><NewExternalIPAddress> 203.0.113.7 </NewExternalIPAddress></u:R>", "NewExternalIPAddress"), Some("203.0.113.7"));
        assert_eq!(tag("<m:NewExternalIPAddress>1.2.3.4</m:NewExternalIPAddress>", "NewExternalIPAddress"), Some("1.2.3.4"));
        assert_eq!(tag("<NewExternalIPAddressX>1.2.3.4</NewExternalIPAddressX>", "NewExternalIPAddress"), None);
    }

    #[test]
    fn an_ssdp_answer_gives_its_location() {
        let answer = "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=120\r\nlocation: http://192.168.1.1:5000/rootDesc.xml\r\nST: x\r\n\r\n";
        assert_eq!(location(answer).unwrap().as_str(), "http://192.168.1.1:5000/rootDesc.xml");
        assert!(location("NOTIFY * HTTP/1.1\r\nLOCATION: http://192.168.1.1/\r\n\r\n").is_none(), "only an answer to the search");
    }
}
