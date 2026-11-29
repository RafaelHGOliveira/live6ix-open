# How an internet Viewer reaches a stream served from a home PC

Research for [#5](https://github.com/RafaelHGOliveira/live6ix-local/issues/5), feeding the decision in
[#10](https://github.com/RafaelHGOliveira/live6ix-local/issues/10). Read and written on 2026-11-29. Every
ToS, pricing and limits page below was read on that date. Claims marked **(unverified)** could not be
checked against the source that owns them.

Constraints this research was read against (decided in #2 and #3): the Broadcaster is anyone, with no
configuration at all; only public, free, anonymous infrastructure (public STUN, UPnP IGD / NAT-PMP / PCP
on the Broadcaster's own router); no media through anyone; one copy of the stream per Viewer on the
Broadcaster's upload.

## Summary

**What works with zero configuration**

- **A Broadcaster with a public IPv4 on the router and UPnP IGD (or NAT-PMP/PCP) on.** The exe maps one
  TCP port (page and signaling) and MediaMTX's single UDP port, and serves everything itself over plain
  `http://<public-ip>:<port>`. Any Viewer, behind any NAT, connects, because the Viewer opens the flow
  towards an open port. Browsers give such a page `RTCPeerConnection`, `fetch` (WHEP) and muted autoplay
  without HTTPS (section 5).
- **A Broadcaster behind NAT or CGNAT whose NATs map endpoint-independently**, if the page and the
  signaling come from somewhere else (section 3): ICE with public STUN punches through. RFC 4787 and
  RFC 6888 require CGNs to behave this way, but measurements show a minority of fixed CGNs and a large
  share of mobile CGNs do not (section 2).

**What does not work with zero configuration and the #3 rules**

- **An open port on the PC behind CGNAT.** UPnP and NAT-PMP only reach the home router; the CGN would
  need PCP, and no Brazilian ISP was found offering it (section 1.4).
- **The exe serving its own page to a Viewer when the exe is not reachable inbound.** Then the page and
  the rendezvous must live elsewhere: a static host (arguably "hosted by Rafael") plus public signaling
  relays (Nostr, MQTT, WebTorrent trackers) whose operators say "testing, not production" (section 3).
- **Any relay for the media.** Every TURN service found needs a sign-up or API key, and every tunnel
  either needs an account, cannot carry WebRTC's UDP, or forbids video on its terms (section 4).
- **Both sides on restrictive NATs** (symmetric on one side and port-restricted on the other, or symmetric
  on both): no STUN-only path exists; only a relay fixes it.

**Rough share of Brazilian Broadcasters affected** (estimate, not a measurement; no primary source gives
the share of Brazilian subscribers behind CGNAT)

- Mobile (4G/5G, a tethered PC): practically all behind CGNAT; over 90% of cellular ASes worldwide run
  CGNs ([Richter et al., IMC 2016](https://arxiv.org/abs/1605.05606)).
- Fixed: 82% of Brazilian ISPs offer "NAT IPv4" (CGNAT) to customers and 85% offer public IPv4, per company,
  not per subscriber ([Cetic.br, TIC Provedores 2024, F1](https://cetic.br/media/analises/lancamento_pesquisa_tic_provedores_2024.pdf)).
  CGNAT is the common offering at regional ISPs, but how many subscribers get it is unknown. A planning
  range of "a third to a half of fixed Broadcasters behind CGNAT, plus those with UPnP off or double NAT"
  is an inference from these figures, not a number any source states.
- IPv6: about 61% of Brazilian users are IPv6-capable (APNIC, 30-day average), lower at many regional ISPs
  (section 1.3). IPv6 avoids NAT but not the home router's inbound firewall.

## 1. CGNAT, IPv6 and port mapping in Brazil

### 1.1 Fixed broadband

- Cetic.br's TIC Provedores 2024 survey (question F1, "A sua empresa oferece aos clientes acesso por meio
  de"): 85% of providers offer "IPv4 válido", 82% offer "NAT IPv4", 72% offer IPv6 (2024; 2022 was 83/84/64)
  ([launch slides, p. 25](https://cetic.br/media/analises/lancamento_pesquisa_tic_provedores_2024.pdf)).
  The unit is the company, and a provider can offer both (for example public IPv4 only on some plans), so
  this does not give the share of subscribers behind CGNAT.
- NIC.br trains regional ISPs to build CGNAT themselves: its CGNAT course teaches deterministic CGNAT on
  the RFC 6598 shared space `100.64.0.0/10` with Linux iptables/nftables SNAT and MikroTik RouterOS, with
  port ranges per subscriber and logging for the Marco Civil
  ([NIC.br, Semana de Capacitação, CGNAT slides](https://semanacap.bcp.nic.br/files/apresentacao/arquivo/1613/Apresentacao_CGNAT.pdf),
  [support material](https://semanacap.bcp.nic.br/files/apresentacao/arquivo/1614/Material_apoio_CGNAT.pdf)).
  Neither document states the mapping or filtering behavior (EIM/EIF) these setups produce; a GTER 53 talk
  lists "Bulk Port Allocation, EIM/EIF" as a feature to look for in CGNAT equipment
  ([Frediani, GTER 53, 2024-12-10](https://ftp.registro.br/pub/gter/gter53/02-Estado-da-arte-CGNAT.pdf)),
  which says EIM/EIF is a choice, not a given. How the home-grown deterministic CGNATs behave has to be
  measured (ticket #9).
- No Brazil-specific per-subscriber CGNAT measurement was found (searches of NIC.br, Cetic.br, Anatel,
  LACNIC, IMC/PAM papers). LACNIC's 2018 NATmeter reported "massive presence" of NAT in the region without
  isolating CGN ([LACNIC blog, 2018-03-27](https://blog.lacnic.net/en/lacnic-project-detects-massive-presence-of-nat-boxes-in-the-region/))
  **(numbers not read)**.
- Rafael's own fixed line (live6ix spike, 2026-10-08): endpoint-independent mapping (same public port from
  Google, Cloudflare and Nextcloud STUN), no CGNAT (second traceroute hop public), no global IPv6 on the PC
  (`live6ix: docs/superpowers/specs/2026-10-08-direct-mode-design.md`). The friend's-network proof P2 has
  not been filled in yet (`live6ix: docs/proofs/P2.md`), so live6ix has no measurement of any other line.

### 1.2 Mobile (4G/5G)

- Over 90% of cellular ASes deploy CGNs (92.6% and 94.2% depending on the AS list), against 17 to 18% of
  non-cellular eyeball ASes, worldwide, 2016 data
  ([Richter et al., "A Multi-perspective Analysis of Carrier-Grade NAT Deployment", IMC 2016, section 5, table 5](https://arxiv.org/abs/1605.05606)).
  No Brazil-only figure exists in the paper (LACNIC appears only in a figure). A PC tethered to a phone
  should be assumed behind CGNAT.

### 1.3 IPv6

- Brazil: 61.17% IPv6-capable, 58.73% IPv6-preferred, APNIC Labs 30-day average, read 2026-11-29
  ([APNIC Labs, BR](https://stats.labs.apnic.net/ipv6/BR)). NIC.br announced the 60% mark on 2026-10-28
  from the same APNIC metric ([Teletime](https://teletime.com.br/28/10/2026/brasil-ipv6-60/)).
- Per AS on the same page: Claro NXT AS28573 82.7%, Telefonica AS26599 87.2%, AS27699 75.4%, AS18881
  76.3%, TIM AS26615 89.8%, V.tal AS7738 79.5%, Brisanet AS28126 68.5%, Algar AS53006 60.6%, Giga Mais
  Fibra AS28210 54.5%, Alares AS28220 52.1%, and some regional ASes far lower (QNAX AS268581 7.5%)
  ([APNIC Labs, BR, ASN table](https://stats.labs.apnic.net/ipv6/BR)). Large ASes mix fixed and mobile.
- Google's per-country page ([Google IPv6 statistics](https://www.google.com/intl/en/ipv6/statistics.html))
  could not be read as text (the map is JavaScript) **(not read)**.
- Inbound IPv6: RFC 6092 ("Simple Security in IPv6 Gateway CPE", referenced by the CPE requirements
  [RFC 7084](https://www.rfc-editor.org/rfc/rfc7084.html)) describes a stateful filter for unsolicited
  inbound flows, asks for a protocol to open pinholes (REC-48), and requires an easy "transparent mode"
  that forwards all unsolicited flows, which "MAY be the default configuration" (REC-49)
  ([RFC 6092](https://www.rfc-editor.org/rfc/rfc6092.html)). So either default is standards-compliant,
  and the vendor decides. Retail routers ship with the
  IPv6 firewall on (for example ASUS: "Ativado por padrão",
  [ASUS FAQ](https://www.asus.com/pt/support/FAQ/1013638)). No documentation of the default IPv6 inbound
  policy of Vivo, Claro, TIM or regional-ISP ONTs was found **(unverified)**; a public IPv6 address on
  the PC must not be taken as reachable.

### 1.4 UPnP IGD, NAT-PMP, PCP

- Prevalence: in Netalyzr sessions from non-cellular networks, UPnP returned the router's external
  address in about 40% of cases; in 17% of those the address was not public (multiple NAT layers, CGN)
  ([Richter et al., section 4.2](https://arxiv.org/abs/1605.05606)). A 2019 Shodan-based count found UPnP on
  76% of 46,614 detected routers, a biased sample of internet-visible devices
  ([Trend Micro, 2019](https://www.trendmicro.com/en_us/research/19/c/upnp-enabled-connected-devices-in-home-unpatched-known-vulnerabilities.html)).
  No figure for NAT-PMP/PCP on home routers was found. No Brazilian ISP's default UPnP setting for its
  ONTs/routers was found **(unverified)**.
- UPnP IGD and NAT-PMP only configure the home router. Behind CGNAT the router's WAN address is in
  `100.64.0.0/10` ([RFC 6598](https://www.rfc-editor.org/rfc/rfc6598.html)) or another private range, so a
  mapping on it is unreachable from the internet. The exe can detect this: the external address the
  router reports differs from the one STUN reports.
- PCP can open a port on the CGN itself, and RFC 6888 REQ-9 says a CGN "MUST implement a protocol giving
  subscribers explicit control over NAT mappings", preferably PCP
  ([RFC 6888](https://www.rfc-editor.org/rfc/rfc6888.html), [RFC 6887](https://www.rfc-editor.org/rfc/rfc6887.html)).
  Vendors implement it (Juniper since Junos 15.1,
  [Juniper docs](https://www.juniper.net/documentation/us/en/software/junos/interfaces-adaptive-services/topics/topic-map/port-control-protocol.html)),
  but no evidence was found of any ISP, Brazilian or other, exposing PCP to residential subscribers, and
  the NIC.br course setups (iptables, MikroTik) have no PCP server. Treat PCP-through-CGN as absent.

## 2. CGNAT blocks inbound, not necessarily hole punching

- The distinction: CGNAT makes a listening port on the PC unreachable, but ICE (RFC 8445) can still
  connect two NATed peers if their mappings are endpoint-independent: the STUN-learned public address and
  port is then the one the other peer must send to, and simultaneous checks open the filters.
- What standards require: RFC 4787 REQ-1, "A NAT MUST have an Endpoint-Independent Mapping behavior", and
  hairpinning support (REQ-9) ([RFC 4787](https://www.rfc-editor.org/rfc/rfc4787.html)). RFC 6888 REQ-1 makes
  CGNs meet those transport requirements, and REQ-7 recommends endpoint-independent filtering
  ([RFC 6888](https://www.rfc-editor.org/rfc/rfc6888.html)). A CGN that follows the BCP behaves like a
  full-cone NAT for hole punching.
- What is measured: among CGN-positive non-cellular ASes, 11% showed symmetric mapping as their most
  permissive type (fewer than 2% of home-router NATs were symmetric); cellular CGNs were bimodal, about
  40% symmetric and about 20% full cone ([Richter et al., section 6.5, figure 13](https://arxiv.org/abs/1605.05606)).
  2016 data, worldwide, not Brazil.
- Large-scale hole-punching success between two NATed peers (libp2p DCUtR in IPFS, 4.4 million attempts,
  85,000 networks, 167 countries): 70% ± 7.1% conditional success, TCP and QUIC alike
  ([Trautwein et al., IMC 2026, arXiv:2604.12484](https://arxiv.org/abs/2604.12484)); per NAT class,
  port-restricted cone 82.9% and symmetric 39.7%
  ([ProbeLab, 2026-08-03](https://probelab.io/blog/can-libp2p-punch-through-nats/)). The population is
  IPFS nodes, not home browsers.
- WebRTC relay shares in production: 22% of conferences needed a TURN relay (callstats.io customers,
  2015-01 to 2016-02, [webrtcHacks, 2016-04-08](https://webrtchacks.com/usage-stats/)). A figure of 17.7% of
  about 100,000 calls relayed is attributed to Philipp Hancke's analysis
  ([Medium](https://medium.com/@fippo/what-kind-of-turn-server-is-being-used-d67dbfc2ff5d)) **(page
  returned 403, not read)**. These calls include enterprise firewalls; they are not home-to-home numbers
  and say nothing about Brazil.
- Tailscale reports direct connections "well north of 90%" with its own traversal, which adds port
  mapping protocols and techniques beyond ICE
  ([Tailscale blog](https://tailscale.com/blog/nat-traversal-improvements-pt-1)); browsers' ICE does not do
  port prediction, so this is an upper bound, not a WebRTC number.
- What follows for the exe (from RFC 4787 terms, no measurement): MediaMTX listens on one UDP port for all
  sessions (`webrtcLocalUDPAddress: :8189`, [mediamtx.yml](https://github.com/bluenviron/mediamtx/blob/main/mediamtx.yml)),
  so its STUN-learned candidate is valid for every Viewer only if the Broadcaster's NATs (home router and
  CGN) map endpoint-independently. Outcomes by pair:
  - Broadcaster open (public IP with mapped port, or EIF NAT): every Viewer connects, including symmetric
    mobile ones.
  - Both EIM with address- or port-dependent filtering: connects through simultaneous checks.
  - Symmetric on one side, port-restricted on the other, or symmetric on both: fails without a relay.
  - Viewer on the same CGN as the Broadcaster: needs CGN hairpinning (RFC 4787 REQ-9); not measured.
- Safari: without camera/microphone permission WebKit exposes only server-reflexive and TURN candidates,
  not host ones ([WebKit blog, 2017-07-03](https://webkit.org/blog/7763/a-closer-look-into-webrtc/)); Chrome
  replaces host addresses with mDNS names. For a receive-only Viewer behind NAT the srflx candidate is what
  matters, so IPv4 should be unaffected; for an IPv6 path, where the host address is the only address,
  whether the Viewer's IPv6 address reaches the SDP is **unverified** and needs a prototype check.

## 3. Page and signaling when the exe is not reachable inbound

The Viewer needs (a) the page and (b) a place to exchange the WHEP offer and answer. With no inbound
reachability neither can come from the exe.

### 3.1 The page

| Option | Who runs it | Terms and limits (read 2026-11-29) | Fit |
| --- | --- | --- | --- |
| GitHub Pages | GitHub | Soft 100 GB/month bandwidth, 1 GB site; "not intended for or allowed to be used as a free web-hosting service" for a business, e-commerce or commercial SaaS ([GitHub Pages limits](https://docs.github.com/en/pages/getting-started-with-github-pages/github-pages-limits)) | A static page is fine on the terms; but a page Rafael publishes there is arguably "hosted by Rafael" (#1 out of scope) and whoever controls it can swap the page (live6ix Direct design cites RFC 8827 9.1 for the same limit) |
| jsDelivr | jsDelivr (open-source CDN) | HTML is served as `text/plain` with `nosniff` (checked with `curl -I` on an `.html` file, 2026-11-29), so it cannot serve a page, only scripts; terms forbid use "as a general-purpose file or media hosting service" ([jsDelivr terms](https://www.jsdelivr.com/terms/terms-of-use)) | Scripts only; the page itself must come from elsewhere |
| IPFS public gateways | IPFS Foundation and others | "best-effort basis ... not intended to be part of your critical path or production infrastructure" ([IPFS docs](https://docs.ipfs.tech/concepts/public-utilities/)); Cloudflare's IPFS gateway moved to Interplanetary Shipyard ([Cloudflare blog](https://blog.cloudflare.com/cloudflares-public-ipfs-gateways-and-supporting-interplanetary-shipyard/)) | Content-addressed, so the page cannot be swapped silently; someone still pins it |
| The exe | the Broadcaster | Needs inbound reachability (paths A and B in the implications) | Only when reachable |

`trycloudflare.com` and `github.io` are on the Public Suffix List
([PSL](https://publicsuffix.org/list/public_suffix_list.dat), checked 2026-11-29), so each subdomain is its
own site to browsers.

### 3.2 Signaling rendezvous

Trystero is a library that already does this: by default it joins several public Nostr relays (5 in
parallel), or public MQTT brokers (4), or public WebTorrent trackers (3), and encrypts SDP with AES-256-GCM
from a room password before it touches any relay ([Trystero signaling docs](https://github.com/dmotz/trystero/blob/main/docs/signaling.md)).
Its default lists include `broker.emqx.io`, `broker.hivemq.com`, `test.mosquitto.org`,
`tracker.openwebtorrent.com`, `tracker.webtorrent.dev` and about 30 Nostr relays
(Trystero `packages/*/src`, read 2026-11-29). Its troubleshooting page says "roughly 10 to 15%" of
connections need TURN, without a source ([Trystero troubleshooting](https://github.com/dmotz/trystero/blob/main/docs/troubleshooting.md)).

| Option | Who runs it | Terms, limits, what the operator sees | May a product depend on it? |
| --- | --- | --- | --- |
| PeerJS Cloud (`0.peerjs.com`) | PeerJS project | "By default, it connects to the free PeerJS Cloud server. For production, you can host your own." ([PeerServer](https://peerjs.com/peerserver)); no SLA or limits published **(unverified)**; sees peer IDs and SDP in clear | Discouraged by its own docs |
| Public WebTorrent trackers | Individuals, unnamed | Signaling is a WebRTC extension of the tracker protocol ([WebTorrent FAQ](https://github.com/webtorrent/webtorrent/blob/master/docs/faq.md)); no terms found for the common trackers **(unverified)**; sees info-hash and SDP | No terms, no SLA |
| Nostr relays | Many independent operators | Each relay publishes its own limits through [NIP-11](https://github.com/nostr-protocol/nips/blob/master/11.md) (auth, payment, PoW, max sizes); ephemeral kinds 20000-29999 are not stored ([NIP-01](https://github.com/nostr-protocol/nips/blob/master/01.md)); sees event metadata and the (encrypted) payload | Redundant by design; any single relay may refuse or vanish |
| `broker.emqx.io` | EMQ Technologies | "All messages are visible to other users. Do not send sensitive data."; presented for "Prototype, learn, and test" ([EMQX public broker](https://www.emqx.com/en/mqtt/public-mqtt5-broker)) | Positioned as test-only |
| `broker.hivemq.com` | HiveMQ | "not intended for private or production data"; "quick, temporary MQTT testing" ([HiveMQ public broker](https://www.hivemq.com/mqtt/public-mqtt-broker/)) | Test-only by its terms |
| `test.mosquitto.org` | Eclipse Mosquitto | "please do not abuse or rely upon it for anything of importance"; may run experimental code ([test.mosquitto.org](https://test.mosquitto.org/)) | Test-only by its terms |

Every one of these is free, anonymous and needs no sign-up, and none carries media. None promises
anything; most say "testing". Using several in parallel (as Trystero does) is the only mitigation found.
They all see both sides' IP addresses (the WebSocket connection) and timing; with SDP encrypted they do
not see the candidates.

### 3.3 Manual offer/answer (copy and paste, QR)

It needs the page anyway (3.1). MediaMTX's WHEP answer is a full SDP with no trickle (live6ix Direct
design), so one paste each way is enough in principle, but MediaMTX waits only
`webrtcHandshakeTimeout: 10s` after answering ([mediamtx.yml](https://github.com/bluenviron/mediamtx/blob/main/mediamtx.yml)),
so a human relaying the answer back would miss it unless the timeout is raised. Two manual pastes per
Viewer per live is also a step a non-technical Broadcaster would have to do every time.

## 4. Free TURN, relays and tunnels for continuous video

Reference load: at 6 Mbit/s on air, live6ix measured 1.46x on the wire (`live6ix: docs/proofs/R5.md`),
about 8.8 Mbit/s, about 3.9 GB per Viewer-hour.

| Service | Sign-up | Free allowance | Video terms / protocol | Rules from #3 |
| --- | --- | --- | --- | --- |
| Cloudflare Realtime TURN | Account and a server-side TURN key: credentials come from `rtc.live.cloudflare.com/.../generate-ice-servers` with a bearer token, key "on the server side" ([generate credentials](https://developers.cloudflare.com/realtime/turn/generate-credentials/)) | 1,000 GB/month shared with the SFU, then $0.05/GB ([pricing](https://developers.cloudflare.com/realtime/sfu/pricing/)); about 250 Viewer-hours at the reference load | Made for WebRTC; UDP/TCP/TLS on 3478/5349/443 ([TURN docs](https://developers.cloudflare.com/realtime/turn/)) | Breaks: sign-up, media through Cloudflare, and the key needs a server |
| Metered Open Relay | "sign-up for a free account and obtain your API Key"; a shared static secret is still documented ([Open Relay](https://www.metered.ca/tools/openrelay/)) | 20 GB/month, about 5 Viewer-hours | Ports 80/443, UDP/TCP/TLS | Breaks: sign-up (the static secret is a shared account), media through Metered |
| Xirsys | Account | About 500 MB/month on the free tier, from aggregators ([freetier.co](https://freetier.co/directory/products/xirsys)) **(not confirmed on xirsys.com)**; about 8 minutes | TURN | Breaks |
| Twilio NTS | Account, paid | None; TURN $0.40/GB US/EU, $0.80/GB São Paulo ([Twilio pricing](https://www.twilio.com/en-us/stun-turn/pricing)) | TURN | Breaks |
| Cloudflare Quick Tunnel (`trycloudflare.com`) | None: "You do not need a Cloudflare account or domain" | 200 in-flight requests, no SSE, no uptime guarantee, "for testing and development", hostname changes each run ([Quick Tunnels](https://developers.cloudflare.com/cloudflare-one/networks/connectors/cloudflare-tunnel/do-more-with-tunnels/trycloudflare/)) | HTTP proxy: carries the page and WHEP, not WebRTC UDP. Serving video through the CDN on non-Enterprise plans requires paid products such as Stream, and Cloudflare may limit the CDN otherwise ([Cloudflare service-specific terms, CDN](https://www.cloudflare.com/service-specific-terms-application-services/)); WebSocket support not stated **(unverified)** | Page and signaling only: respects no sign-up and no media through anyone, but contradicts Cloudflare's "testing and development" intent; Cloudflare sees the page and SDP |
| Cloudflare Tunnel (named) | Account and a domain on Cloudflare | Free | Same CDN video clause | Breaks: sign-up |
| Tailscale Funnel | A tailnet (Tailscale login) with the `funnel` node attribute | "non-configurable bandwidth limits" (not published); ports 443, 8443, 10000; TLS over TCP only, through Funnel relay servers ([Funnel docs](https://tailscale.com/kb/1223/funnel)) | No UDP, so no WebRTC media; media over it would mean HLS/WebSocket through Tailscale | Breaks: sign-up |
| ngrok free | Account (domain "tied to your account") | 1 GB/month out, 20,000 HTTP requests/month, interstitial warning page on browser HTML ([ngrok free limits](https://ngrok.com/docs/pricing-limits/free-plan-limits/)); about 15 Viewer-minutes | HTTP/TCP | Breaks: sign-up |

- **TURN embedded in the exe adds nothing.** If the exe is reachable, MediaMTX already is; if it is not,
  the embedded TURN is not either. For Viewers on networks that block UDP, MediaMTX's own ICE-TCP
  listener (`webrtcLocalTCPAddress`, off by default, [mediamtx.yml](https://github.com/bluenviron/mediamtx/blob/main/mediamtx.yml))
  covers the same case on a mapped TCP port.
- **A minimal self-hosted relay** is coturn or eturnal on a VPS the Broadcaster rents (both named in
  [Trystero troubleshooting](https://github.com/dmotz/trystero/blob/main/docs/troubleshooting.md)); it is
  configuration, so an advanced opt-in at most (#10).
- Public STUN: `stun.cloudflare.com:3478` is documented by Cloudflare next to its TURN service
  ([TURN docs](https://developers.cloudflare.com/realtime/turn/)); Google's `stun.l.google.com:19302` has no
  published terms **(unverified)**. The STUN server sees both sides' public IPs, not the media.

## 5. Browsers and secure contexts

- **Plain `http://<public-ip>:<port>` or `http://<lan-ip>`:** `RTCPeerConnection`, `fetch` and WebSocket
  are not on MDN's list of features restricted to secure contexts; `getUserMedia` is, and the Viewer does
  not need it ([MDN, features restricted to secure contexts](https://developer.mozilla.org/en-US/docs/Web/Security/Secure_Contexts/features_restricted_to_secure_contexts)).
  WebKit states `RTCPeerConnection` is available and only capture needs HTTPS
  ([WebKit blog](https://webkit.org/blog/7763/a-closer-look-into-webrtc/)). Chrome: "Muted autoplay is
  always allowed"; sound needs a user interaction or engagement, with no HTTPS condition
  ([Chrome autoplay policy](https://developer.chrome.com/blog/autoplay)). So a WHEP Viewer page over plain
  HTTP works in Chrome, Edge, Firefox and Safari, with muted autoplay and a tap for sound. Not on that
  list but worth knowing: Service Workers (no installable PWA, no offline cache) and WebCodecs need HTTPS.
  Desktop and mobile Safari were not tested here **(prototype check)**.
- **HTTPS page, `http://` or `ws://` to the PC:** blocked as mixed content
  ([W3C Mixed Content](https://www.w3.org/TR/mixed-content/)) when the target is a public IP. Chrome's
  Local Network Access (prompt launched in Chrome 142, [Chrome blog](https://developer.chrome.com/blog/local-network-access)) exempts only requests to local or loopback targets: `fetch` with
  `targetAddressSpace: 'local'`, or `ws://` to a private or loopback IP literal, `localhost` or `.local`,
  after a permission prompt, and only from a secure top-level page ("permissions are denied automatically
  in insecure (`http://`) top-level contexts")
  ([Chrome LNA guide](https://developer.chrome.com/docs/modern-web-guidance/guides/security/local-network-access)).
  So an HTTPS page on GitHub Pages can reach a LAN Broadcaster after a prompt in Chrome, but cannot reach
  `http://<public-ip>` at all. WebRTC media is not subject to mixed content; only the signaling channel is.
- **Valid HTTPS without a project domain:**
  - Let's Encrypt issues IP-address certificates since general availability on 2026-01-15, only with the
    6-day "shortlived" profile ([Let's Encrypt, 2026-01-15](https://letsencrypt.org/2026/01/15/6day-and-ip-general-availability.html)).
    Validation needs the IP reachable (HTTP-01 on port 80 or TLS-ALPN-01 on 443), so it works only for a
    reachable Broadcaster, and the router must map 80 or 443. The rate limit treats an IPv4 address (or an
    IPv6 /64) as the registered domain, 50 certificates per week ([rate limits](https://letsencrypt.org/docs/rate-limits/)).
  - `sslip.io` and `nip.io` are not on the Public Suffix List (checked 2026-11-29,
    [PSL](https://publicsuffix.org/list/public_suffix_list.dat)), so Let's Encrypt counts all their users
    under one registered domain: 50 certificates per week shared by everyone
    ([rate limits](https://letsencrypt.org/docs/rate-limits/)). Not usable for a product.
  - Self-signed: a full-page warning a non-technical Viewer has to click through; mobile browsers make
    it harder. Not a no-config path for Viewers.
  - A quick tunnel gives a valid `*.trycloudflare.com` certificate (section 4), with the caveats there.

## 6. What live6ix already measured (Rafael's line only)

- NAT endpoint-independent, no CGNAT, no global IPv6, about 250 Mbit/s upload on one connection; about 12
  Viewers at 10 Mbit/s inside 70% of one connection; each Direct Viewer about bitrate x 1.46 on the wire
  (`live6ix: docs/superpowers/specs/2026-10-08-direct-mode-design.md`, `docs/proofs/R5.md`).
- Direct mode has STUN only and no relay; a failing Viewer is named on the Host page and the Broadcaster
  falls back to Server mode (`live6ix: docs/adr/0006-direct-mode-has-no-relay-fallback.md`). live6ix-local
  has no Server mode to fall back to.
- The friend's-network proof (P2) is still an empty checklist, so no NAT other than Rafael's has been
  observed by the project.

## Implications for ticket #10

Candidate paths for a no-config Broadcaster. Not a recommendation; the order is not a ranking.

**A. Port mapping on a public IPv4 (UPnP IGD, then NAT-PMP/PCP to the home router).** The exe maps a TCP
port (page, WHEP over HTTP) and MediaMTX's UDP port, checks that the router's external IP equals the
STUN-reported IP, and shares `http://<public-ip>:<port>/...`.
- Preconditions: public IPv4 on the router WAN, mapping protocol on, single NAT.
- Fails on: CGNAT (detected by the IP mismatch or a `100.64.0.0/10` WAN), UPnP off, double NAT (ISP ONT in
  router mode plus the user's own router), ISP filtering inbound ports **(unverified for Brazil)**.
- Works with every Viewer NAT, plain HTTP is enough, HTTPS possible through a Let's Encrypt IP certificate
  if 80 or 443 can be mapped. Exposes an open port and the Broadcaster's IP (security ticket).
- Rules: respects all.

**B. IPv6 direct.** The exe serves on its global IPv6 address and opens the router's IPv6 firewall
(UPnP IGDv2 pinhole or PCP) if it can.
- Preconditions: IPv6 on both sides (about 61% of Brazilian users each, so roughly a third of pairs if
  independent), and the Broadcaster's IPv6 firewall open or openable.
- Fails on: a default-deny IPv6 firewall with no pinhole protocol (allowed by RFC 6092, defaults of
  Brazilian ONTs unknown), Viewer without IPv6.
  Whether browsers expose the Viewer's IPv6 address in the SDP for a punch from the exe is unverified.
- Rules: respects all.

**C. STUN hole punching with an outside rendezvous (works behind CGNAT when NATs are EIM).** The page
comes from a static host; the offer and answer travel encrypted over several public relays at once (Nostr,
MQTT, WebTorrent trackers, as Trystero does), with the room key in the link's fragment; media is direct.
- Preconditions: EIM mapping at the Broadcaster's home router and CGN; filtering on the two sides
  compatible (section 2 table); at least one relay up.
- Fails on: a symmetric CGN on either side facing a port-restricted or symmetric NAT on the other (fixed
  CGNs 11%, mobile CGNs about 40% symmetric, 2016 global data); all relays refusing; the page host gone.
- Rules: relays are public, free, anonymous, no media through them, but their operators say "testing";
  a page Rafael publishes on GitHub Pages is arguably "hosted by Rafael" (an IPFS CID or the exe handing
  the page over by other means are the alternatives found); operators see both sides' IPs.

**D. Quick tunnel for the page and signaling only, media direct by ICE.** The exe runs `cloudflared`
with no account and shares the `trycloudflare.com` HTTPS link.
- Preconditions: Cloudflare keeps the anonymous quick tunnel; NATs as in C for the media.
- Fails on: same media cases as C; 200 in-flight requests; no SSE; no uptime guarantee; Cloudflare may
  change or stop it.
- Rules: no sign-up and no media through anyone, but it depends on a commercial service whose docs say
  "testing and development", and Cloudflare sees the page and SDP.

**E. Manual offer/answer by copy and paste or QR.** Needs a page from A, C or a file; needs a longer
MediaMTX handshake timeout; a manual step per Viewer per live, which fights the "no configuration" goal.
Respects the rules.

**F. A relay fallback for the media (CGNAT with a symmetric side).** Every TURN option found needs a
sign-up or API key (Cloudflare, Metered, Xirsys, Twilio) and puts media through a third party; free
allowances range from about 8 minutes to about 250 Viewer-hours a month at the reference load. Tunnels
either need accounts (named Cloudflare Tunnel, Funnel, ngrok), cannot carry WebRTC UDP (Funnel, Cloudflare
proxy), or restrict video (Cloudflare CDN terms). Breaks #3 in every form found; allowed only if #10
changes the rule, for example a Broadcaster-provided TURN or VPS as an advanced opt-in.

**G. A Viewer relaying to other Viewers.** A well-connected Viewer forwards the stream to those who cannot
reach the Broadcaster. Media goes through a friend, not a third party, so it may or may not count as
"through anyone"; it costs that Viewer's upload and is out of scope in live6ix Direct mode. Not researched
further.

Open points for #10 and the prototypes:
- Measure on friends' lines (#9): CGNAT or not (STUN IP vs router WAN IP), EIM or not (same public port
  from two STUN servers), UPnP on or off, IPv6 on the PC and whether inbound IPv6 reaches it, for the main
  Brazilian ISPs and at least one regional one, and on 4G.
- Prototype: Safari and Chrome receive-only Viewers over plain HTTP; IPv6-only hole punch from a browser
  Viewer; WebSocket over a quick tunnel; hairpinning when Viewer and Broadcaster share an ISP.
- Decide whether "public, free, anonymous" covers services whose operators label them "testing" (public
  MQTT brokers, PeerJS cloud, quick tunnels), and whether a static page on GitHub Pages or IPFS counts as
  "hosted by Rafael".
- Decide what a Broadcaster sees when the exe detects CGNAT with no working path for a given Viewer, given
  there is no Server mode to fall back to.
