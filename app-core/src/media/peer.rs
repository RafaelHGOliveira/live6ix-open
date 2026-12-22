//! One Viewer's `Rtc` in the hub: the media it is sent, and, on the Punched path, the data channel
//! (`channel::Link`) in the same peer.
use super::keyframe::Asks;
use super::rtp::{Packet, carries_parameter_sets};
use super::{CONNECT_WAIT, Sockets, sdp};
use crate::channel::Link;
use crate::network::{Out, Room};
use crate::protocol::Codec;
use std::net::SocketAddr;
use std::time::Instant;
use str0m::format::Codec as Format;
use str0m::media::{MediaKind, Mid, Pt};
use str0m::rtp::{RtpWrite, SeqNo, Ssrc};
use str0m::{Event, IceConnectionState, Output, Rtc};
use tokio::sync::mpsc;

/// RTP timestamps that go on from where the last ones left off. FFmpeg's start at a random value
/// each run, so a Viewer that stays through a Restart (the Punched path's, whose one peer outlives
/// it) would see its media clock jump. After `reset`, the next packet continues the timeline by the
/// wall clock that passed.
pub struct Rebase {
    hz: u64,
    delta: u32,
    last: Option<(u32, Instant)>,
    fresh: bool,
}

impl Rebase {
    pub fn new(hz: u32) -> Rebase {
        Rebase { hz: u64::from(hz), delta: 0, last: None, fresh: true }
    }

    pub fn reset(&mut self) {
        self.fresh = true;
    }

    pub fn map(&mut self, ts: u32, at: Instant) -> u32 {
        if self.fresh {
            self.fresh = false;
            self.delta = match self.last {
                None => 0,
                Some((out, last_at)) => {
                    let ticks = (at.saturating_duration_since(last_at).as_micros() as u64 * self.hz / 1_000_000) as u32;
                    out.wrapping_add(ticks).wrapping_sub(ts)
                }
            };
        }
        let out = ts.wrapping_add(self.delta);
        self.last = Some((out, at));
        out
    }
}

/// What a Viewer's m-line sends with: its stream, its payload types and the counters.
struct Track {
    ssrc: Ssrc,
    /// The payload type of each codec the answer holds.
    pts: Vec<(Format, Pt)>,
    seq: u64,
    rebase: Rebase,
    /// The timestamp of the keyframe that last came through: its later packets that also start one
    /// (an IDR after its SPS) are the same keyframe.
    key_ts: Option<u32>,
}

impl Track {
    fn new(ssrc: Ssrc, pts: Vec<(Format, Pt)>, hz: u32) -> Track {
        Track { ssrc, pts, seq: 1000, rebase: Rebase::new(hz), key_ts: None }
    }

    fn pt(&self, codec: Format) -> Option<Pt> {
        self.pts.iter().find(|(c, _)| *c == codec).map(|(_, pt)| *pt)
    }
}

/// One RTP packet on `track`: its next sequence number, and NACK-able.
fn write(rtc: &mut Rtc, track: &mut Track, pt: Pt, ts: u32, at: Instant, marker: bool, payload: std::sync::Arc<[u8]>) {
    let packet = RtpWrite::new(pt, SeqNo::from(track.seq), ts, at, payload).marker(marker).nackable(true);
    track.seq += 1;
    if let Some(stream) = rtc.direct_api().stream_tx(&track.ssrc) {
        stream.write_rtp(packet);
    }
}

/// What a peer needs from the hub while it runs.
pub struct Ctx<'a> {
    pub room: Option<&'a Room>,
    pub outs: &'a mpsc::UnboundedSender<(u64, Out)>,
    /// Set when a Viewer wants a keyframe (it joined, or sent a PLI or a FIR).
    pub keyframe: &'a mut bool,
}

pub struct Peer {
    pub id: String,
    pub rtc: Rtc,
    born: Instant,
    connected: bool,
    /// Where its last datagram came from: the address its ICE selected, once connected.
    pub remote: Option<SocketAddr>,
    /// The Punched path's data channel; none for a WHEP peer, which only has media.
    pub link: Option<Link>,
    video: Option<Track>,
    audio: Option<Track>,
    /// Whether media may flow to it now (`ready`), as of the last look.
    open: bool,
    /// Video waits for the next keyframe start.
    gated: bool,
    /// Its PLIs and FIRs.
    asks: Asks,
}

