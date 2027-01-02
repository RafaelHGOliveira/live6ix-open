//! Which audio to capture (spec 3.1, the three modes; App sound, spec #38).
use super::tree::{ExcludedRoot, Proc, app_roots, choose_roots, excluded_exes, excluded_root};
use screen_share_core::on_air::{Heard, Sound, cant_isolate};
use std::collections::{HashMap, HashSet};

#[derive(Debug, PartialEq)]
pub enum Mode {
    /// Classic loopback of the default output device.
    Device,
    /// Process loopback excluding this tree root.
    Exclude(u32),
    /// Process loopback including these roots, mixed.
    Include(Vec<u32>),
}

#[derive(Debug, PartialEq)]
pub struct Plan {
    pub mode: Mode,
    pub warnings: Vec<String>,
}

/// The plan for `sound`'s apps (its microphone is captured beside the plan).
pub fn plan(procs: &HashMap<u32, Proc>, with_audio: &[u32], sound: &Sound, process_loopback: bool) -> Plan {
    match &sound.heard {
        Heard::Pc => pc(procs, with_audio, &sound.exclusions, process_loopback),
        Heard::App { exes } => app(procs, with_audio, exes, &sound.exclusions, process_loopback),
    }
}

/// The whole PC's sound minus the Exclusions.
fn pc(procs: &HashMap<u32, Proc>, with_audio: &[u32], exclusions: &[String], process_loopback: bool) -> Plan {
    let excluded = excluded_exes(exclusions);
    let device = Plan { mode: Mode::Device, warnings: Vec::new() };
    if excluded.is_empty() || !process_loopback {
        return device;
    }
    match excluded_root(procs, &excluded) {
        ExcludedRoot::Nothing => device,
        ExcludedRoot::One(root) => Plan { mode: Mode::Exclude(root), warnings: Vec::new() },
        ExcludedRoot::Many => {
            let choice = choose_roots(procs, with_audio, &excluded);
            let warnings = choice
                .inseparable
                .into_iter()
                .map(|(excluded, parent)| format!("{excluded} cannot be separated from {parent}"))
                .collect();
            Plan { mode: Mode::Include(choice.include), warnings }
        }
    }
}

/// A Store app's frame: a window still listed under it (its app's CoreWindow not inside,
/// `inventory::window_exe`) has no sound of its own to isolate.
const FRAME_HOST: &str = "applicationframehost.exe";

