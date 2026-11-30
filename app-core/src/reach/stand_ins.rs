//! Local stand-ins for what the Reach module talks to (spec, "Testing Decisions", seam 2), on
//! loopback: a STUN responder, a UPnP IGD (its SSDP answer, description and SOAP control) and a
//! NAT-PMP gateway, and the fake router of the Mapped path (#31), which speaks UPnP IGD, NAT-PMP
//! and PCP's mapping requests as told. Each runs until the test's runtime ends.
use super::stun::{BINDING_REQUEST, BINDING_SUCCESS, MAGIC, XOR_MAPPED_ADDRESS};
use axum::Router;
use axum::routing::{get, post};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::{Arc, Mutex};
use tokio::net::UdpSocket;

async fn udp() -> (Arc<UdpSocket>, SocketAddr) {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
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
    let (socket, addr) = udp().await;
    tokio::spawn(async move {
        let mut buf = [0u8; 1500];
        while let Ok((n, from)) = socket.recv_from(&mut buf).await {
            if n >= 20 && buf[..2] == BINDING_REQUEST.to_be_bytes() && buf[4..8] == MAGIC.to_be_bytes() {
                let id: [u8; 12] = buf[8..20].try_into().unwrap();
                let _ = socket.send_to(&stun_answer(&id, seen), from).await;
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

/// An IGD's description with one WAN IP connection service controlled at `control`.
pub fn description(control: &str) -> String {
    format!(
        r#"<?xml version="1.0"?>
<root xmlns="urn:schemas-upnp-org:device-1-0"><device><deviceType>urn:schemas-upnp-org:device:InternetGatewayDevice:1</deviceType>
<deviceList><device><deviceType>urn:schemas-upnp-org:device:WANDevice:1</deviceType><serviceList>
<service><serviceType>urn:schemas-upnp-org:service:WANCommonInterfaceConfig:1</serviceType><controlURL>/ctl/CmnIfCfg</controlURL></service>
</serviceList><deviceList><device><deviceType>urn:schemas-upnp-org:device:WANConnectionDevice:1</deviceType><serviceList>
<service><serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType><serviceId>urn:upnp-org:serviceId:WANIPConn1</serviceId><controlURL>{control}</controlURL></service>
</serviceList></device></deviceList></device></deviceList></device></root>"#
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
/// PCP mappings name (its WAN address unless set).
#[derive(Debug, Clone, Copy)]
pub struct Speaks {
    pub upnp: Option<Grants>,
    pub nat_pmp: Option<Grants>,
    pub pcp: Option<Grants>,
    pub pcp_on: Option<Ipv4Addr>,
}

/// The stand-in router's addresses, for `Settings::ssdp` and `Settings::gateway`, and `log`, each
/// request it was asked, in order: `upnp GetExternalIPAddress`, `upnp AddPortMapping TCP 8190 3600`,
/// `upnp DeletePortMapping TCP 8190`, `nat-pmp address`, `nat-pmp map TCP 8190 3600` (lifetime
/// 0: a removal), `pcp map UDP 8189 3600`.
pub struct FakeRouter {
    pub ssdp: SocketAddr,
    pub gateway: SocketAddr,
    pub log: Arc<Mutex<Vec<String>>>,
    _quiet: Vec<Arc<UdpSocket>>,
}

impl FakeRouter {
    pub fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

/// A router whose WAN address is `wan`, speaking what `speaks` says; a protocol it doesn't speak
/// is silent (a NAT-PMP-only router answers PCP with NAT-PMP's unsupported version, as RFC 6887
/// says).
pub async fn router(wan: Ipv4Addr, speaks: Speaks) -> FakeRouter {
    let log = Arc::new(Mutex::new(Vec::new()));
    let mut quiet = Vec::new();
    let ssdp = match speaks.upnp {
        Some(grants) => igd_on(wan, grants, log.clone()).await,
        None => {
            let (socket, addr) = silent().await;
            quiet.push(socket);
            addr
        }
    };
    let (socket, gateway) = udp().await;
    let seen = log.clone();
    tokio::spawn(async move {
        let mut buf = [0u8; 1100];
        while let Ok((n, from)) = socket.recv_from(&mut buf).await {
            if let Some(answer) = gateway_answer(&buf[..n], wan, speaks, &seen) {
                let _ = socket.send_to(&answer, from).await;
            }
        }
    });
    FakeRouter { ssdp, gateway, log, _quiet: quiet }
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
            let udp = r[36] == 17;
            let (port, lifetime) = (be16(40), be32(4));
            log.lock().unwrap().push(format!("pcp map {} {port} {lifetime}", transport(udp)));
            let result = if lifetime == 0 || grants.grants(udp, lifetime).is_ok() { 0 } else { 2 };
            let mut answer = vec![2, 0x81, 0, result];
            answer.extend_from_slice(&if result == 0 { lifetime } else { 0 }.to_be_bytes());
            answer.extend_from_slice(&42u32.to_be_bytes());
            answer.extend_from_slice(&[0; 12]);
            answer.extend_from_slice(&r[24..40]);
            answer.extend_from_slice(&port.to_be_bytes());
            answer.extend_from_slice(&port.to_be_bytes());
            answer.extend_from_slice(&speaks.pcp_on.unwrap_or(wan).to_ipv6_mapped().octets());
            Some(answer)
        }
        _ => None,
    }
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
    Igd { ssdp: igd_on(wan, Grants::Refuses, actions.clone()).await, actions }
}

/// The IGD's SSDP address; each action goes to `log` as `upnp <action> <args>`.
async fn igd_on(wan: Ipv4Addr, grants: Grants, log: Arc<Mutex<Vec<String>>>) -> SocketAddr {
    let app = Router::new().route("/rootDesc.xml", get(|| async { description("/ctl/IPConn") })).route(
        "/ctl/IPConn",
        post(move |headers: axum::http::HeaderMap, body: String| async move {
            let soap = headers.get("soapaction").and_then(|v| v.to_str().ok()).unwrap_or_default().trim_matches('"').to_string();
            let action = soap.rsplit('#').next().unwrap_or_default().to_string();
            let arg = |name| super::router::tag(&body, name).unwrap_or_default().to_string();
            let fault = |code: u16| {
                let body = format!(r#"<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><s:Fault><faultcode>s:Client</faultcode><faultstring>UPnPError</faultstring><detail><UPnPError xmlns="urn:schemas-upnp-org:control-1-0"><errorCode>{code}</errorCode></UPnPError></detail></s:Fault></s:Body></s:Envelope>"#);
                (axum::http::StatusCode::INTERNAL_SERVER_ERROR, body)
            };
            let ok = |inner: String| (axum::http::StatusCode::OK, format!(r#"<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body>{inner}</s:Body></s:Envelope>"#));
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

/// A NAT-PMP gateway whose external address is `wan` and which grants no mapping. Its address,
/// for `Settings::gateway`.
pub async fn nat_pmp(wan: Ipv4Addr) -> SocketAddr {
    let fake = router(wan, Speaks { upnp: None, nat_pmp: Some(Grants::Refuses), pcp: None, pcp_on: None }).await;
    // The silent SSDP socket goes with the stand-in; the gateway's task holds its own.
    fake.gateway
}