impl Peer {
    pub fn new(id: String, rtc: Rtc, link: Option<Link>) -> Peer {
        Peer { id, rtc, born: Instant::now(), connected: false, remote: None, link, video: None, audio: None, open: false, gated: true, asks: Asks::default() }
    }

    pub fn viewer(&self) -> bool {
        self.link.is_some()
    }

    /// The codec on air, or the stream itself, changed: video waits for a keyframe of the new one, which
    /// its requests ask for at once again, and the timelines go on from where they were.
    pub fn restart(&mut self) {
        self.gated = true;
        self.asks = Asks::default();
        for track in self.video.iter_mut().chain(self.audio.iter_mut()) {
            track.rebase.reset();
        }
    }

    /// The ingest dropped packets: video waits for the next keyframe.
    pub fn lagged(&mut self) {
        self.gated = true;
    }

    /// Whether media flows to it: the connection is up and, on the Punched path, its Viewer is in
    /// the room past the Name gate (what the WHEP token proved on the socket).
    fn ready(&self, room: Option<&Room>) -> bool {
        self.connected
            && match &self.link {
                None => true,
                Some(link) => link.joined().is_some_and(|id| room.is_some_and(|room| room.admitted(id))),
            }
    }

    /// Declares the send stream of a newly negotiated m-line: its SSRC, the payload type of each codec.
    fn declare(&mut self, mid: Mid, kind: MediaKind) {
        let Some(media) = self.rtc.media(mid) else { return };
        let remote = media.remote_pts().to_vec();
        let params: Vec<_> = self.rtc.codec_config().params().iter().filter(|p| remote.contains(&p.pt())).cloned().collect();
        let mut pts: Vec<(Format, Pt)> = Vec::new();
        for p in &params {
            let codec = p.spec().codec;
            let wanted = if kind.is_audio() { codec == Format::Opus } else { matches!(codec, Format::H264 | Format::H265 | Format::Av1) };
            if !wanted {
                continue;
            }
            // H.264: the packetization-mode=1 type (what FFmpeg's `rtp` muxer sends), not mode 0.
            let better = codec == Format::H264 && p.spec().format.packetization_mode == Some(1);
            match pts.iter_mut().find(|(c, _)| *c == codec) {
                Some(have) if better => have.1 = p.pt(),
                Some(_) => {}
                None => pts.push((codec, p.pt())),
            }
        }
        // accept_offer already made the send stream the answer's `a=ssrc` lines name.
        let Some(ssrc) = self.rtc.direct_api().stream_tx_by_mid(mid, None).map(|s| s.ssrc()) else { return };
        if kind.is_audio() {
            self.audio = Some(Track::new(ssrc, pts, 48_000));
        } else {
            self.video = Some(Track::new(ssrc, pts, 90_000));
        }
    }

    fn event(&mut self, event: Event, ctx: &mut Ctx) {
        match event {
            Event::MediaAdded(m) => self.declare(m.mid, m.kind),
            Event::Connected => self.connected = true,
            Event::IceConnectionStateChange(IceConnectionState::Disconnected) => self.rtc.disconnect(),
            // Before media flows there is nothing to decode: `look` asks for its first keyframe.
            Event::KeyframeRequest(_) => *ctx.keyframe |= self.open && self.asks.allow(Instant::now()),
            other => {
                if let (Some(link), Some(room)) = (&mut self.link, ctx.room) {
                    link.event(&mut self.rtc, other, self.remote, room, ctx.outs);
                }
            }
        }
    }

    /// What the room sends the Viewer's data channel.
    pub fn out(&mut self, out: Out) {
        if let Some(link) = &mut self.link {
            link.out(&mut self.rtc, out);
        }
    }

