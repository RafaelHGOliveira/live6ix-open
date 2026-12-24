//! The room at its own interface: the Viewers and the Host pages on queues instead of sockets, a stand-in
//! for the media hub, and a clock that only moves when a test says so. What each transport adds (the
//! closes, the pings, the statuses) is in `network`'s, `channel`'s and `local`'s tests.
use super::*;
use crate::protocol::State;
use futures_util::FutureExt;
use serde_json::json;

const HERE: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
const ELSEWHERE: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 7));

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!("{}/../docs/protocol/{name}.json", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn value(name: &str) -> Value {
    serde_json::from_str(&fixture(name)).unwrap()
}

/// Past the Name gate: the name typed, the tab, watching.
fn gate(name: &str, tab: &str) -> String {
    json!({ "type": "capabilities", "codecs": ["av1", "h264"], "whepFailed": false, "name": name, "tab": tab, "watching": true }).to_string()
}

fn chat(text: &str) -> String {
    json!({ "type": "chat_send", "text": text }).to_string()
}

/// Lets the tasks run until all of them wait.
async fn settled() {
    tokio::time::sleep(Duration::from_millis(1)).await;
}

/// A room, the session's ends of it and what its hub is asked to close.
struct Live {
    room: Room,
    events: mpsc::UnboundedSender<Event>,
    commands: mpsc::UnboundedReceiver<Command>,
    closed: mpsc::UnboundedReceiver<String>,
}

impl Live {
    fn new() -> Live {
        let (events, from_session) = mpsc::unbounded_channel();
        let (to_session, commands) = mpsc::unbounded_channel();
        let room = Room::start(from_session, to_session);
        let (media, closed) = Handle::stand_in();
        room.set_media(media);
        Live { room, events, commands, closed }
    }

    /// A Viewer past its `hello`, what it got for joining read, or the refusal: at once.
    fn viewer(&self, ip: IpAddr, mark: Option<&str>) -> Result<Viewer, Refused> {
        self.waits(ip, mark).now_or_never().expect("no wait")
    }

    /// `viewer`, for a browser that is in a full Live already.
    async fn waits(&self, ip: IpAddr, mark: Option<&str>) -> Result<Viewer, Refused> {
        let (out_tx, out) = mpsc::channel(QUEUE);
        let seat = self.room.join(out_tx, ip, mark.map(String::from)).await?;
        let mut viewer = Viewer { seat, out, joined: Vec::new() };
        viewer.joined = viewer.heard();
        Ok(viewer)
    }

    /// A Viewer past the Name gate, from `HERE` with its tab for a Browser mark, and nothing left to read.
    fn gated(&self, tab: &str) -> Viewer {
        let mut viewer = self.viewer(HERE, Some(tab)).unwrap();
        assert!(viewer.says(&gate(&format!("{tab}'s"), tab)));
        viewer.heard();
        viewer
    }

    fn host(&self) -> Host {
        let (tell, heard) = mpsc::unbounded_channel();
        let seat = self.room.host_joins(move |text| drop(tell.send(text)));
        Host { seat, heard }
    }

    /// What the session heard since the last time.
    fn told(&mut self) -> Vec<Command> {
        std::iter::from_fn(|| self.commands.try_recv().ok()).collect()
    }

    /// The WHEP sessions the hub was asked to close since the last time.
    async fn cut(&mut self) -> Vec<String> {
        settled().await;
        std::iter::from_fn(|| self.closed.try_recv().ok()).collect()
    }

    async fn state(&self, state: StreamState) {
        let base: State = serde_json::from_str(&fixture("state")).unwrap();
        self.events.send(Event::State(State { state, ..base })).unwrap();
        settled().await;
    }
}

/// Dropped, it leaves.
struct Viewer {
    seat: Seat,
    out: mpsc::Receiver<Out>,
    /// `hello_ok`, the `state`, the `chat_history` and the `count`.
    joined: Vec<Value>,
}

impl Viewer {
    #[must_use]
    fn says(&self, text: &str) -> bool {
        self.seat.take(text)
    }

    /// What the room sent it since the last time; what isn't a message by its name.
    fn heard(&mut self) -> Vec<Value> {
        let mut all = Vec::new();
        loop {
            let next = match self.out.try_recv() {
                Ok(Out::Text(text)) => serde_json::from_str(&text).unwrap(),
                Ok(Out::Ping) => json!("ping"),
                Ok(Out::End) => json!("end"),
                Ok(Out::Removed(banned)) => json!({ "removed": banned }),
                Err(mpsc::error::TryRecvError::Empty) => return all,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    all.push(json!("behind"));
                    return all;
                }
            };
            all.push(next);
        }
    }

    fn token(&self) -> &str {
        self.joined[0]["token"].as_str().unwrap()
    }

    /// Its WHEP offer, which the hub answers with a session of this name.
    async fn watches(&self, session: &str) -> Result<String, u16> {
        self.seat.room.whep(self.token(), session.into()).await.map(|s| s.id)
    }
}

