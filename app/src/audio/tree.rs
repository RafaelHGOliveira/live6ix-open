//! Process loopback target selection from the process tree (spec 3.1, "Audio").

use std::collections::{HashMap, HashSet};

pub struct Proc {
    pub pid: u32,
    pub parent: Option<u32>,
    pub exe: String,
}

#[derive(Debug, PartialEq)]
pub struct Choice {
    /// Roots to capture in include mode (without an ancestor also included).
    pub include: Vec<u32>,
    /// (excluded executable, included ancestor executable that carries it along).
    pub inseparable: Vec<(String, String)>,
}

#[derive(Debug, PartialEq)]
pub enum ExcludedRoot {
    Nothing,
    One(u32),
    Many,
}

/// The Discord app, as the Exclusion list names it whichever build runs.
const DISCORD: &str = "Discord.exe";

/// The executables that are Discord too: its other builds, and the process its Rust client (Phoenix,
/// which keeps each build's executable name) plays the call from.
const DISCORD_TOO: [&str; 4] = ["DiscordPTB.exe", "DiscordCanary.exe", "DiscordDevelopment.exe", "discord_media.exe"];

/// The executable an app is listed and excluded by: `Discord.exe` for all of Discord's, else its own.
pub fn listed_exe(exe: &str) -> &str {
    if DISCORD_TOO.iter().any(|d| d.eq_ignore_ascii_case(exe)) { DISCORD } else { exe }
}

/// The executables (lowercase) the Exclusions keep out: `Discord.exe` stands for all of Discord's.
pub fn excluded_exes(exclusions: &[String]) -> HashSet<String> {
    let mut exes: HashSet<String> = exclusions.iter().map(|e| e.to_lowercase()).collect();
    if exes.contains(&DISCORD.to_lowercase()) {
        exes.extend(DISCORD_TOO.iter().map(|e| e.to_lowercase()));
    }
    exes
}

/// Whether `pid` runs one of `exes` (lowercase).
fn is_one_of(procs: &HashMap<u32, Proc>, exes: &HashSet<String>, pid: u32) -> bool {
    procs.get(&pid).is_some_and(|p| exes.contains(&p.exe.to_lowercase()))
}

/// Ancestors of `pid`, from parent upwards, stopping on cycle.
fn ancestors(procs: &HashMap<u32, Proc>, pid: u32) -> Vec<u32> {
    let mut list = Vec::new();
    let mut seen = HashSet::from([pid]);
    let mut current = procs.get(&pid).and_then(|p| p.parent);
    while let Some(a) = current {
        if !seen.insert(a) {
            break;
        }
        list.push(a);
        current = procs.get(&a).and_then(|p| p.parent);
    }
    list
}

pub fn choose_roots(procs: &HashMap<u32, Proc>, with_audio: &[u32], excluded: &HashSet<String>) -> Choice {
    let candidates: HashSet<u32> = with_audio.iter().copied().filter(|&p| !is_one_of(procs, excluded, p)).collect();
    let mut include: Vec<u32> = candidates
        .iter()
        .copied()
        .filter(|&p| !ancestors(procs, p).iter().any(|a| candidates.contains(a)))
        .collect();
    include.sort_unstable();

    let mut inseparable = Vec::new();
    for &p in with_audio.iter().filter(|&&p| is_one_of(procs, excluded, p)) {
        if let Some(a) = ancestors(procs, p).into_iter().find(|a| include.contains(a)) {
            inseparable.push((procs[&p].exe.clone(), procs[&a].exe.clone()));
        }
    }
    Choice { include, inseparable }
}