    /// Everything the peer has to send now, and its events; when it next needs time.
    pub async fn drive(&mut self, ctx: &mut Ctx<'_>, sockets: &Sockets) -> Instant {
        loop {
            if !self.rtc.is_alive() {
                return Instant::now();
            }
            match self.rtc.poll_output() {
                Ok(Output::Timeout(at)) => break at,
                Ok(Output::Transmit(t)) => sockets.send(t.destination, &t.contents).await,
                Ok(Output::Event(event)) => self.event(event, ctx),
                Err(_) => self.rtc.disconnect(),
            }
        }
    }

    /// Looks at whether media may flow now; when it just may, the video waits for a keyframe and one
    /// is asked for.
    pub fn look(&mut self, ctx: &mut Ctx) {
        if self.open {
            return;
        }
        if self.ready(ctx.room) {
            self.open = true;
            self.gated = true;
            *ctx.keyframe = true;
        }
    }

    /// One of FFmpeg's packets to this Viewer, unchanged but for its SSRC, payload type, sequence
    /// number and timestamp's base.
    ///
    /// `sets`: the stream's parameter sets when its keyframes don't carry them (`sets.rs`): each
    /// keyframe is preceded by them, one packet each, at its own timestamp, as `dump_extra` would
    /// (a Viewer that missed the first would never decode another).
    pub fn forward(&mut self, p: &Packet, codec: Codec, sets: &[Vec<u8>]) {
        if !self.open {
            return;
        }
        if p.video && self.gated {
            if !p.key {
                return;
            }
            self.gated = false;
        }
        let Some(track) = (if p.video { self.video.as_mut() } else { self.audio.as_mut() }) else { return };
        let Some(pt) = track.pt(if p.video { sdp::format(codec) } else { Format::Opus }) else { return };
        let ts = track.rebase.map(p.ts, p.at);
        let first_of_keyframe = p.video && p.key && track.key_ts != Some(ts);
        if p.video && p.key {
            track.key_ts = Some(ts);
        }
        if first_of_keyframe && !sets.is_empty() && !carries_parameter_sets(codec, &p.payload) {
            for set in sets {
                write(&mut self.rtc, track, pt, ts, p.at, false, set.as_slice().into());
            }
        }
        write(&mut self.rtc, track, pt, ts, p.at, p.marker, p.payload.clone());
    }

    /// Whether it should go now: dead, never connected, or the Punched path's own reasons.
    pub fn over(&mut self, now: Instant) -> bool {
        if !self.connected && now.duration_since(self.born) > CONNECT_WAIT && self.link.is_none() {
            self.rtc.disconnect();
        }
        match &mut self.link {
            Some(link) => link.over(&mut self.rtc, now),
            None => !self.rtc.is_alive(),
        }
    }

    /// When `over` next has something to check.
    pub fn deadline(&self) -> Option<Instant> {
        match &self.link {
            Some(link) => link.deadline(),
            None if !self.connected => Some(self.born + CONNECT_WAIT),
            None => None,
        }
    }

    /// Leaves the room, if it was in it.
    pub fn leave(&mut self, room: Option<&Room>) {
        if let (Some(link), Some(room)) = (&mut self.link, room) {
            link.leave(room);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn timestamps_go_on_from_where_they_were_after_a_restart() {
        let t0 = Instant::now();
        let mut r = Rebase::new(90_000);
        assert_eq!(r.map(1_000_000, t0), 1_000_000, "the first run's own timestamps");
        assert_eq!(r.map(1_090_000, t0 + Duration::from_secs(1)), 1_090_000);
        // FFmpeg restarts 4 s later with a timestamp of its own choosing.
        r.reset();
        let first = r.map(5, t0 + Duration::from_secs(5));
        assert_eq!(first, 1_090_000 + 4 * 90_000, "4 s of wall clock after the last one");
        assert_eq!(r.map(5 + 3000, t0 + Duration::from_millis(5033)), first + 3000, "and its frame spacing is kept");
    }

    #[test]
    fn a_restart_across_the_32_bit_wrap_still_continues() {
        let t0 = Instant::now();
        let mut r = Rebase::new(48_000);
        r.map(u32::MAX - 10, t0);
        r.reset();
        assert_eq!(r.map(1_000, t0 + Duration::from_secs(1)), (u32::MAX - 10).wrapping_add(48_000));
    }
}