struct Host {
    seat: HostSeat,
    heard: mpsc::UnboundedReceiver<String>,
}

impl Host {
    fn heard(&mut self) -> Vec<Value> {
        std::iter::from_fn(|| self.heard.try_recv().ok()).map(|text| serde_json::from_str(&text).unwrap()).collect()
    }
}

/// The names in a room the session was told of.
fn names(command: &Command) -> Vec<&str> {
    let Command::Room(room) = command else { panic!("{command:?}") };
    room.iter().map(|d| d.name.as_str()).collect()
}

#[tokio::test(start_paused = true)]
async fn a_viewer_joins_to_what_it_missed_and_everyone_hears_who_is_in() {
    let mut live = Live::new();
    let mut ana = live.viewer(HERE, None).unwrap();
    assert!(ana.token().len() == 43 && ana.token().bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'), "{}", ana.token());
    assert_eq!(ana.joined[1..], [json!({ "type": "state", "state": "waiting" }), json!({ "type": "chat_history", "messages": [] }), json!({ "type": "count", "watching": 0, "viewers": [] })]);
    assert!(live.told().is_empty() && !ana.seat.admitted(), "nobody before the Name gate");
    assert!(ana.says(&gate(" Ana\u{0007} ", "ana")));
    assert!(ana.seat.admitted());
    assert_eq!(live.told().iter().map(names).collect::<Vec<_>>(), [["Ana"]], "the name as typed, cleaned");
    assert_eq!(ana.heard(), [json!({ "type": "count", "watching": 1, "viewers": [{ "name": "Ana", "you": true }] })]);
    assert!(ana.says(&gate("Ana", "ana")));
    assert!(live.told().is_empty() && ana.heard().is_empty(), "the same again is no news");

    live.state(StreamState::Streaming).await;
    live.state(StreamState::Streaming).await;
    assert_eq!(ana.heard(), [value("state-viewer")], "once");
    let mut bia = live.viewer(ELSEWHERE, None).unwrap();
    assert_eq!((&bia.joined[1], &bia.joined[3]["viewers"]), (&value("state-viewer"), &json!([{ "name": "Ana" }])));
    assert!(bia.says(&gate("Bia", "bia")));
    assert_eq!(ana.heard()[0]["viewers"], json!([{ "name": "Ana", "you": true }, { "name": "Bia" }]));
    assert_eq!(bia.heard()[0]["viewers"], json!([{ "name": "Ana" }, { "name": "Bia", "you": true }]));
    drop(ana);
    assert_eq!(live.told().iter().map(names).collect::<Vec<_>>(), [vec!["Ana", "Bia"], vec!["Bia"]]);
    assert_eq!(bia.heard()[0]["watching"], 1);
}

#[tokio::test(start_paused = true)]
async fn a_watching_viewer_s_reports_reach_the_session_under_its_first_tab() {
    let mut live = Live::new();
    let ana = live.viewer(HERE, None).unwrap();
    let report = Report::parse(&fixture("playback")).unwrap();
    assert!(ana.says(&fixture("playback")));
    assert!(ana.says(&fixture("capabilities").replace(r#""watching": true"#, r#""watching": false"#)));
    assert!(ana.says(&fixture("playback")));
    assert_eq!(live.told().len(), 1, "neither the report before the Name gate nor the one of who doesn't watch");
    assert!(ana.says(&fixture("capabilities").replace("1b9d6bcd", "another0")));
    assert!(ana.says(&fixture("playback")));
    let tab = "1b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed";
    let told = live.told();
    let Command::Room(room) = &told[0] else { panic!("{told:?}") };
    assert_eq!((room[0].tab.as_str(), room[0].watching), (tab, true), "a later tab doesn't move the first");
    assert_eq!(told[1], Command::Report { socket: ana.seat.id, tab: tab.into(), report });
    let other = live.gated("other");
    assert!(other.says(&fixture("playback")));
    assert!(matches!(live.told()[..], [Command::Room(_), Command::Report { socket, .. }] if socket != ana.seat.id), "each socket counts apart");
}

#[tokio::test(start_paused = true)]
async fn a_viewer_that_sends_too_much_is_to_close_and_a_page_at_its_busiest_is_not() {
    let live = Live::new();
    // Ten seconds of a page's reports and chat, at once.
    let page = live.gated("page");
    for _ in 0..10 {
        assert!(page.says(&fixture("playback")) && page.says(&chat("hi")));
    }
    let flood = live.gated("flood");
    for n in 1..MESSAGES {
        assert!(flood.says(&fixture("playback")), "{n}");
    }
    assert!(!flood.says(&fixture("playback")), "one more within the ten seconds");
    assert!(page.says(&chat("still here")), "the others stay");
    tokio::time::advance(MESSAGES_WINDOW).await;
    assert!(flood.says(&fixture("playback")), "a window, not a total");
}

#[tokio::test(start_paused = true)]
async fn a_viewer_that_takes_nothing_in_holds_at_most_a_queue_and_is_to_close() {
    let live = Live::new();
    let (mut stuck, mut reads) = (live.gated("stuck"), live.gated("reads"));
    stuck.heard();
    for n in 0..=QUEUE {
        assert!(stuck.says(&fixture("playback")), "not behind yet: {n}");
        live.state(if n % 2 == 0 { StreamState::Restarting } else { StreamState::Stopped }).await;
        tokio::time::advance(Duration::from_millis(200)).await; // far from too many messages
        assert_eq!(reads.heard().len(), 1);
    }
    assert!(!stuck.says(&fixture("playback")));
    let waited = stuck.heard();
    assert_eq!((waited.len(), waited.last()), (QUEUE + 1, Some(&json!("behind"))), "a whole queue, then the close: it comes back to all of it");
}

#[tokio::test(start_paused = true)]
async fn the_chat_reaches_everyone_and_waits_for_who_joins_later() {
    let live = Live::new();
    let mut host = live.host();
    assert_eq!(host.heard(), [json!({ "type": "bans", "bans": [] }), json!({ "type": "chat_history", "messages": [] })]);
    let mut ana = live.viewer(HERE, None).unwrap();
    assert!(ana.says(&chat("before the gate")) && ana.says(&gate("Ana", "ana")) && ana.says(&chat(" \n ")) && ana.says(&chat(" o\ni ")));
    let mut bia = live.gated("bia");
    host.seat.say(" \n ");
    host.seat.say("que\njogada");
    let said = host.heard();
    assert_eq!(said.iter().map(|m| (&m["type"], &m["id"], &m["name"], &m["text"], m.get("tab"), m.get("host"))).collect::<Vec<_>>(), [
        (&json!("chat"), &json!(1), &json!("Ana"), &json!("o i"), Some(&json!("ana")), None),
        (&json!("chat"), &json!(2), &json!("Host"), &json!("que jogada"), None, Some(&json!(true))),
    ], "past the Name gate only, cleaned, and the Host page sees whose it is");
    let without_tab = |m: &Value| {
        let mut m = m.clone();
        m.as_object_mut().unwrap().remove("tab");
        m
    };
    let to_viewers: Vec<Value> = said.iter().map(without_tab).collect();
    assert_eq!(ana.heard()[1..], [to_viewers[0].clone(), json!({ "type": "count", "watching": 2, "viewers": [{ "name": "Ana", "you": true }, { "name": "bia's" }] }), to_viewers[1].clone()], "never another Viewer's tab");
    assert_eq!(bia.heard(), to_viewers[1..]);
    let bare = |all: &[Value]| all.iter().map(|m| { let mut m = m.clone(); m.as_object_mut().unwrap().remove("type"); m }).collect::<Vec<_>>();
    assert_eq!(live.viewer(ELSEWHERE, None).unwrap().joined[2], json!({ "type": "chat_history", "messages": bare(&to_viewers) }));
    assert_eq!(live.host().heard()[1], json!({ "type": "chat_history", "messages": bare(&said) }), "a Host page that joins later gets the tabs too");
    drop(host.seat);
    assert!(bia.says(&chat("tchau")));
    assert!(host.heard.try_recv().is_err(), "a page that left hears nothing more");
}

#[tokio::test(start_paused = true)]
async fn the_room_keeps_the_last_hundred_messages() {
    let live = Live::new();
    let host = live.host();
    for n in 0..=CHAT_HISTORY {
        host.seat.say(&n.to_string());
        tokio::time::advance(CHAT_WINDOW).await;
    }
    let history = live.host().heard()[1]["messages"].as_array().unwrap().clone();
    assert_eq!((history.len(), &history[0]["text"], &history.last().unwrap()["text"]), (CHAT_HISTORY, &json!("1"), &json!("100")));
}

#[tokio::test(start_paused = true)]
async fn chat_is_held_to_its_rate_per_address_and_per_host_page() {
    let live = Live::new();
    let mut host = live.host();
    host.heard();
    let (a, b) = (live.gated("a"), live.gated("b"));
    let elsewhere = live.viewer(ELSEWHERE, None).unwrap();
    assert!(elsewhere.says(&gate("E", "e")));
    for n in 0..CHAT_BURST {
        assert!((if n % 2 == 0 { &a } else { &b }).says(&chat(&n.to_string())));
    }
    assert!(a.says(&chat("too many")) && b.says(&chat("too many")) && elsewhere.says(&chat("its own")), "dropped without a word, and no reason to close");
    let texts = |all: Vec<Value>| all.iter().map(|m| m["text"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(texts(host.heard()), ["0", "1", "2", "3", "4", "its own"], "a and b share an address");
    let other = live.host();
    for n in 0..=CHAT_BURST {
        host.seat.say(&n.to_string());
    }
    other.seat.say("another page");
    assert_eq!(texts(host.heard()), ["0", "1", "2", "3", "4", "another page"]);
    tokio::time::advance(CHAT_WINDOW).await;
    assert!(b.says(&chat("again")));
    host.seat.say("again too");
    assert_eq!(texts(host.heard()), ["again", "again too"]);
}

#[tokio::test(start_paused = true)]
async fn a_kick_takes_the_tab_out_at_once_and_a_reload_brings_it_back() {
    let mut live = Live::new();
    let (mut ana, mut again, mut bia) = (live.gated("ana"), live.gated("ana"), live.gated("bia"));
    let mut host = live.host();
    host.heard();
    live.told();
    for viewer in [&mut ana, &mut again] {
        viewer.heard();
    }
    for nobody in ["", "nobody", &"x".repeat(65)] {
        host.seat.kick(nobody, true);
        host.seat.unban(nobody);
    }
    assert!(host.heard().is_empty() && live.told().is_empty());
    host.seat.kick("ana", false);
    for socket in [&mut ana, &mut again] {
        assert_eq!(socket.heard(), [json!({ "removed": false })], "every socket of the tab, and nothing after it");
        assert!(!socket.seat.admitted());
    }
    assert_eq!(host.heard(), [json!({ "type": "kicked", "ids": ["ana"], "name": "ana's", "ban": false })]);
    assert_eq!(live.told().iter().map(names).collect::<Vec<_>>(), [["bia's"]], "out of the room now, while its sockets close");
    assert_eq!(bia.heard(), [json!({ "type": "count", "watching": 1, "viewers": [{ "name": "bia's", "you": true }] })]);
    assert!(ana.says(&chat("one more")) && ana.says(&gate("Ana", "ana")));
    assert!(host.heard().is_empty() && live.told().is_empty() && ana.heard().is_empty(), "nothing from it counts any more");
    assert_eq!(ana.watches("s").await, Err(403));
    assert!(live.viewer(HERE, Some("ana")).is_ok());
}

/// A Ban matches the IP or the Browser mark, takes the same browser's other tabs, and nobody else already in.
#[tokio::test(start_paused = true)]
async fn a_ban_keeps_the_address_and_the_browser_out_until_it_is_taken_back() {
    let live = Live::new();
    let sent = value("kicked");
    let (tab, other_tab) = (sent["ids"][0].as_str().unwrap(), sent["ids"][1].as_str().unwrap());
    let mut banned = live.viewer(HERE, Some("mark")).unwrap();
    let mut other = live.viewer(ELSEWHERE, Some("mark")).unwrap();
    assert!(banned.says(&gate("Dalua", tab)) && other.says(&gate("Dalua", other_tab)));
    let (mut same_ip, unmarked) = (live.gated("same ip"), live.viewer(ELSEWHERE, None).unwrap());
    let mut host = live.host();
    host.heard();
    for viewer in [&mut banned, &mut other, &mut same_ip] {
        viewer.heard();
    }
    host.seat.kick(tab, true);
    let heard = host.heard();
    let ban = &heard[0]["bans"][0];
    assert_eq!((&heard[0]["type"], &ban["name"]), (&json!("bans"), &json!("Dalua")));
    assert_eq!(ban.as_object().unwrap().keys().collect::<Vec<_>>(), ["at", "id", "name"], "never the IP or the Browser mark");
    assert_eq!(heard[1..], [sent], "kicked.json: the same browser's other tab too");
    assert_eq!((banned.heard(), other.heard()), (vec![json!({ "removed": true })], vec![json!({ "removed": true })]));
    assert!(same_ip.says(&chat("still here")) && same_ip.heard().iter().any(|m| m["text"] == "still here"), "the IP alone takes nobody already in");
    assert!(unmarked.says(&gate("U", "u")));
    for (ip, mark, kept_out) in [(HERE, None, true), (HERE, Some("new"), true), (ELSEWHERE, Some("mark"), true), (ELSEWHERE, Some("new"), false), (ELSEWHERE, None, false)] {
        assert_eq!(matches!(live.viewer(ip, mark), Err(Refused::Banned)), kept_out, "{ip} {mark:?}");
    }
    assert_eq!(live.host().heard()[0], heard[0], "a page that joins later sees the ban");
    host.heard();
    host.seat.unban(ban["id"].as_str().unwrap());
    assert_eq!(host.heard(), [json!({ "type": "bans", "bans": [] })]);
    assert!(live.viewer(HERE, Some("mark")).is_ok());
}

#[tokio::test(start_paused = true)]
async fn the_oldest_ban_goes_when_there_are_too_many() {
    let live = Live::new();
    let mut host = live.host();
    let ip = |n: usize| IpAddr::from([10, 0, 0, n as u8]);
    for n in 0..=MAX_BANS {
        let viewer = live.viewer(ip(n), None).unwrap();
        assert!(viewer.says(&gate(&n.to_string(), "t")));
        host.seat.kick("t", true);
        drop(viewer);
    }
    assert_eq!(host.heard().iter().rev().find(|m| m["type"] == "bans").unwrap()["bans"].as_array().unwrap().len(), MAX_BANS);
    assert!(live.viewer(ip(0), None).is_ok() && live.viewer(ip(1), None).is_err());
}

#[test]
fn the_bans_go_as_bans_json() {
    let sent = value("bans");
    let all: Vec<Ban> = sent["bans"].as_array().unwrap().iter().map(|b| Ban { public: PublicBan { id: b["id"].as_str().unwrap().into(), name: b["name"].as_str().unwrap().into(), at: b["at"].as_u64().unwrap() }, ip: HERE, browser: Some("mark".into()) }).collect();
    assert_eq!(serde_json::from_str::<Value>(&bans(&all)).unwrap(), sent);
}

#[tokio::test(start_paused = true)]
async fn the_live_takes_fifteen_viewers_and_a_place_freed_is_taken() {
    let live = Live::new();
    let mut all: Vec<Viewer> = (0..MAX_VIEWERS).map(|_| live.viewer(HERE, None).unwrap()).collect();
    assert!(matches!(live.viewer(ELSEWHERE, None), Err(Refused::Full)));
    all.pop();
    all.push(live.viewer(ELSEWHERE, None).unwrap());
    assert!(all[0].says(&gate("A", "a")));
    live.host().seat.kick("a", false);
    assert!(live.viewer(HERE, None).is_ok(), "one being removed holds no place");
}

#[tokio::test(start_paused = true)]
async fn a_page_back_from_another_network_takes_its_dead_socket_s_place_in_a_full_live_and_no_one_else_s() {
    let live = Live::new();
    let mut dead = live.viewer(HERE, Some("mine")).unwrap();
    let mut there = live.viewer(HERE, Some("other")).unwrap();
    let _others: Vec<Viewer> = (2..MAX_VIEWERS).map(|_| live.viewer(HERE, None).unwrap()).collect();
    tokio::time::advance(Duration::from_secs(1)).await;
    for stranger in [None, Some("stranger")] {
        assert!(matches!(live.viewer(ELSEWHERE, stranger), Err(Refused::Full)), "full for anyone else, at once");
    }
    // A second tab of a browser whose first is there, saying nothing but the answer to a ping.
    let answers = async {
        settled().await;
        assert_eq!(there.heard(), [json!("ping")]);
        there.seat.alive();
    };
    let start = Instant::now();
    let (second, ()) = tokio::join!(live.waits(HERE, Some("other")), answers);
    assert!(matches!(second, Err(Refused::Full)));
    assert!((PROBE..PROBE * 2).contains(&start.elapsed()), "{:?}", start.elapsed());
    assert!(there.heard().is_empty() && dead.heard().is_empty(), "the one that is there stays, and nobody else is asked");

    let mut back = live.waits(ELSEWHERE, Some("mine")).await.expect("its own place");
    assert_eq!(dead.heard(), [json!("ping"), json!("behind")], "what is left of it closes");
    assert!(matches!(live.viewer(ELSEWHERE, None), Err(Refused::Full)), "one place, not two");
    drop(dead);
    assert!(matches!(live.viewer(ELSEWHERE, None), Err(Refused::Full)), "nor when it goes at last");
    // One that leaves by itself while it is asked makes room too.
    let goes = async {
        settled().await;
        assert_eq!(back.heard(), [json!("ping")]);
        drop(back);
    };
    assert!(tokio::join!(live.waits(HERE, Some("mine")), goes).0.is_ok());
}

#[tokio::test(start_paused = true)]
async fn whep_takes_the_token_of_a_viewer_past_the_name_gate_and_a_kick_takes_it_back() {
    let mut live = Live::new();
    let ana = live.viewer(HERE, None).unwrap();
    assert_eq!(ana.watches("early").await, Err(403), "before the Name gate");
    assert!(ana.says(&gate("Ana", "ana")));
    for token in ["", &ana.token()[1..], &ana.token().to_ascii_uppercase()] {
        assert_eq!(live.room.whep(token, b"guess".to_vec()).await, Err(403), "{token}");
    }
    assert_eq!(live.room.whep(ana.token(), vec![0xff]).await, Err(400), "not a text");
    assert_eq!(ana.watches("s1").await, Ok("s1".into()));
    assert_eq!(ana.watches("s2").await, Ok("s2".into()));
    assert!(live.room.hang_up("s1"));
    assert_eq!(live.cut().await, ["s1"]);
    // Kicked while the hub answers: the session it gave is cut, and refused.
    let (answered, ()) = tokio::join!(ana.watches("s3"), async { live.room.host_joins(drop).kick("ana", false) });
    assert_eq!(answered, Err(403));
    assert_eq!(live.cut().await, ["s2", "s3"], "and the one it had, not the one it hung up on");
    assert_eq!(ana.watches("s4").await, Err(403));
    assert!(live.cut().await.is_empty(), "the hub never heard of it");
}

#[tokio::test(start_paused = true)]
async fn a_tab_s_third_session_cuts_its_oldest_and_no_other_tab_s() {
    let mut live = Live::new();
    let (ana, bia) = (live.gated("ana"), live.gated("bia"));
    assert!(bia.watches("bia's").await.is_ok());
    for session in ["s1", "s2"] {
        assert!(ana.watches(session).await.is_ok());
        assert!(live.cut().await.is_empty(), "{session}: the page's, and the one it is leaving");
    }
    assert!(ana.watches("s3").await.is_ok());
    assert_eq!(live.cut().await, ["s1"]);
}

#[tokio::test(start_paused = true)]
async fn media_with_no_viewer_socket_ends_after_the_grace_and_a_reconnection_within_it_keeps_it() {
    let mut live = Live::new();
    let (left, back) = (live.gated("left"), live.gated("back"));
    assert!(left.watches("left").await.is_ok() && back.watches("back").await.is_ok());
    drop((left, back));
    tokio::time::sleep(ALONE - Duration::from_secs(1)).await;
    let _again = live.gated("back");
    assert!(live.cut().await.is_empty(), "the video goes on through a reconnection");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(live.cut().await, ["left"], "nobody in the room any more: cut");
    tokio::time::sleep(ALONE * 2).await;
    assert!(live.cut().await.is_empty(), "the one that came back keeps its session");
}

#[tokio::test(start_paused = true)]
async fn a_kick_and_a_ban_find_the_media_whose_socket_is_gone() {
    let mut live = Live::new();
    let kicked = live.gated("kicked");
    let (hidden, seen) = (live.viewer(HERE, Some("mark")).unwrap(), live.viewer(HERE, Some("mark")).unwrap());
    assert!(hidden.says(&gate("Bia", "hidden")) && seen.says(&gate("Bia", "seen")));
    assert!(kicked.watches("k").await.is_ok() && hidden.watches("h").await.is_ok());
    drop((kicked, hidden));
    assert!(live.cut().await.is_empty(), "both still watch");
    let mut host = live.host();
    host.seat.kick("kicked", false);
    host.seat.kick("seen", true);
    let told: Vec<Value> = host.heard().into_iter().filter(|m| m["type"] == "kicked").collect();
    assert_eq!(told, [json!({ "type": "kicked", "ids": ["kicked"], "name": "kicked's", "ban": false }), json!({ "type": "kicked", "ids": ["seen", "hidden"], "name": "Bia", "ban": true })]);
    assert_eq!(live.cut().await, ["k", "h"], "the Ban took the same browser's other tab");
}

#[tokio::test(start_paused = true)]
async fn a_tab_too_many_takes_the_oldest_one_s_media_with_it() {
    let mut live = Live::new();
    for n in 0..=MAX_TABS {
        assert!(live.cut().await.is_empty(), "{n}");
        let viewer = live.gated(&format!("t{n}"));
        assert!(viewer.watches(&format!("s{n}")).await.is_ok());
        drop(viewer);
    }
    assert_eq!(live.cut().await, ["s0"], "forgotten, so cut: no Kick would find it");
}

#[tokio::test(start_paused = true)]
async fn the_end_reaches_everyone_and_waits_a_second_for_them_to_go() {
    let live = Live::new();
    let (mut ana, mut bia) = (live.gated("ana"), live.gated("bia"));
    let start = Instant::now();
    let goes = async {
        settled().await;
        assert_eq!((ana.heard().pop(), bia.heard().pop()), (Some(json!("end")), Some(json!("end"))));
        drop(ana);
        drop(bia);
    };
    tokio::join!(live.room.end(), goes);
    assert!(start.elapsed() < END_WAIT / 2, "{:?}", start.elapsed());
    let _stays = live.gated("stays");
    let start = Instant::now();
    live.room.end().await;
    assert!((END_WAIT..END_WAIT * 2).contains(&start.elapsed()), "{:?}", start.elapsed());
}
