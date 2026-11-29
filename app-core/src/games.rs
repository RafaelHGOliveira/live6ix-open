//! Game sources (issues #35, #94): a game that runs as more than one window, as League of Legends's
//! client and match, goes on air as one source; the app captures whichever of its windows comes
//! first in `exes` and is open now, and follows them as they open and close (`app.rs`). Besides the
//! curated table, the games Discord's detectable list knows are found among the running programs.
use crate::platform::Platform;
use crate::protocol::{Game, Inventory, Source, Window};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

/// Discord's public list of detectable games (undocumented: a failed fetch only warns).
pub const DETECTABLE: &str = "https://discord.com/api/v9/applications/detectable";
/// How long a fetched list is used before the next fetch.
const TTL_SECS: u64 = 7 * 24 * 60 * 60;
/// What a Game offers at most: names of executables, and games listed at once.
const MAX_EXES: usize = 8;
const MAX_GAMES: usize = 16;
const NAME_CHARS: usize = 64;

struct Def {
    id: &'static str,
    name: &'static str,
    /// Executables in the order the app prefers their windows: the match before the client.
    exes: &'static [&'static str],
}

/// The exe names come from Riot's install, not checked on a running game yet (issue #37).
const GAMES: &[Def] = &[Def { id: "lol", name: "League of Legends", exes: &["League of Legends.exe", "LeagueClientUx.exe", "LeagueClient.exe"] }];

fn curated(id: &str) -> Option<&'static Def> {
    GAMES.iter().find(|d| d.id == id)
}

/// The window of a game with these `exes` to capture now, if any is open: of the first exe with one,
/// `keep` while it is still among them (two windows of one exe swap places in the z-order), else the
/// first; never `skip`. Exe names compare without case, as on Windows.
fn window<'a, S: AsRef<str>>(exes: &[S], windows: &'a [Window], keep: Option<&str>, skip: Option<&str>) -> Option<&'a Window> {
    exes.iter().find_map(|exe| {
        let mut open = windows.iter().filter(|w| w.exe.eq_ignore_ascii_case(exe.as_ref()) && Some(w.id.as_str()) != skip).peekable();
        let first = open.peek().copied()?;
        Some(open.find(|w| Some(w.id.as_str()) == keep).unwrap_or(first))
    })
}

/// A game that stays chosen while its window is closed: one of the app's own table, or one the
/// inventory lists (a detected game on air keeps its entry through the wait for its next window).
pub fn known(id: &str, inventory: &Inventory) -> bool {
    curated(id).is_some() || inventory.games.iter().any(|g| g.id == id)
}

/// A game's executables, open or not: App sound takes them together (spec #38). A detected game's
/// are the ones its inventory entry lists.
pub fn exes(id: &str, inventory: &Inventory) -> Option<Vec<String>> {
    match curated(id) {
        Some(d) => Some(d.exes.iter().map(|e| e.to_string()).collect()),
        None => inventory.games.iter().find(|g| g.id == id).map(|g| g.exes.clone()),
    }
}

/// The name of the game whose executables are exactly `exes`, for what the Broadcaster reads.
pub fn name_of(exes: &[String]) -> Option<&'static str> {
    GAMES.iter().find(|d| d.exes.iter().copied().eq(exes.iter().map(String::as_str))).map(|d| d.name)
}

/// One game of Discord's list, trimmed: `exes` lowercased with `/` for separators.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub exes: Vec<String>,
}

/// The detectable games, with their executables indexed by name.
#[derive(Default, Debug)]
pub struct Catalog {
    entries: Vec<Entry>,
    /// Lowercase basename -> (entry, the pattern it came from).
    by_base: HashMap<String, Vec<(usize, String)>>,
}

