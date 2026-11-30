//! Local stand-ins for what the Reach module talks to (spec, "Testing Decisions", seam 2), on
//! loopback: a STUN responder, a UPnP IGD (its SSDP answer, description and SOAP control) and a
//! NAT-PMP gateway. Each runs until the test's runtime ends. The Paths (#31, #32, #33) grow them.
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

/// A UPnP IGD whose WAN address is `wan`: it answers M-SEARCH with the `LOCATION` of its
/// description, served with its control URL on loopback HTTP. Its SSDP address, for
/// `Settings::ssdp`; `actions` holds each SOAP action it was asked, in order.
pub struct Igd {
    pub ssdp: SocketAddr,
    pub actions: Arc<Mutex<Vec<String>>>,
}

pub async fn igd(wan: Ipv4Addr) -> Igd {
    let actions = Arc::new(Mutex::new(Vec::new()));
    let seen = actions.clone();
    let app = Router::new().route("/rootDesc.xml", get(|| async { description("/ctl/IPConn") })).route(
        "/ctl/IPConn",
        post(move |headers: axum::http::HeaderMap| async move {
            let action = headers.get("soapaction").and_then(|v| v.to_str().ok()).unwrap_or_default().trim_matches('"').to_string();
            seen.lock().unwrap().push(action.clone());
            if !action.ends_with("#GetExternalIPAddress") {
                return (axum::http::StatusCode::INTERNAL_SERVER_ERROR, String::new());
            }
            let body = format!(
                r#"<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><u:GetExternalIPAddressResponse xmlns:u="urn:schemas-upnp-org:service:WANIPConnection:1"><NewExternalIPAddress>{wan}</NewExternalIPAddress></u:GetExternalIPAddressResponse></s:Body></s:Envelope>"#
            );
            (axum::http::StatusCode::OK, body)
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
    Igd { ssdp, actions }
}

/// A NAT-PMP gateway whose external address is `wan`. Its address, for `Settings::natpmp`.
pub async fn nat_pmp(wan: Ipv4Addr) -> SocketAddr {
    let (socket, addr) = udp().await;
    tokio::spawn(async move {
        let mut buf = [0u8; 16];
        while let Ok((n, from)) = socket.recv_from(&mut buf).await {
            if n == 2 && buf[..2] == [0, 0] {
                let mut answer = vec![0, 128, 0, 0, 0, 0, 0, 42];
                answer.extend_from_slice(&wan.octets());
                let _ = socket.send_to(&answer, from).await;
            }
        }
    });
    addr
}
