//! Local stand-ins for what the Reach module talks to (spec, "Testing Decisions", seam 2), on
//! loopback: a STUN responder, a UPnP IGD (its SSDP answer, description and SOAP control) and a
//! NAT-PMP gateway, and the fake router of the Mapped path (#31), which speaks UPnP IGD, NAT-PMP
//! and PCP's mapping requests as told, and the IPv6 path's pinholes (#32): IGDv2's IPv6 firewall
//! service and PCP over IPv6 (on `[::1]`), and the Punched path's local Nostr relay (#33). Each runs
//! until the test's runtime ends, and the relay until it is stopped.
use super::stun::{BINDING_REQUEST, BINDING_SUCCESS, MAGIC, XOR_MAPPED_ADDRESS};
use axum::Router;
use axum::routing::{get, post};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4};
use std::sync::{Arc, Mutex};
use tokio::net::UdpSocket;

async fn udp() -> (Arc<UdpSocket>, SocketAddr) {
    udp_on(IpAddr::V4(Ipv4Addr::LOCALHOST)).await
}

async fn udp_on(ip: IpAddr) -> (Arc<UdpSocket>, SocketAddr) {
    let socket = UdpSocket::bind((ip, 0)).await.unwrap();
    let addr = socket.local_addr().unwrap();
    (Arc::new(socket), addr)
}

/// A Binding success to `id` naming `at`, as XOR-MAPPED-ADDRESS.
pub fn stun_answer(id: &[u8; 12], at: SocketAddrV4) -> Vec<u8> {
    let mut a = Vec::with_capacity(32);
    a.extend_from_slice(&BINDING_SUCCESS.to_be_bytes());
    a.extend_from_slice(&12u16.to_be_bytes());
    a.extend_from_slice(&MAGIC.to_be_bytes());
    a.extend_from_slice(id);
    a.extend_from_slice(&XOR_MAPPED_ADDRESS.to_be_bytes());
    a.extend_from_slice(&8u16.to_be_bytes());
    a.extend_from_slice(&[0, 0x01]);
    a.extend_from_slice(&(at.port() ^ (MAGIC >> 16) as u16).to_be_bytes());
    a.extend_from_slice(&(u32::from(*at.ip()) ^ MAGIC).to_be_bytes());
    a
}

/// A STUN server that says every request came from `seen`: a Broadcaster behind a NAT, seen from
/// outside. Its `host:port`, for `Settings::stun`.
pub async fn stun(seen: SocketAddrV4) -> String {
    stun_moving(Arc::new(Mutex::new(Some(seen)))).await
}

/// The same with an address the test changes meanwhile; none: the internet is gone, no answer.
pub async fn stun_moving(seen: Arc<Mutex<Option<SocketAddrV4>>>) -> String {
    let (socket, addr) = udp().await;
    tokio::spawn(async move {
        let mut buf = [0u8; 1500];
        while let Ok((n, from)) = socket.recv_from(&mut buf).await {
            let at = *seen.lock().unwrap();
            if let Some(at) = at
                && n >= 20
                && buf[..2] == BINDING_REQUEST.to_be_bytes()
                && buf[4..8] == MAGIC.to_be_bytes()
            {
                let id: [u8; 12] = buf[8..20].try_into().unwrap();
                let _ = socket.send_to(&stun_answer(&id, at), from).await;
            }
        }
    });
    addr.to_string()
}

/// An address where something listens and never answers: a silent server or router. Keep the
/// socket while the test runs.
pub async fn silent() -> (Arc<UdpSocket>, SocketAddr) {
    udp().await
}