impl Catalog {
    /// The curated table wins: an entry that shares an exe name with it is dropped.
    pub fn new(entries: Vec<Entry>) -> Catalog {
        let own: Vec<String> = GAMES.iter().flat_map(|d| d.exes.iter().map(|e| e.to_ascii_lowercase())).collect();
        let entries: Vec<Entry> = entries.into_iter().filter(|e| !e.exes.iter().any(|x| own.iter().any(|o| o == base(x)))).collect();
        let mut by_base: HashMap<String, Vec<(usize, String)>> = HashMap::new();
        for (i, e) in entries.iter().enumerate() {
            for x in &e.exes {
                by_base.entry(base(x).to_string()).or_default().push((i, x.clone()));
            }
        }
        Catalog { entries, by_base }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

fn normal(text: &str) -> String {
    text.to_lowercase().replace('\\', "/")
}

/// The file name of a pattern or path already `normal`, without Discord's `>` mark.
fn base(pattern: &str) -> &str {
    let last = pattern.rsplit('/').next().unwrap_or(pattern);
    last.strip_prefix('>').unwrap_or(last)
}

/// The lowercase file name of a program's path.
pub fn file_name(path: &str) -> String {
    base(&normal(path)).to_string()
}

/// Whether the Discord exe `pattern` names the program at `path`, as Discord matches: without case
/// or the kind of separator; a `>` pattern the file name only, any other the whole path or its
/// trailing segments (`foo/game.exe` is `C:\G\Foo\game.exe`, not `C:\xfoo\game.exe`).
pub fn matches(pattern: &str, path: &str) -> bool {
    let (pattern, path) = (normal(pattern), normal(path));
    if let Some(name) = pattern.strip_prefix('>') {
        return base(&path) == name;
    }
    path == pattern || path.strip_suffix(pattern.as_str()).is_some_and(|rest| rest.ends_with('/'))
}

/// The games among the programs (full paths, the newest started first), the newest first.
pub fn detect(catalog: &Catalog, programs: &[String]) -> Vec<Game> {
    let mut found: Vec<Game> = Vec::new();
    for path in programs {
        let path = normal(path);
        let Some(candidates) = catalog.by_base.get(base(&path)) else { continue };
        for (i, pattern) in candidates {
            let entry = &catalog.entries[*i];
            if found.iter().any(|g| g.id == entry.id) || !matches(pattern, &path) {
                continue;
            }
            // The pattern that matched goes first: the cut at MAX_EXES never drops it.
            let mut exes: Vec<String> = vec![base(pattern).to_string()];
            for x in &entry.exes {
                let b = base(x).to_string();
                if !exes.contains(&b) && exes.len() < MAX_EXES {
                    exes.push(b);
                }
            }
            found.push(Game { id: entry.id.clone(), name: entry.name.clone(), exes });
        }
    }
    found
}

/// The games with an open window, for the inventory's `games`, the likeliest to be wanted first:
/// the one whose program started last. `programs` are the file names of the running programs, the
/// newest started first, and `detected` the games found among them (`detect`).
pub fn available(windows: &[Window], programs: &[String], detected: &[Game]) -> Vec<Game> {
    let open = |exes: &[String]| window(exes, windows, None, None).is_some();
    let rank = |g: &Game| programs.iter().position(|p| g.exes.iter().any(|e| e.eq_ignore_ascii_case(p))).unwrap_or(usize::MAX);
    let own = GAMES.iter().map(|d| Game { id: d.id.into(), name: d.name.into(), exes: d.exes.iter().map(|e| e.to_string()).collect() });
    let mut listed: Vec<Game> = own.chain(detected.iter().cloned()).filter(|g| open(&g.exes)).collect();
    listed.sort_by_key(rank);
    listed.truncate(MAX_GAMES);
    listed
}

/// What FFmpeg captures for `source` now: a game's window, the source itself when it exists, or
/// None when it is gone (a game with none of its windows open, an unknown game).
pub fn capture(source: &Source, inventory: &Inventory) -> Option<Source> {
    follow(source, inventory, None, None)
}

/// `capture` for a game on air: `keep` is the window it captures (kept among windows of the same
/// exe), `skip` one whose capture just ended while it is still listed (`app.rs`).
pub fn follow(source: &Source, inventory: &Inventory, keep: Option<&Source>, skip: Option<&Source>) -> Option<Source> {
    let id_of = |s: Option<&Source>| match s {
        Some(Source::Window { id }) => Some(id.clone()),
        _ => None,
    };
    match source {
        Source::Game { id } => {
            let exes = exes(id, inventory)?;
            let (keep, skip) = (id_of(keep), id_of(skip));
            window(&exes, &inventory.windows, keep.as_deref(), skip.as_deref()).map(|w| Source::Window { id: w.id.clone() })
        }
        Source::Monitor { index } => inventory.monitors.iter().any(|m| m.index == *index).then(|| source.clone()),
        Source::Window { id } => inventory.windows.iter().any(|w| &w.id == id).then(|| source.clone()),
    }
}

/// Discord's list as it comes; only what `trim` keeps is read.
#[derive(Deserialize)]
struct Raw {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    executables: Vec<RawExe>,
}

#[derive(Deserialize)]
struct RawExe {
    #[serde(default)]
    name: String,
    #[serde(default)]
    os: String,
    #[serde(default)]
    is_launcher: bool,
}

/// What the app keeps of Discord's list: games with a numeric id (1 to 32 digits), a name cut to 64
/// chars, and their Windows executables that are not launchers. Err: not Discord's list.
pub fn trim(discord_json: &str) -> Result<Vec<Entry>, String> {
    let raw: Vec<Raw> = serde_json::from_str(discord_json).map_err(|e| format!("not a list of games: {e}"))?;
    Ok(raw
        .into_iter()
        .filter_map(|r| {
            let name: String = r.name.trim().chars().take(NAME_CHARS).collect();
            let exes: Vec<String> = r.executables.iter().filter(|x| x.os == "win32" && !x.is_launcher).map(|x| normal(&x.name)).filter(|n| (1..=260).contains(&base(n).chars().count())).collect();
            let id_ok = (1..=32).contains(&r.id.len()) && r.id.bytes().all(|b| b.is_ascii_digit());
            (id_ok && !name.is_empty() && !exes.is_empty()).then_some(Entry { id: r.id, name, exes })
        })
        .collect())
}

/// The list on disk: when it was fetched (Unix seconds) and the trimmed games.
#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct Cache {
    pub fetched: u64,
    pub games: Vec<Entry>,
}

/// A corrupt file is no cache.
pub fn load_cache(text: &str) -> Option<Cache> {
    serde_json::from_str(text).ok()
}

pub fn stale(cache: &Cache, now: u64) -> bool {
    now.saturating_sub(cache.fetched) > TTL_SECS
}

async fn fetch(url: &str) -> Result<Vec<Entry>, String> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(30)).build().map_err(|e| e.to_string())?;
    let body = client.get(url).send().await.and_then(|r| r.error_for_status()).map_err(|e| e.without_url().to_string())?.text().await.map_err(|e| e.without_url().to_string())?;
    tokio::task::spawn_blocking(move || trim(&body)).await.map_err(|e| e.to_string())?
}