/// The roots of App sound: every process of `exes` (lowercase) with no ancestor of them, sorted,
/// whether it plays or not; a process loopback that includes the tree takes the rest. Any ancestor
/// counts, not only the parent (as in `excluded_root`): an included tree carries every descendant,
/// so a chrome.exe under crashpad under chrome.exe is already in.
pub fn app_roots(procs: &HashMap<u32, Proc>, exes: &HashSet<String>) -> Vec<u32> {
    let mut roots: Vec<u32> = procs
        .values()
        .filter(|p| is_one_of(procs, exes, p.pid))
        .filter(|p| !ancestors(procs, p.pid).into_iter().any(|a| is_one_of(procs, exes, a)))
        .map(|p| p.pid)
        .collect();
    roots.sort_unstable();
    roots
}

pub fn excluded_root(procs: &HashMap<u32, Proc>, excluded: &HashSet<String>) -> ExcludedRoot {
    let roots: Vec<u32> = procs
        .values()
        .filter(|p| is_one_of(procs, excluded, p.pid))
        .filter(|p| !p.parent.is_some_and(|a| is_one_of(procs, excluded, a)))
        .map(|p| p.pid)
        .collect();
    match roots.as_slice() {
        [] => ExcludedRoot::Nothing,
        [one] => ExcludedRoot::One(*one),
        _ => ExcludedRoot::Many,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(list: &[(u32, Option<u32>, &str)]) -> HashMap<u32, Proc> {
        list
            .iter()
            .map(|&(pid, parent, exe)| (pid, Proc { pid, parent, exe: exe.to_string() }))
            .collect()
    }

    fn names(list: &[&str]) -> HashSet<String> {
        list.iter().map(|n| n.to_lowercase()).collect()
    }

    #[test]
    fn include_only_non_excluded() {
        let p = tree(&[(1, None, "explorer.exe"), (10, Some(1), "Spotify.exe"), (20, Some(1), "chrome.exe")]);
        let e = choose_roots(&p, &[10, 20], &names(&["spotify.exe"]));
        assert_eq!(e.include, vec![20]);
        assert!(e.inseparable.is_empty());
    }

    #[test]
    fn child_of_included_does_not_enter_twice() {
        let p = tree(&[(1, None, "explorer.exe"), (30, Some(1), "steam.exe"), (31, Some(30), "jogo.exe")]);
        let e = choose_roots(&p, &[30, 31], &names(&["discord.exe"]));
        assert_eq!(e.include, vec![30]);
    }

    #[test]
    fn excluded_within_included_becomes_warning() {
        let p = tree(&[(1, None, "explorer.exe"), (30, Some(1), "steam.exe"), (32, Some(30), "Discord.exe")]);
        let e = choose_roots(&p, &[30, 32], &names(&["discord.exe"]));
        assert_eq!(e.include, vec![30]);
        assert_eq!(e.inseparable, vec![("Discord.exe".to_string(), "steam.exe".to_string())]);
    }

    #[test]
    fn parent_cycle_does_not_hang() {
        // Reused PID may form apparent cycle.
        let p = tree(&[(5, Some(6), "a.exe"), (6, Some(5), "b.exe")]);
        let e = choose_roots(&p, &[5], &names(&[]));
        assert_eq!(e.include.len(), 1);
    }

    #[test]
    fn excluded_root_single_tree() {
        let p = tree(&[(1, None, "explorer.exe"), (40, Some(1), "Discord.exe"), (41, Some(40), "Discord.exe")]);
        assert_eq!(excluded_root(&p, &names(&["discord.exe"])), ExcludedRoot::One(40));
    }

    #[test]
    fn excluded_root_multiple_trees() {
        let p = tree(&[(1, None, "explorer.exe"), (40, Some(1), "Discord.exe"), (50, Some(1), "Spotify.exe")]);
        assert_eq!(excluded_root(&p, &names(&["discord.exe", "spotify.exe"])), ExcludedRoot::Many);
    }

    #[test]
    fn excluded_root_nothing_running() {
        let p = tree(&[(1, None, "explorer.exe")]);
        assert_eq!(excluded_root(&p, &names(&["discord.exe"])), ExcludedRoot::Nothing);
    }
}
