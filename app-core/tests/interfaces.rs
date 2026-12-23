//! Where the App's sockets open with SCREEN_SHARE_DIRECT_LOOPBACK unset, as on a Broadcaster's PC
//! (issue #90). The crate's unit tests are always on loopback (`Interfaces::here`), so they would all
//! pass with a `start` that bound loopback alone, and no Viewer outside the PC could connect. Here the
//! crate is built as the App links it.
use screen_share_core::interfaces::Interfaces;

#[test]
fn without_the_variable_this_process_is_on_every_interface() {
    assert_eq!(Interfaces::here(), Interfaces::Every, "is SCREEN_SHARE_DIRECT_LOOPBACK set in this shell?");
}

/// The four sockets, IPv4 and IPv6, as the kernel lists them. On Linux only: on Windows opening them
/// would raise the Firewall prompt the variable is for.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_started_listener_and_media_hub_are_on_every_interface() {
    use screen_share_core::media::{Ingest, Media, Settings};
    use screen_share_core::network::Network;
    use screen_share_core::room::Room;
    use tokio::sync::mpsc;

    let (_events, from_session) = mpsc::unbounded_channel();
    let (commands, _heard) = mpsc::unbounded_channel();
    let network = Network::start(0, Room::start(from_session, commands.clone())).await.unwrap();
    let settings = Settings { port: 0, ..Settings::new(Vec::new(), false, Vec::new) };
    let media = Media::start(settings, Ingest::bind().unwrap(), None, commands).unwrap();
    for (table, port) in [("tcp", network.port()), ("tcp6", network.port()), ("udp", media.port()), ("udp6", media.port())] {
        // The second column is the local address and port in hexadecimal: all zeros is every interface.
        let sockets = std::fs::read_to_string(format!("/proc/net/{table}")).unwrap();
        let at_port = format!(":{port:04X}");
        let on: Vec<&str> = sockets.lines().filter_map(|line| line.split_whitespace().nth(1)?.strip_suffix(at_port.as_str())).collect();
        assert!(on.iter().any(|address| address.bytes().all(|digit| digit == b'0')), "{table} port {port}: {on:?}");
    }
}
