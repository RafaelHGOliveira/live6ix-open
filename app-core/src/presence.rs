//! Who is in the room, for the host window (server/public/presence.js). Pure; times are ms on a
//! monotonic clock the caller keeps.
use crate::protocol::Viewer;
use std::collections::{HashMap, HashSet};

pub const MAX_LOG: usize = 10;

/// A change has to last this long to be news. It covers a control socket's reconnection (1 to 2 s),
/// every socket dropping at once (a Caddy reload or restart) and the viewers' WHEP coming back after
/// the app reconnects (the next MediaMTX poll, then WHEP: 2 to 4 s).
pub const GRACE_MS: u64 = 8000;

#[derive(Debug, Clone, PartialEq)]
struct Entry {
    name: String,
    watching: bool,
}

/// settled: what the log believes, id → entry in arrival order (as the page's Map); None until the
/// first list (the baseline). since: id → when its current state started to differ from settled.
/// back: ids watching when the stream went off air; they come back with it, which is no news.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Presence {
    settled: Option<Vec<(String, Entry)>>,
    since: HashMap<String, u64>,
    back: HashSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    StartedWatching,
    OpenedThePage,
    StoppedWatching,
    Left,
}

impl Action {
    pub fn text(self) -> &'static str {
        match self {
            Action::StartedWatching => "started watching",
            Action::OpenedThePage => "opened the page",
            Action::StoppedWatching => "stopped watching",
            Action::Left => "left",
        }
    }
}

/// One log line; `at` is when the change happened, not when it settled.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub name: String,
    pub action: Action,
    pub at: u64,
}

fn put(settled: &mut Vec<(String, Entry)>, id: &str, entry: Entry) {
    match settled.iter_mut().find(|(k, _)| k == id) {
        Some(slot) => slot.1 = entry,
        None => settled.push((id.to_string(), entry)),
    }
}

/// list: the last `viewers` list. live: streaming. Returns the changes that lasted GRACE_MS, each
/// with the time it happened. Arrivals and departures are logged whatever the state; watching
/// changes only while live.
pub fn settle(p: &Presence, list: &[Viewer], live: bool, now: u64) -> (Presence, Vec<Line>) {
    let entry = |v: &Viewer| Entry { name: v.name.clone(), watching: v.watching };
    let Some(before) = &p.settled else {
        let settled = list.iter().map(|v| (v.id.clone(), entry(v))).collect();
        return (Presence { settled: Some(settled), ..p.clone() }, Vec::new());
    };
    let mut settled = before.clone();
    let mut since = p.since.clone();
    let mut back = p.back.clone();
    let mut lines = Vec::new();
    let mut ids: Vec<String> = list.iter().map(|v| v.id.clone()).collect();
    ids.extend(before.iter().map(|(id, _)| id).filter(|id| !list.iter().any(|v| &v.id == *id)).cloned());
    for id in ids {
        let was = settled.iter().find(|(k, _)| *k == id).map(|(_, e)| e.clone());
        let is = list.iter().find(|v| v.id == id);
        if let (Some(w), Some(i)) = (&was, is)
            && w.watching == i.watching
        {
            // Unchanged, or back inside the grace; a rename is no news.
            put(&mut settled, &id, entry(i));
            since.remove(&id);
            continue;
        }
        let at = *since.entry(id.clone()).or_insert(now);
        if now.saturating_sub(at) < GRACE_MS {
            continue;
        }
        since.remove(&id);
        let Some(i) = is else {
            settled.retain(|(k, _)| *k != id);
            back.remove(&id);
            let name = was.map(|w| w.name).unwrap_or_default();
            lines.push(Line { name, action: Action::Left, at });
            continue;
        };
        put(&mut settled, &id, entry(i));
        if was.is_none() {
            let action = if i.watching { Action::StartedWatching } else { Action::OpenedThePage };
            lines.push(Line { name: i.name.clone(), action, at });
        } else if live && !(i.watching && back.remove(&id)) {
            let action = if i.watching { Action::StartedWatching } else { Action::StoppedWatching };
            lines.push(Line { name: i.name.clone(), action, at });
        }
    }
    (Presence { settled: Some(settled), since, back }, lines)
}

