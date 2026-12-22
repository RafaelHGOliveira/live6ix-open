//! The network listener's door: anyone on the internet can open a connection to it, with no link, so
//! how long one may take and how many there are is held here, before any route.
//!
//! `Door` is the `axum::serve` listener. axum gives hyper no timer, so nothing of its own ends a
//! connection that never finishes its request: each accepted socket (`Guest`) carries a `Clock`,
//! which runs while a request, its body or a connection kept alive is waited for, and stops once the
//! connection became a WebSocket (`timed`), whose own `hello` wait and pings take over.
use axum::extract::connect_info::{ConnectInfo, Connected};
use axum::extract::Request;
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::Response;
use axum::serve::{IncomingStream, Listener};
use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Instant, Sleep};

/// How many connections there are now, over IPv4 and IPv6 together, and from each address.
pub(crate) struct Guests {
    total: usize,
    per_ip: usize,
    now: Mutex<(usize, HashMap<IpAddr, usize>)>,
}

impl Guests {
    pub fn new(total: usize, per_ip: usize) -> Arc<Guests> {
        Arc::new(Guests { total, per_ip, now: Mutex::default() })
    }

    /// One more from `ip`, counted until its ticket is dropped; none when there are too many.
    fn enter(self: &Arc<Guests>, ip: IpAddr) -> Option<Ticket> {
        let home = home(ip);
        let mut now = self.now.lock().unwrap();
        let (total, by_ip) = &mut *now;
        let here = by_ip.get(&home).copied().unwrap_or(0);
        if *total >= self.total || here >= self.per_ip {
            return None;
        }
        *total += 1;
        by_ip.insert(home, here + 1);
        Some(Ticket { guests: self.clone(), home })
    }
}

/// What counts as one address: IPv6's /64, which one home (or one stranger) has whole.
fn home(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & !u128::from(u64::MAX))),
    }
}

struct Ticket {
    guests: Arc<Guests>,
    home: IpAddr,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut now = self.guests.now.lock().unwrap();
        let (total, by_ip) = &mut *now;
        *total -= 1;
        if let Some(here) = by_ip.get_mut(&self.home) {
            *here -= 1;
            if *here == 0 {
                by_ip.remove(&self.home);
            }
        }
    }
}

/// Until when a connection may keep the listener waiting; none: as long as it likes.
struct Clock {
    wait: Duration,
    until: Mutex<Option<Instant>>,
}

impl Clock {
    fn restart(&self) {
        *self.until.lock().unwrap() = Some(Instant::now() + self.wait);
    }

    fn stop(&self) {
        *self.until.lock().unwrap() = None;
    }

    /// The peer read some of an answer: it is slow, not gone.
    fn progress(&self) {
        if let Some(until) = &mut *self.until.lock().unwrap() {
            *until = Instant::now() + self.wait;
        }
    }

    fn until(&self) -> Option<Instant> {
        *self.until.lock().unwrap()
    }
}

/// Who is on the other side of a request's connection.
#[derive(Clone)]
pub(crate) struct Peer {
    addr: SocketAddr,
    clock: Arc<Clock>,
}

impl Peer {
    pub fn ip(&self) -> IpAddr {
        self.addr.ip()
    }
}

impl Connected<IncomingStream<'_, Door>> for Peer {
    fn connect_info(stream: IncomingStream<'_, Door>) -> Peer {
        Peer { addr: *stream.remote_addr(), clock: stream.io().clock.clone() }
    }
}

/// The layer over every route that keeps the connection's clock: an answered request gives the next
/// one its own wait, a WebSocket stops it.
pub(crate) async fn timed(ConnectInfo(peer): ConnectInfo<Peer>, request: Request, next: Next) -> Response {
    let response = next.run(request).await;
    if response.status() == StatusCode::SWITCHING_PROTOCOLS {
        peer.clock.stop();
    } else {
        peer.clock.restart();
    }
    response
}

/// The listener: a connection too many is closed at once, unanswered.
pub(crate) struct Door {
    tcp: TcpListener,
    guests: Arc<Guests>,
    wait: Duration,
}

impl Door {
    /// `wait`: for a whole request from the connection's start or the last answer, and for the peer to
    /// read some of an answer.
    pub fn new(tcp: TcpListener, guests: Arc<Guests>, wait: Duration) -> Door {
        Door { tcp, guests, wait }
    }
}

impl Listener for Door {
    type Io = Guest;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Guest, SocketAddr) {
        loop {
            let (tcp, addr) = Listener::accept(&mut self.tcp).await;
            if let Some(ticket) = self.guests.enter(addr.ip()) {
                let until = Instant::now() + self.wait;
                let clock = Arc::new(Clock { wait: self.wait, until: Mutex::new(Some(until)) });
                return (Guest { tcp, clock, sleep: Box::pin(tokio::time::sleep_until(until)), _ticket: ticket }, addr);
            }
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.tcp.local_addr()
    }
}

/// One accepted connection, which fails once its clock ran out.
pub(crate) struct Guest {
    tcp: TcpStream,
    clock: Arc<Clock>,
    sleep: Pin<Box<Sleep>>,
    _ticket: Ticket,
}

impl Guest {
    /// Nothing to do on the socket: pending until its clock runs out, then an error.
    fn overdue<T>(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<T>> {
        let Some(until) = self.clock.until() else { return Poll::Pending };
        if self.sleep.deadline() != until {
            self.sleep.as_mut().reset(until);
        }
        self.sleep.as_mut().poll(cx).map(|()| Err(io::ErrorKind::TimedOut.into()))
    }
}

impl AsyncRead for Guest {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        match Pin::new(&mut self.tcp).poll_read(cx, buf) {
            Poll::Pending => self.overdue(cx),
            ready => ready,
        }
    }
}

impl AsyncWrite for Guest {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        match Pin::new(&mut self.tcp).poll_write(cx, buf) {
            Poll::Pending => self.overdue(cx),
            ready => {
                self.clock.progress();
                ready
            }
        }
    }

    fn poll_write_vectored(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bufs: &[io::IoSlice<'_>]) -> Poll<io::Result<usize>> {
        match Pin::new(&mut self.tcp).poll_write_vectored(cx, bufs) {
            Poll::Pending => self.overdue(cx),
            ready => {
                self.clock.progress();
                ready
            }
        }
    }

    fn is_write_vectored(&self) -> bool {
        self.tcp.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.tcp).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.tcp).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_home_is_one_ipv4_address_or_one_ipv6_64_and_leaves_with_its_last_connection() {
        let guests = Guests::new(3, 2);
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let first = guests.enter(ip("2804:14c:5b80::1")).unwrap();
        let _second = guests.enter(ip("2804:14c:5b80::2")).unwrap();
        assert!(guests.enter(ip("2804:14c:5b80::3")).is_none(), "the same /64 has its two");
        let _other = guests.enter(ip("2804:14c:5b80:1::1")).unwrap();
        assert!(guests.enter(ip("203.0.113.7")).is_none(), "three in all");
        drop(first);
        let last = guests.enter(ip("203.0.113.7")).unwrap();
        drop(last);
        assert_eq!(guests.now.lock().unwrap().1.len(), 2, "an address with none is forgotten");
    }
}