/// The catalog: the cache at `path` while it is fresh; else Discord's list at `url`, kept in the
/// cache; else (it failed) the stale cache, or nothing. Never logs the list or a program's path.
pub async fn load<P: Platform>(path: &Path, url: &str, now: u64) -> Catalog {
    let file = path.to_path_buf();
    let cached = tokio::task::spawn_blocking(move || std::fs::read_to_string(file).ok().and_then(|t| load_cache(&t))).await.ok().flatten();
    if let Some(c) = cached.as_ref().filter(|c| !stale(c, now)) {
        return Catalog::new(c.games.clone());
    }
    match fetch(url).await {
        Ok(games) => {
            let cache = Cache { fetched: now, games };
            if let Err(e) = keep(path, &cache) {
                P::ui().warn(&format!("Couldn't keep Discord's game list: {e}"));
            }
            Catalog::new(cache.games)
        }
        Err(e) => {
            P::ui().warn(&format!("Couldn't fetch Discord's game list: {e}"));
            Catalog::new(cached.map(|c| c.games).unwrap_or_default())
        }
    }
}

fn keep(path: &Path, cache: &Cache) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string(cache).map_err(std::io::Error::other)?)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::testing::TestPlatform;

    fn win(id: &str, exe: &str) -> Window {
        Window { id: id.into(), title: "League of Legends".into(), exe: exe.into() }
    }

    fn inventory(windows: Vec<Window>) -> Inventory {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/protocol/inventory.json")).unwrap();
        let mut inv: Inventory = serde_json::from_str(&text).unwrap();
        inv.windows = windows;
        inv
    }

    fn lol() -> Source {
        Source::Game { id: "lol".into() }
    }

    #[test]
    fn the_match_wins_over_the_client_and_the_client_comes_back_after_it() {
        let client = win("0x1", "LeagueClientUx.exe");
        let game = win("0x2", "League of Legends.exe");
        let window = |id: &str| Some(Source::Window { id: id.into() });
        assert_eq!(capture(&lol(), &inventory(vec![client.clone()])), window("0x1"));
        assert_eq!(capture(&lol(), &inventory(vec![client.clone(), game.clone()])), window("0x2"));
        assert_eq!(capture(&lol(), &inventory(vec![game])), window("0x2"), "the client closed during the match");
        assert_eq!(capture(&lol(), &inventory(vec![client])), window("0x1"));
        assert_eq!(capture(&lol(), &inventory(vec![win("0x3", "league of legends.EXE")])), window("0x3"), "without case");
    }

    #[test]
    fn a_game_with_no_window_or_unknown_is_gone() {
        assert_eq!(capture(&lol(), &inventory(vec![win("0x1", "notepad.exe")])), None);
        assert_eq!(capture(&Source::Game { id: "other".into() }, &inventory(vec![win("0x1", "LeagueClientUx.exe")])), None);
    }

    #[test]
    fn monitors_and_windows_are_captured_as_they_are_while_they_exist() {
        let inv = inventory(vec![win("0x1", "notepad.exe")]);
        for s in [Source::Monitor { index: 0 }, Source::Window { id: "0x1".into() }] {
            assert_eq!(capture(&s, &inv), Some(s.clone()));
        }
        assert_eq!(capture(&Source::Monitor { index: 3 }, &inv), None);
        assert_eq!(capture(&Source::Window { id: "0x9".into() }, &inv), None);
    }

    #[test]
    fn the_window_on_air_stays_among_two_of_one_exe_and_an_ended_one_is_skipped() {
        let (a, b) = (win("0x1", "LeagueClientUx.exe"), win("0x2", "LeagueClientUx.exe"));
        let window = |id: &str| Source::Window { id: id.into() };
        let inv = inventory(vec![a.clone(), b]);
        assert_eq!(follow(&lol(), &inv, Some(&window("0x2")), None), Some(window("0x2")), "no flip with the z-order");
        assert_eq!(follow(&lol(), &inv, None, None), Some(window("0x1")));
        let ended = inventory(vec![win("0x3", "League of Legends.exe"), a]);
        assert_eq!(follow(&lol(), &ended, Some(&window("0x3")), Some(&window("0x3"))), Some(window("0x1")), "the match still listed after its capture ended");
        assert_eq!(follow(&lol(), &ended, Some(&window("0x1")), None), Some(window("0x3")), "a match beats the client kept");
    }

    #[test]
    fn a_game_is_available_while_any_of_its_windows_is_open() {
        assert_eq!(available(&[win("0x1", "notepad.exe")], &[], &[]), vec![]);
        let lol = vec![Game { id: "lol".into(), name: "League of Legends".into(), exes: vec!["League of Legends.exe".into(), "LeagueClientUx.exe".into(), "LeagueClient.exe".into()] }];
        assert_eq!(available(&[win("0x1", "LeagueClientUx.exe")], &[], &[]), lol);
        assert_eq!(available(&[win("0x2", "League of Legends.exe")], &[], &[]), lol);
    }

    fn entry(id: &str, name: &str, exes: &[&str]) -> Entry {
        Entry { id: id.into(), name: name.into(), exes: exes.iter().map(|e| normal(e)).collect() }
    }

    fn game(id: &str, name: &str, exes: &[&str]) -> Game {
        Game { id: id.into(), name: name.into(), exes: exes.iter().map(|e| e.to_string()).collect() }
    }

    fn paths(list: &[&str]) -> Vec<String> {
        list.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn a_pattern_matches_without_case_or_kind_of_separator_on_segment_boundaries() {
        assert!(matches("wow.exe", r"C:\Games\World of Warcraft\WoW.EXE"));
        assert!(matches("world of warcraft/wow.exe", r"C:\Games\World Of Warcraft\Wow.exe"));
        assert!(matches(r"Foo\game.exe", "c:/g/foo/game.exe"));
        assert!(matches("foo/game.exe", r"C:\G\Foo\game.exe"));
        assert!(!matches("foo/game.exe", r"C:\G\bar\game.exe"));
        assert!(!matches("foo/game.exe", r"C:\xfoo\game.exe"), "not on a segment boundary");
        assert!(!matches("ame.exe", r"C:\G\game.exe"));
        assert!(matches(">wow.exe", r"D:\x\WOW.exe"));
        assert!(!matches(">wow.exe", r"D:\x\notwow.exe"));
        assert!(!matches(">x/wow.exe", r"D:\x\wow.exe"), "a > pattern is the file name only");
    }

    #[test]
    fn detect_finds_the_games_among_programs_newest_first_and_skips_the_rest() {
        let catalog = Catalog::new(vec![entry("1", "Foo", &["foo/game.exe"]), entry("2", "Wow", &[">wow.exe", "wowclassic.exe"])]);
        let programs = paths(&[r"C:\G\bar\game.exe", r"C:\Games\WoW.exe", r"C:\G\Foo\GAME.exe", r"C:\G\Foo2\game.exe"]);
        let found = detect(&catalog, &programs);
        assert_eq!(found, vec![game("2", "Wow", &["wow.exe", "wowclassic.exe"]), game("1", "Foo", &["game.exe"])]);
        assert_eq!(detect(&catalog, &paths(&[r"C:\G\bar\game.exe"])), vec![], "game.exe in another folder");
        assert_eq!(detect(&catalog, &paths(&[r"C:\G\Foo\game.exe", r"D:\Foo\game.exe"])).len(), 1, "a game once");
    }

    #[test]
    fn the_matched_pattern_survives_the_cut_of_exes() {
        let names: Vec<String> = (0..10).map(|i| format!("e{i}.exe")).collect();
        let list: Vec<&str> = names.iter().map(String::as_str).collect();
        let catalog = Catalog::new(vec![entry("1", "Many", &list)]);
        let found = detect(&catalog, &paths(&[r"C:\G\e9.exe"]));
        assert_eq!(found[0].exes.len(), MAX_EXES);
        assert_eq!(found[0].exes[0], "e9.exe");
    }

    #[test]
    fn trim_keeps_numeric_ids_windows_exes_that_are_not_launchers_and_cuts_names() {
        let long = format!("{}🎮{}", "a".repeat(62), "b".repeat(10));
        let long_exe = "e".repeat(300);
        let json = serde_json::json!([
            { "id": "1", "name": "Game", "executables": [
                { "name": "Game.exe", "os": "win32", "is_launcher": false },
                { "name": "launcher.exe", "os": "win32", "is_launcher": true },
                { "name": "game", "os": "darwin", "is_launcher": false },
                { "name": ">Alt\\Game2.exe", "os": "win32" },
                { "name": "foo/", "os": "win32" },
                { "name": ">", "os": "win32" },
                { "name": long_exe, "os": "win32" } ] },
            { "id": "2", "name": "Only a launcher", "executables": [{ "name": "l.exe", "os": "win32", "is_launcher": true }] },
            { "id": "x1", "name": "Bad id", "executables": [{ "name": "b.exe", "os": "win32" }] },
            { "id": "3", "name": long, "executables": [{ "name": "c.exe", "os": "win32" }] },
            { "id": "4", "name": "No executables" }
        ]);
        let kept = trim(&json.to_string()).unwrap();
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0], entry("1", "Game", &["game.exe", ">alt/game2.exe"]));
        assert_eq!(kept[1].name.chars().count(), 64);
        assert!(kept[1].name.contains('🎮'));
        assert!(trim("{}").is_err());
    }

    #[test]
    fn the_curated_table_wins_over_the_list() {
        let catalog = Catalog::new(vec![entry("9", "Not LoL", &["LeagueClient.exe"]), entry("1", "Foo", &["foo.exe"])]);
        assert_eq!(catalog.len(), 1);
        assert!(detect(&catalog, &paths(&[r"C:\Riot\LeagueClient.exe"])).is_empty());
    }

    #[test]
    fn available_lists_detected_games_with_a_window_the_newest_program_first_at_most_16() {
        let foo = game("1", "Foo", &["foo.exe"]);
        let bar = game("2", "Bar", &["bar.exe"]);
        let ghost = game("3", "Ghost", &["ghost.exe"]);
        let windows = [win("0x1", "FOO.exe"), win("0x2", "bar.exe"), win("0x3", "notepad.exe")];
        let detected = [ghost.clone(), foo.clone(), bar.clone()];
        let programs = paths(&["notepad.exe", "bar.exe", "foo.exe", "ghost.exe"]);
        assert_eq!(available(&windows, &programs, &detected), vec![bar.clone(), foo.clone()], "no window, no listing");
        let many: Vec<Game> = (0..20).map(|i| game(&i.to_string(), "G", &["foo.exe"])).collect();
        assert_eq!(available(&windows, &[], &many).len(), 16);
    }

    #[test]
    fn a_detected_game_captures_its_window() {
        let mut inv = inventory(vec![win("0x1", "notepad.exe"), win("0x2", "wow.exe")]);
        inv.games = vec![game("7", "Wow", &["wow.exe"])];
        let source = Source::Game { id: "7".into() };
        assert_eq!(capture(&source, &inv), Some(Source::Window { id: "0x2".into() }));
        inv.windows.pop();
        assert_eq!(capture(&source, &inv), None);
        assert_eq!(exes("7", &inv), Some(vec!["wow.exe".to_string()]));
    }

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("ss-games-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A server that answers 500 at once: a refused loopback connect takes about 2 s on Windows.
    async fn nowhere() -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/detectable", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut tcp, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = tcp.read(&mut buf).await;
                let _ = tcp.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
            }
        });
        url
    }

    fn write_cache(path: &Path, fetched: u64) {
        std::fs::write(path, serde_json::to_string(&Cache { fetched, games: vec![entry("1", "Foo", &["foo.exe"])] }).unwrap()).unwrap();
    }

    #[tokio::test]
    async fn a_fresh_cache_is_used_without_a_fetch_and_a_stale_one_when_the_fetch_fails() {
        let (path, nowhere) = (dir("cache").join("games.json"), nowhere().await);
        write_cache(&path, 1_000);
        assert_eq!(load::<TestPlatform>(&path, &nowhere, 1_000 + TTL_SECS).await.len(), 1, "fresh");
        assert_eq!(load::<TestPlatform>(&path, &nowhere, 1_001 + TTL_SECS).await.len(), 1, "stale, the fetch fails");
        assert!(stale(&load_cache(&std::fs::read_to_string(&path).unwrap()).unwrap(), 1_001 + TTL_SECS), "the stale file stays");
    }

    #[tokio::test]
    async fn a_corrupt_cache_and_a_failed_fetch_give_an_empty_catalog() {
        let (path, nowhere) = (dir("corrupt").join("games.json"), nowhere().await);
        std::fs::write(&path, "{not json").unwrap();
        assert!(load::<TestPlatform>(&path, &nowhere, 5).await.is_empty());
        assert!(load_cache("{not json").is_none());
        assert!(load::<TestPlatform>(&dir("none").join("games.json"), &nowhere, 5).await.is_empty());
    }

    #[tokio::test]
    async fn a_fetch_writes_the_trimmed_cache() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/detectable", listener.local_addr().unwrap());
        let body = serde_json::json!([{ "id": "5", "name": "Foo", "executables": [{ "name": "Foo.exe", "os": "win32" }, { "name": "foo", "os": "linux" }] }]).to_string();
        tokio::spawn(async move {
            let (mut tcp, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = tcp.read(&mut buf).await;
            let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            tcp.write_all(reply.as_bytes()).await.unwrap();
        });
        let path = dir("fetch").join("sub").join("games.json");
        let catalog = load::<TestPlatform>(&path, &url, 42).await;
        assert_eq!(catalog.len(), 1);
        let cache = load_cache(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(cache, Cache { fetched: 42, games: vec![entry("5", "Foo", &["foo.exe"])] });
    }
}