/// The stream went off air: whoever is watching comes back with it, by the last list or by what the
/// log still believes, and so does whoever was still expected from an earlier time.
pub fn off_air(p: &Presence, list: Option<&[Viewer]>) -> Presence {
    let mut back = p.back.clone();
    back.extend(list.unwrap_or_default().iter().filter(|v| v.watching).map(|v| v.id.clone()));
    back.extend(p.settled.iter().flatten().filter(|(_, e)| e.watching).map(|(id, _)| id.clone()));
    Presence { back, ..p.clone() }
}

/// Newest first; `lines` come oldest first.
pub fn append_log(log: &[Line], lines: &[Line]) -> Vec<Line> {
    lines.iter().rev().chain(log).take(MAX_LOG).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(id: &str, name: &str, watching: bool) -> Viewer {
        Viewer { id: id.into(), name: name.into(), watching, state: if watching { crate::protocol::ViewerState::Watching } else { crate::protocol::ViewerState::Connecting }, freezes: None, freeze_ms: None, cause: None }
    }
    fn after(t: u64) -> u64 {
        t + GRACE_MS
    }

    /// A host window over time: `see` feeds a viewers list (or a tick, with None) and returns the
    /// lines that settled then.
    struct Host {
        p: Presence,
        current: Vec<Viewer>,
    }
    impl Host {
        fn new(first: Vec<Viewer>, live: bool) -> Host {
            let mut h = Host { p: Presence::default(), current: Vec::new() };
            h.see(Some(first), live, 0);
            h
        }
        fn see(&mut self, list: Option<Vec<Viewer>>, live: bool, t: u64) -> Vec<String> {
            if let Some(l) = list {
                self.current = l;
            }
            let (p, lines) = settle(&self.p, &self.current, live, t);
            self.p = p;
            lines.iter().map(|l| format!("{} {}", l.name, l.action.text())).collect()
        }
        fn stop(&mut self) {
            self.p = off_air(&self.p, Some(&self.current));
        }
    }

    #[test]
    fn the_first_list_is_only_the_baseline() {
        let mut h = Host::new(vec![v("a", "Dalua", true)], true);
        assert!(h.see(None, true, after(0)).is_empty());
    }

    #[test]
    fn arrivals_watching_changes_and_departures_once_they_last_the_grace() {
        let mut h = Host::new(vec![], true);
        assert!(h.see(Some(vec![v("a", "Dalua", false), v("b", "Rui", true)]), true, 1000).is_empty(), "not yet");
        assert_eq!(h.see(None, true, after(1000)), ["Dalua opened the page", "Rui started watching"]);
        h.see(Some(vec![v("a", "Dalua", true), v("b", "Rui", true)]), true, 20000);
        assert_eq!(h.see(None, true, after(20000)), ["Dalua started watching"]);
        h.see(Some(vec![v("a", "Dalua", false), v("b", "Rui", true)]), true, 40000);
        assert_eq!(h.see(None, true, after(40000)), ["Dalua stopped watching"]);
        h.see(Some(vec![v("b", "Rui", true)]), true, 60000);
        assert_eq!(h.see(None, true, after(60000)), ["Dalua left"]);
    }

    #[test]
    fn a_line_carries_the_time_of_the_change_not_of_the_grace() {
        let (p, _) = settle(&Presence::default(), &[], true, 0);
        let (p, _) = settle(&p, &[v("a", "Dalua", true)], true, 5000);
        let (_, lines) = settle(&p, &[v("a", "Dalua", true)], true, after(5000));
        assert_eq!(lines, [Line { name: "Dalua".into(), action: Action::StartedWatching, at: 5000 }]);
    }

    #[test]
    fn a_rename_makes_no_line() {
        let mut h = Host::new(vec![v("a", "Dalua", true)], true);
        h.see(Some(vec![v("a", "Dalua R", true)]), true, 1000);
        assert!(h.see(None, true, after(1000)).is_empty());
    }

    #[test]
    fn a_blip_inside_the_grace_makes_no_line() {
        let mut h = Host::new(vec![v("a", "Dalua", true), v("b", "Rui", true)], true);
        assert!(h.see(Some(vec![v("b", "Rui", true)]), true, 1000).is_empty(), "the server noticed the close first");
        assert!(h.see(Some(vec![v("b", "Rui", false), v("a", "Dalua", true)]), true, 3000).is_empty(), "a back, b off WHEP");
        assert!(h.see(Some(vec![v("b", "Rui", true), v("a", "Dalua", true)]), true, 5000).is_empty(), "b back");
        assert!(h.see(None, true, after(5000)).is_empty());
    }

    #[test]
    fn reconnecting_keeps_what_it_knew() {
        let mut h = Host::new(vec![v("a", "Dalua", true)], true);
        assert!(h.see(Some(vec![]), true, 1000).is_empty(), "the first list after the socket came back");
        assert!(h.see(Some(vec![v("a", "Dalua", true)]), true, 2500).is_empty(), "the viewer reconnected too");
        assert!(h.see(None, true, after(2500)).is_empty());
    }

    #[test]
    fn stop_and_start_taking_viewers_off_and_back_makes_no_line() {
        let on = vec![v("a", "Dalua", true), v("b", "Rui", true)];
        let off = vec![v("a", "Dalua", false), v("b", "Rui", false)];
        let mut h = Host::new(on, true);
        h.stop();
        assert!(h.see(Some(off.clone()), false, 1000).is_empty());
        assert!(h.see(None, false, after(1000)).is_empty(), "off air: watching changes are the stream");
        h.see(Some(vec![v("a", "Dalua", true), v("b", "Rui", false)]), true, 30000);
        assert!(h.see(None, true, after(30000)).is_empty(), "Dalua returns with the stream");
        h.see(Some(vec![v("a", "Dalua", false), v("b", "Rui", false)]), true, 60000);
        assert_eq!(h.see(None, true, after(60000)), ["Dalua stopped watching"], "later, a real stop");
        h.stop();
        let mut with_ana = off;
        with_ana.push(v("c", "Ana", false));
        h.see(Some(with_ana), false, 90000);
        assert_eq!(h.see(None, false, after(90000)), ["Ana opened the page"], "arrivals log off air too");
    }

    #[test]
    fn a_viewer_dropping_just_before_the_stream_goes_off_air_makes_no_line() {
        let mut h = Host::new(vec![v("a", "Dalua", true)], true);
        h.see(Some(vec![v("a", "Dalua", false)]), true, 1000);
        h.stop();
        assert!(h.see(None, false, after(1000)).is_empty());
        h.see(Some(vec![v("a", "Dalua", true)]), true, 20000);
        assert!(h.see(None, true, after(20000)).is_empty(), "and its return is no news");
    }

    #[test]
    fn two_restarts_in_a_row_keep_who_is_expected_back() {
        let on = vec![v("a", "Dalua", true), v("b", "Rui", true)];
        let off = vec![v("a", "Dalua", false), v("b", "Rui", false)];
        let mut h = Host::new(on.clone(), true);
        h.stop();
        h.see(Some(off), false, 1000);
        h.see(None, false, after(1000));
        h.see(None, true, 20000);
        h.stop();
        h.see(Some(on), true, 40000);
        assert!(h.see(None, true, after(40000)).is_empty(), "both return with the stream");
    }

    #[test]
    fn a_viewer_who_leaves_is_forgotten_from_the_ones_expected_back() {
        let mut h = Host::new(vec![v("a", "Dalua", true)], true);
        h.stop();
        h.see(Some(vec![]), false, 1000);
        assert_eq!(h.see(None, false, after(1000)), ["Dalua left"]);
        assert!(!h.p.back.contains("a"));
    }

    #[test]
    fn the_log_keeps_the_newest_first_at_most_ten() {
        let line = |name: &str| Line { name: name.into(), action: Action::Left, at: 0 };
        let names = |log: &[Line]| log.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&append_log(&[], &[line("a"), line("b")])), ["b", "a"]);
        let mut log = Vec::new();
        for i in 0..12 {
            log = append_log(&log, &[line(&format!("v{i}"))]);
        }
        assert_eq!(log.len(), MAX_LOG);
        assert_eq!((log[0].name.as_str(), log[MAX_LOG - 1].name.as_str()), ("v11", "v2"));
    }
}