/// App sound: a process loopback including every running tree of `exes`. Without process loopback,
/// with none of them running, or with only the frame host to follow, today's sound goes on air
/// instead (the PC minus `exclusions`, as a monitor Source), and the page says so.
fn app(procs: &HashMap<u32, Proc>, with_audio: &[u32], exes: &[String], exclusions: &[String], process_loopback: bool) -> Plan {
    let followed: HashSet<String> = exes.iter().map(|e| e.to_lowercase()).filter(|e| e != FRAME_HOST).collect();
    let roots = if process_loopback { app_roots(procs, &followed) } else { Vec::new() };
    if !roots.is_empty() {
        return Plan { mode: Mode::Include(roots), warnings: Vec::new() };
    }
    let mut fallback = pc(procs, with_audio, exclusions, process_loopback);
    fallback.warnings.insert(0, cant_isolate(exes));
    fallback
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(list: &[(u32, Option<u32>, &str)]) -> HashMap<u32, Proc> {
        list.iter().map(|&(pid, parent, exe)| (pid, Proc { pid, parent, exe: exe.to_string() })).collect()
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    /// The PC's sound minus these Exclusions.
    fn pc(list: &[&str]) -> Sound {
        Sound { heard: Heard::Pc, exclusions: names(list), microphone: false, microphone_device: None }
    }

    /// App sound of these executables, with these Exclusions for the fallback.
    fn app_sound(exes: &[&str], exclusions: &[&str]) -> Sound {
        Sound { heard: Heard::App { exes: names(exes) }, exclusions: names(exclusions), microphone: false, microphone_device: None }
    }

    #[test]
    fn no_exclusions_or_no_process_loopback_is_device_loopback() {
        let p = tree(&[(1, None, "explorer.exe"), (10, Some(1), "Spotify.exe")]);
        assert_eq!(plan(&p, &[10], &pc(&[]), true).mode, Mode::Device);
        assert_eq!(plan(&p, &[10], &pc(&["Spotify.exe"]), false).mode, Mode::Device);
    }

    #[test]
    fn excluded_app_not_running_is_device_loopback() {
        let p = tree(&[(1, None, "explorer.exe")]);
        assert_eq!(plan(&p, &[], &pc(&["Discord.exe"]), true).mode, Mode::Device);
    }

    #[test]
    fn one_tree_is_exclude_mode_on_its_root() {
        let p = tree(&[(1, None, "explorer.exe"), (40, Some(1), "Discord.exe"), (41, Some(40), "Discord.exe")]);
        assert_eq!(plan(&p, &[41], &pc(&["discord.exe"]), true).mode, Mode::Exclude(40));
    }

    #[test]
    fn excluding_discord_excludes_its_other_builds() {
        for exe in ["DiscordPTB.exe", "DiscordCanary.exe", "DiscordDevelopment.exe"] {
            let p = tree(&[(1, None, "explorer.exe"), (40, Some(1), exe), (41, Some(40), exe)]);
            assert_eq!(plan(&p, &[41], &pc(&["Discord.exe"]), true).mode, Mode::Exclude(40), "{exe}");
            assert_eq!(plan(&p, &[41], &pc(&["Spotify.exe"]), true).mode, Mode::Device, "{exe} only goes with Discord.exe");
        }
    }

    #[test]
    fn the_rust_discords_call_stays_out_beside_another_excluded_app() {
        // Two excluded trees: the apps left are included one by one, and the call plays from a child
        // with a name of its own.
        let p = tree(&[
            (1, None, "explorer.exe"),
            (40, Some(1), "Discord.exe"),
            (41, Some(40), "discord_media.exe"),
            (50, Some(1), "Spotify.exe"),
            (60, Some(1), "game.exe"),
        ]);
        let r = plan(&p, &[41, 50, 60], &pc(&["Discord.exe", "Spotify.exe"]), true);
        assert_eq!(r, Plan { mode: Mode::Include(vec![60]), warnings: Vec::new() });
        assert_eq!(plan(&p, &[41, 60], &pc(&["Discord.exe"]), true).mode, Mode::Exclude(40), "one tree, its child with it");
    }

    #[test]
    fn app_sound_includes_every_tree_of_the_executable_once_playing_or_not() {
        let p = tree(&[
            (1, None, "explorer.exe"),
            (20, Some(1), "chrome.exe"),
            (21, Some(20), "chrome.exe"),
            (22, Some(21), "crashpad.exe"),
            (23, Some(22), "chrome.exe"),
            (30, Some(1), "Chrome.exe"),
            (50, Some(1), "Spotify.exe"),
        ]);
        let r = plan(&p, &[21, 50], &app_sound(&["chrome.exe"], &["Spotify.exe"]), true);
        assert_eq!(r, Plan { mode: Mode::Include(vec![20, 30]), warnings: Vec::new() }, "a second instance too; children ride on their root; the Exclusions don't apply");
    }

    #[test]
    fn app_sound_of_several_executables_includes_the_trees_of_each_with_a_child_under_its_root() {
        let p = tree(&[
            (1, None, "explorer.exe"),
            (20, Some(1), "LeagueClient.exe"),
            (21, Some(20), "LeagueClientUx.exe"),
            (22, Some(21), "LeagueClientUxRender.exe"),
            (30, Some(1), "League of Legends.exe"),
            (50, Some(1), "Spotify.exe"),
        ]);
        let r = plan(&p, &[22, 30, 50], &app_sound(&["League of Legends.exe", "LeagueClientUx.exe", "LeagueClient.exe"], &[]), true);
        assert_eq!(r, Plan { mode: Mode::Include(vec![20, 30]), warnings: Vec::new() }, "the client and the match, the client's helpers on its root");
    }

    #[test]
    fn app_sound_with_none_of_it_running_is_todays_sound_with_the_exclusions_and_a_warning() {
        let p = tree(&[(1, None, "explorer.exe"), (40, Some(1), "Discord.exe"), (41, Some(40), "Discord.exe"), (50, Some(1), "Spotify.exe")]);
        let warning = "Couldn't isolate notepad.exe's sound; the whole PC's sound goes on air".to_string();
        let r = plan(&p, &[41, 50], &app_sound(&["notepad.exe"], &["Discord.exe"]), true);
        assert_eq!(r, Plan { mode: Mode::Exclude(40), warnings: vec![warning.clone()] }, "the PC minus the Exclusions, as a monitor Source");
        let r = plan(&p, &[41, 50], &app_sound(&["notepad.exe"], &[]), true);
        assert_eq!(r, Plan { mode: Mode::Device, warnings: vec![warning] }, "no Exclusions: the whole PC");
    }

    #[test]
    fn app_sound_of_the_uwp_frame_host_alone_cant_be_isolated() {
        // A Store app's window whose app isn't inside its frame stays under ApplicationFrameHost.exe
        // (inventory `window_exe`): the frame host plays nothing, so airing it would be silence.
        let p = tree(&[(1, None, "svchost.exe"), (30, Some(1), "ApplicationFrameHost.exe"), (40, Some(1), "Discord.exe")]);
        let r = plan(&p, &[40], &app_sound(&["ApplicationFrameHost.exe"], &["Discord.exe"]), true);
        let warning = "Couldn't isolate ApplicationFrameHost.exe's sound; the whole PC's sound goes on air".to_string();
        assert_eq!(r, Plan { mode: Mode::Exclude(40), warnings: vec![warning] }, "today's sound with the Exclusions, and the warning");
    }

    #[test]
    fn app_sound_without_process_loopback_is_todays_sound_with_a_warning() {
        let p = tree(&[(1, None, "explorer.exe"), (20, Some(1), "chrome.exe"), (40, Some(1), "Discord.exe")]);
        let r = plan(&p, &[20, 40], &app_sound(&["chrome.exe"], &["Discord.exe"]), false);
        let warning = "Couldn't isolate chrome.exe's sound; the whole PC's sound goes on air".to_string();
        assert_eq!(r, Plan { mode: Mode::Device, warnings: vec![warning] }, "device loopback, as today without process loopback");
    }

    #[test]
    fn several_trees_is_include_mode_with_warnings() {
        let p = tree(&[
            (1, None, "explorer.exe"),
            (40, Some(1), "Discord.exe"),
            (50, Some(1), "Spotify.exe"),
            (30, Some(1), "steam.exe"),
            (32, Some(30), "Discord.exe"),
            (60, Some(1), "game.exe"),
        ]);
        let r = plan(&p, &[40, 50, 30, 32, 60], &pc(&["Discord.exe", "Spotify.exe"]), true);
        assert_eq!(r.mode, Mode::Include(vec![30, 60]));
        assert_eq!(r.warnings, vec!["Discord.exe cannot be separated from steam.exe".to_string()]);
    }
}