/// An IGD's description: a WAN IP connection service controlled at `control`, and an IGDv2's IPv6
/// firewall service at `firewall`, each when named.
pub fn description(control: Option<&str>, firewall: Option<&str>) -> String {
    let wan = control.map(|c| format!(r#"<service><serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType><serviceId>urn:upnp-org:serviceId:WANIPConn1</serviceId><controlURL>{c}</controlURL></service>"#));
    let pinholes = firewall.map(|c| format!(r#"<service><serviceType>urn:schemas-upnp-org:service:WANIPv6FirewallControl:1</serviceType><serviceId>urn:upnp-org:serviceId:WANIPv6Firewall1</serviceId><controlURL>{c}</controlURL></service>"#));
    let version = if firewall.is_some() { 2 } else { 1 };
    format!(
        r#"<?xml version="1.0"?>
<root xmlns="urn:schemas-upnp-org:device-1-0"><device><deviceType>urn:schemas-upnp-org:device:InternetGatewayDevice:{version}</deviceType>
<deviceList><device><deviceType>urn:schemas-upnp-org:device:WANDevice:{version}</deviceType><serviceList>
<service><serviceType>urn:schemas-upnp-org:service:WANCommonInterfaceConfig:1</serviceType><controlURL>/ctl/CmnIfCfg</controlURL></service>
</serviceList><deviceList><device><deviceType>urn:schemas-upnp-org:device:WANConnectionDevice:{version}</deviceType><serviceList>
{}{}
</serviceList></device></deviceList></device></deviceList></device></root>"#,
        wan.unwrap_or_default(),
        pinholes.unwrap_or_default()
    )
}

/// What a stand-in router does with a mapping request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grants {
    /// Every mapping, for the lease asked.
    All,
    /// None.
    Refuses,
    /// UPnP: only a permanent lease (lease 0); a finite one is refused with 725.
    PermanentOnly,
    /// TCP only.
    Tcp,
}

impl Grants {
    fn grants(self, udp: bool, lease: u32) -> Result<(), u16> {
        match self {
            Grants::All => Ok(()),
            Grants::Tcp if !udp => Ok(()),
            Grants::PermanentOnly if lease == 0 => Ok(()),
            Grants::PermanentOnly => Err(725),
            Grants::Refuses | Grants::Tcp => Err(718),
        }
    }
}

/// A stand-in router: which protocols it speaks and what each grants. `pcp_on` is the address its
/// PCP mappings name (its WAN address unless set). `pinhole` is IGDv2's IPv6 firewall service and
/// `pcp6` PCP over IPv6, which grant pinholes.
#[derive(Debug, Clone, Copy, Default)]
pub struct Speaks {
    pub upnp: Option<Grants>,
    pub nat_pmp: Option<Grants>,
    pub pcp: Option<Grants>,
    pub pcp_on: Option<Ipv4Addr>,
    pub pinhole: Option<Grants>,
    pub pcp6: Option<Grants>,
}

/// The stand-in router's addresses, for `Settings::ssdp`, `Settings::gateway` and `Settings::pcp6`,
/// and `log`, each request it was asked, in order: `upnp GetExternalIPAddress`, `upnp
/// AddPortMapping TCP 8190 3600`, `upnp DeletePortMapping TCP 8190`, `nat-pmp address`, `nat-pmp
/// map TCP 8190 3600` (lifetime 0: a removal), `pcp map UDP 8189 3600`, `upnp AddPinhole TCP 8190
/// 3600`, `upnp UpdatePinhole TCP 8190 3600`, `upnp DeletePinhole TCP 8190`, `pcp6 map TCP 8190
/// 3600`.
pub struct FakeRouter {
    pub ssdp: SocketAddr,
    pub gateway: SocketAddr,
    pub pcp6: SocketAddr,
    pub log: Arc<Mutex<Vec<String>>>,
    /// What NAT-PMP's and PCP's port answers from: its WAN address and what it speaks.
    now: Arc<Mutex<(Ipv4Addr, Speaks)>>,
    _quiet: Vec<Arc<UdpSocket>>,
}

impl FakeRouter {
    pub fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    /// From now on, over NAT-PMP and PCP (IPv4): another WAN address, or other grants.
    pub fn becomes(&self, wan: Ipv4Addr, speaks: Speaks) {
        *self.now.lock().unwrap() = (wan, speaks);
    }
}

/// A router whose WAN address is `wan`, speaking what `speaks` says; a protocol it doesn't speak
/// is silent (a NAT-PMP-only router answers PCP with NAT-PMP's unsupported version, as RFC 6887
/// says).
pub async fn router(wan: Ipv4Addr, speaks: Speaks) -> FakeRouter {
    let log = Arc::new(Mutex::new(Vec::new()));
    let mut quiet = Vec::new();
    let ssdp = if speaks.upnp.is_some() || speaks.pinhole.is_some() {
        igd_on(wan, speaks.upnp, speaks.pinhole, log.clone()).await
    } else {
        let (socket, addr) = silent().await;
        quiet.push(socket);
        addr
    };
    let (socket, gateway) = udp().await;
    let seen = log.clone();
    let now = Arc::new(Mutex::new((wan, speaks)));
    let current = now.clone();
    tokio::spawn(async move {
        let mut buf = [0u8; 1100];
        while let Ok((n, from)) = socket.recv_from(&mut buf).await {
            let (wan, speaks) = *current.lock().unwrap();
            if let Some(answer) = gateway_answer(&buf[..n], wan, speaks, &seen) {
                let _ = socket.send_to(&answer, from).await;
            }
        }
    });
    let (socket, pcp6) = udp_on(IpAddr::V6(Ipv6Addr::LOCALHOST)).await;
    let seen = log.clone();
    tokio::spawn(async move {
        let mut buf = [0u8; 1100];
        while let Ok((n, from)) = socket.recv_from(&mut buf).await {
            let r = &buf[..n];
            if let Some(grants) = speaks.pcp6
                && r.len() >= 60
                && r[..2] == [2, 1]
            {
                // No NAT66: the pinhole is on the client's own address.
                let client: [u8; 16] = r[8..24].try_into().unwrap();
                let _ = socket.send_to(&pcp_answer(r, grants, client, "pcp6", &seen), from).await;
            }
        }
    });
    FakeRouter { ssdp, gateway, pcp6, log, now, _quiet: quiet }
}

fn transport(udp: bool) -> &'static str {
    if udp { "UDP" } else { "TCP" }
}

/// What NAT-PMP's and PCP's port answers to `request`.
fn gateway_answer(r: &[u8], wan: Ipv4Addr, speaks: Speaks, log: &Mutex<Vec<String>>) -> Option<Vec<u8>> {
    let be16 = |at: usize| u16::from_be_bytes([r[at], r[at + 1]]);
    let be32 = |at: usize| u32::from_be_bytes(r[at..at + 4].try_into().unwrap());
    match r.first()? {
        0 => {
            let grants = speaks.nat_pmp?;
            if r.len() == 2 && r[1] == 0 {
                log.lock().unwrap().push("nat-pmp address".into());
                let mut answer = vec![0, 128, 0, 0, 0, 0, 0, 42];
                answer.extend_from_slice(&wan.octets());
                return Some(answer);
            }
            if r.len() != 12 || !matches!(r[1], 1 | 2) {
                return None;
            }
            let udp = r[1] == 1;
            let (port, lifetime) = (be16(4), be32(8));
            log.lock().unwrap().push(format!("nat-pmp map {} {port} {lifetime}", transport(udp)));
            let result: u16 = if lifetime == 0 || grants.grants(udp, lifetime).is_ok() { 0 } else { 2 };
            let mut answer = vec![0, 128 + r[1]];
            answer.extend_from_slice(&result.to_be_bytes());
            answer.extend_from_slice(&42u32.to_be_bytes());
            answer.extend_from_slice(&port.to_be_bytes());
            answer.extend_from_slice(&if lifetime == 0 { 0 } else { port }.to_be_bytes());
            answer.extend_from_slice(&if result == 0 { lifetime } else { 0 }.to_be_bytes());
            Some(answer)
        }
        2 => {
            let Some(grants) = speaks.pcp else {
                // A NAT-PMP router's answer to a version it doesn't speak: result 1.
                return speaks.nat_pmp.map(|_| vec![0, 128 + r[1], 0, 1, 0, 0, 0, 42]);
            };
            if r.len() < 60 || r[1] != 1 {
                return None;
            }
            Some(pcp_answer(r, grants, speaks.pcp_on.unwrap_or(wan).to_ipv6_mapped().octets(), "pcp", log))
        }
        _ => None,
    }
}

/// PCP's answer to the MAP request `r` (at least 60 bytes), naming the address `on`; logged as
/// `<name> map <transport> <port> <lifetime>`.
fn pcp_answer(r: &[u8], grants: Grants, on: [u8; 16], name: &str, log: &Mutex<Vec<String>>) -> Vec<u8> {
    let udp = r[36] == 17;
    let (port, lifetime) = (u16::from_be_bytes([r[40], r[41]]), u32::from_be_bytes(r[4..8].try_into().unwrap()));
    log.lock().unwrap().push(format!("{name} map {} {port} {lifetime}", transport(udp)));
    let result = if lifetime == 0 || grants.grants(udp, lifetime).is_ok() { 0 } else { 2 };
    let mut answer = vec![2, 0x81, 0, result];
    answer.extend_from_slice(&if result == 0 { lifetime } else { 0 }.to_be_bytes());
    answer.extend_from_slice(&42u32.to_be_bytes());
    answer.extend_from_slice(&[0; 12]);
    answer.extend_from_slice(&r[24..40]);
    answer.extend_from_slice(&port.to_be_bytes());
    answer.extend_from_slice(&port.to_be_bytes());
    answer.extend_from_slice(&on);
    answer
}

/// A UPnP IGD whose WAN address is `wan` and which grants no mapping: it answers M-SEARCH with the
/// `LOCATION` of its description, served with its control URL on loopback HTTP. Its SSDP address,
/// for `Settings::ssdp`; `actions` holds each SOAP action it was asked, in order.
pub struct Igd {
    pub ssdp: SocketAddr,
    pub actions: Arc<Mutex<Vec<String>>>,
}

pub async fn igd(wan: Ipv4Addr) -> Igd {
    let actions = Arc::new(Mutex::new(Vec::new()));
    Igd { ssdp: igd_on(wan, Some(Grants::Refuses), None, actions.clone()).await, actions }
}

/// The IGD's SSDP address: its WAN IP connection service granting `upnp`'s mappings, its IPv6
/// firewall service `pinhole`'s pinholes, each when set. Each action goes to `log` as `upnp
/// <action> <args>`.
async fn igd_on(wan: Ipv4Addr, upnp: Option<Grants>, pinhole: Option<Grants>, log: Arc<Mutex<Vec<String>>>) -> SocketAddr {
    let page = description(upnp.map(|_| "/ctl/IPConn"), pinhole.map(|_| "/ctl/IP6FCtl"));
    let grants = upnp.unwrap_or(Grants::Refuses);
    // Each pinhole granted, by its UniqueID (its index): its transport and port.
    let pinholes: Arc<Mutex<Vec<(&'static str, String)>>> = Arc::default();
    let firewall_log = log.clone();
    let firewall = post(move |headers: axum::http::HeaderMap, body: String| async move {
        let action = soap_action(&headers);
        let arg = |name| super::router::tag(&body, name).unwrap_or_default().to_string();
        let grants = pinhole.unwrap_or(Grants::Refuses);
        let hole = |id: String| id.parse::<usize>().ok().and_then(|i| pinholes.lock().unwrap().get(i).cloned()).unwrap_or(("?", String::new()));
        match action.as_str() {
            "AddPinhole" => {
                let (udp, port, lease) = (arg("Protocol") == "17", arg("InternalPort"), arg("LeaseTime"));
                firewall_log.lock().unwrap().push(format!("upnp {action} {} {port} {lease}", transport(udp)));
                match grants.grants(udp, lease.parse().unwrap_or(0)) {
                    Ok(()) => {
                        let mut held = pinholes.lock().unwrap();
                        held.push((transport(udp), port));
                        soap_ok(format!(r#"<u:AddPinholeResponse xmlns:u="urn:schemas-upnp-org:service:WANIPv6FirewallControl:1"><UniqueID>{}</UniqueID></u:AddPinholeResponse>"#, held.len() - 1))
                    }
                    Err(_) => soap_fault(606),
                }
            }
            "UpdatePinhole" => {
                let (t, port) = hole(arg("UniqueID"));
                firewall_log.lock().unwrap().push(format!("upnp {action} {t} {port} {}", arg("NewLeaseTime")));
                soap_ok(r#"<u:UpdatePinholeResponse xmlns:u="urn:schemas-upnp-org:service:WANIPv6FirewallControl:1"/>"#.into())
            }
            "DeletePinhole" => {
                let (t, port) = hole(arg("UniqueID"));
                firewall_log.lock().unwrap().push(format!("upnp {action} {t} {port}"));
                soap_ok(r#"<u:DeletePinholeResponse xmlns:u="urn:schemas-upnp-org:service:WANIPv6FirewallControl:1"/>"#.into())
            }
            _ => {
                firewall_log.lock().unwrap().push(format!("upnp {action}"));
                soap_fault(401)
            }
        }
    });
    let app = Router::new().route("/rootDesc.xml", get(move || async move { page })).route("/ctl/IP6FCtl", firewall).route(
        "/ctl/IPConn",
        post(move |headers: axum::http::HeaderMap, body: String| async move {
            let action = soap_action(&headers);
            let arg = |name| super::router::tag(&body, name).unwrap_or_default().to_string();
            let (fault, ok) = (soap_fault, soap_ok);
            match action.as_str() {
                "GetExternalIPAddress" => {
                    log.lock().unwrap().push(format!("upnp {action}"));
                    ok(format!(r#"<u:GetExternalIPAddressResponse xmlns:u="urn:schemas-upnp-org:service:WANIPConnection:1"><NewExternalIPAddress>{wan}</NewExternalIPAddress></u:GetExternalIPAddressResponse>"#))
                }
                "AddPortMapping" => {
                    let (protocol, port, lease) = (arg("NewProtocol"), arg("NewExternalPort"), arg("NewLeaseDuration"));
                    log.lock().unwrap().push(format!("upnp {action} {protocol} {port} {lease}"));
                    match grants.grants(protocol == "UDP", lease.parse().unwrap_or(0)) {
                        Ok(()) => ok(r#"<u:AddPortMappingResponse xmlns:u="urn:schemas-upnp-org:service:WANIPConnection:1"/>"#.into()),
                        Err(code) => fault(code),
                    }
                }
                "DeletePortMapping" => {
                    log.lock().unwrap().push(format!("upnp {action} {} {}", arg("NewProtocol"), arg("NewExternalPort")));
                    ok(r#"<u:DeletePortMappingResponse xmlns:u="urn:schemas-upnp-org:service:WANIPConnection:1"/>"#.into())
                }
                _ => {
                    log.lock().unwrap().push(format!("upnp {action}"));
                    fault(401)
                }
            }
        }),
    );
    let http = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let location = format!("http://{}/rootDesc.xml", http.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(http, app).await;
    });
    let (socket, ssdp) = udp().await;
    tokio::spawn(async move {
        let mut buf = [0u8; 2048];
        while let Ok((n, from)) = socket.recv_from(&mut buf).await {
            if String::from_utf8_lossy(&buf[..n]).starts_with("M-SEARCH * HTTP/1.1") {
                let answer = format!("HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=120\r\nST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\nUSN: uuid:stand-in::urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\nEXT:\r\nLOCATION: {location}\r\n\r\n");
                let _ = socket.send_to(answer.as_bytes(), from).await;
            }
        }
    });
    ssdp
}

fn soap_action(headers: &axum::http::HeaderMap) -> String {
    let soap = headers.get("soapaction").and_then(|v| v.to_str().ok()).unwrap_or_default().trim_matches('"');
    soap.rsplit('#').next().unwrap_or_default().to_string()
}

fn soap_fault(code: u16) -> (axum::http::StatusCode, String) {
    let body = format!(r#"<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><s:Fault><faultcode>s:Client</faultcode><faultstring>UPnPError</faultstring><detail><UPnPError xmlns="urn:schemas-upnp-org:control-1-0"><errorCode>{code}</errorCode></UPnPError></detail></s:Fault></s:Body></s:Envelope>"#);
    (axum::http::StatusCode::INTERNAL_SERVER_ERROR, body)
}

fn soap_ok(inner: String) -> (axum::http::StatusCode, String) {
    (axum::http::StatusCode::OK, format!(r#"<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body>{inner}</s:Body></s:Envelope>"#))
}

/// A NAT-PMP gateway whose external address is `wan` and which grants no mapping. Its address,
/// for `Settings::gateway`.
pub async fn nat_pmp(wan: Ipv4Addr) -> SocketAddr {
    let fake = router(wan, Speaks { nat_pmp: Some(Grants::Refuses), ..Speaks::default() }).await;
    // The silent SSDP socket goes with the stand-in; the gateway's task holds its own.
    fake.gateway
}

/// A local Nostr relay (NIP-01 over WebSocket on loopback): it takes REQ, CLOSE and EVENT, checks
/// each event's id and signature as public relays do, passes it to the subscriptions it matches
/// (`kinds` and single-letter tags) and keeps nothing, as for ephemeral events. It records every
/// event it saw, as it saw it, and `stop` takes it down for good, its connections too.
pub struct FakeRelay {
    pub url: String,
    seen: Arc<Mutex<Vec<String>>>,
    stop: tokio::sync::watch::Sender<bool>,
}

impl FakeRelay {
    /// Every event it was sent, as JSON text.
    pub fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }

    pub fn stop(&self) {
        self.stop.send_replace(true);
    }
}

pub async fn relay() -> FakeRelay {
    use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
    use futures_util::SinkExt;
    use serde_json::{Value, json};
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let url = format!("ws://{}/", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let (passed, _) = tokio::sync::broadcast::channel::<Value>(256);
    let matches = |filter: &Value, event: &Value| {
        let Some(filter) = filter.as_object() else { return false };
        filter.iter().all(|(name, wanted)| match name.as_str() {
            "kinds" => wanted.as_array().is_some_and(|k| k.contains(&event["kind"])),
            "limit" | "since" => true,
            tag if tag.len() == 2 && tag.starts_with('#') => {
                let tags = event["tags"].as_array().cloned().unwrap_or_default();
                tags.iter().any(|t| t[0] == tag[1..] && wanted.as_array().is_some_and(|w| w.contains(&t[1])))
            }
            _ => false,
        })
    };
    async fn session(mut ws: WebSocket, seen: Arc<Mutex<Vec<String>>>, passed: tokio::sync::broadcast::Sender<Value>, mut stopped: tokio::sync::watch::Receiver<bool>, matches: impl Fn(&Value, &Value) -> bool) {
        let mut subs: Vec<(String, Value)> = Vec::new();
        let mut events = passed.subscribe();
        loop {
            let mut stop = false;
            let out = tokio::select! {
                _ = stopped.wait_for(|s| *s) => {
                    stop = true;
                    vec![]
                }
                event = events.recv() => {
                    let Ok(event) = event else { continue };
                    subs.iter().filter(|(_, f)| matches(f, &event)).map(|(sub, _)| json!(["EVENT", sub, event])).collect::<Vec<_>>()
                }
                message = ws.recv() => {
                    let Some(Ok(Message::Text(text))) = message else {
                        if matches!(message, Some(Ok(_))) { continue } else { return }
                    };
                    let Ok(Value::Array(m)) = serde_json::from_str::<Value>(&text) else { continue };
                    match m.first().and_then(Value::as_str) {
                        Some("REQ") => {
                            let sub = m[1].as_str().unwrap_or_default().to_string();
                            subs.retain(|(s, _)| *s != sub);
                            subs.push((sub.clone(), m.get(2).cloned().unwrap_or(Value::Null)));
                            vec![json!(["EOSE", sub])]
                        }
                        Some("CLOSE") => {
                            subs.retain(|(s, _)| m[1] != s.as_str());
                            vec![]
                        }
                        Some("EVENT") => {
                            let event = m.get(1).cloned().unwrap_or(Value::Null);
                            let ok = super::punched::verify(&event);
                            if ok {
                                seen.lock().unwrap().push(event.to_string());
                                let _ = passed.send(event.clone());
                            }
                            vec![json!(["OK", event["id"], ok, if ok { "" } else { "invalid: bad signature" }])]
                        }
                        _ => vec![],
                    }
                }
            };
            if stop {
                let _ = ws.close().await;
                return;
            }
            for m in out {
                if ws.send(Message::Text(m.to_string().into())).await.is_err() {
                    return;
                }
            }
        }
    }
    let state = (seen.clone(), passed, stopped.clone());
    let app = Router::new().route(
        "/",
        get(move |upgrade: WebSocketUpgrade| {
            let (seen, passed, stopped) = state.clone();
            async move { upgrade.on_upgrade(move |ws| session(ws, seen, passed, stopped, matches)) }
        }),
    );
    let mut down = stopped;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).with_graceful_shutdown(async move {
            let _ = down.wait_for(|s| *s).await;
        }).await;
    });
    FakeRelay { url, seen, stop }
}
