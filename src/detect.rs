//! Which apps get a track of their own without being asked for: every one that
//! makes sound. There's no list of games to keep up to date, a new one is found
//! as soon as it plays something.
//!
//! A clip's tracks are set up before anyone knows which apps there'll be, so a
//! few are kept free, and an app takes one when it's first heard. It keeps that
//! track until it's closed, or until it has been quiet for so long that the
//! replay buffer has nothing of it, and another app needs the track.

use crate::prelude::*;

use crate::util::Process;

/// How many apps can have such a track at once. The window counts them too
/// (`DETECTED_TRACKS` in pirouette-core).
pub const SLOTS: usize = 6;

/// Programs that pass on the sound of others or record it, which would then be
/// there twice, and Windows' own. Explorer also started nearly every other app,
/// and an app's stream has the sound of everything it started.
const NOT_APPS: [&str; 19] = [
    "applicationframehost", "audiodg", "explorer", "gamebar", "krisp", "medal", "medalencoder", "nvcontainer",
    "nvidia app", "nvidia broadcast", "nvidia overlay", "obs32", "obs64", "rundll32", "shellexperiencehost", "sihost",
    "streamlabs obs", "svchost", "systemsettings",
];
/// The same, for what their names start with.
const NOT_FAMILIES: [&str; 5] = ["audiorepeater", "pirouette", "steelseries", "voicemeeter", "wavelink"];

/// Edge's engine inside other apps, like Teams. It's theirs then.
const WEB_VIEW: &str = "msedgewebview2";

/// Names people know, for exes that are called something else.
const NAMES: [(&str, &str); 38] = [
    ("brave", "Brave"),
    ("chrome", "Chrome"),
    ("cod", "Call of Duty"),
    ("cs2", "CS2"),
    ("csgo", "CS:GO"),
    ("deadbydaylight", "Dead by Daylight"),
    ("discordcanary", "Discord"),
    ("discordptb", "Discord"),
    ("dota2", "Dota 2"),
    ("eldenring", "Elden Ring"),
    ("escapefromtarkov", "Escape from Tarkov"),
    ("fortniteclient", "Fortnite"),
    ("gta5", "GTA V"),
    ("gta5_enhanced", "GTA V"),
    ("javaw", "Minecraft"),
    ("leagueclientux", "League of Legends"),
    ("minecraft.windows", "Minecraft"),
    ("ms-teams", "Teams"),
    ("msedge", "Edge"),
    ("opera_gx", "Opera GX"),
    ("r5apex", "Apex Legends"),
    ("r5apex_dx12", "Apex Legends"),
    ("rainbowsix", "Rainbow Six Siege"),
    ("rainbowsix_be", "Rainbow Six Siege"),
    ("rainbowsix_dx11", "Rainbow Six Siege"),
    ("rainbowsix_vulkan", "Rainbow Six Siege"),
    ("rdr2", "Red Dead Redemption 2"),
    ("robloxplayerbeta", "Roblox"),
    ("rocketleague", "Rocket League"),
    ("rustclient", "Rust"),
    ("steamwebhelper", "Steam"),
    ("teamspeak", "TeamSpeak"),
    ("ts3client_win32", "TeamSpeak"),
    ("ts3client_win64", "TeamSpeak"),
    ("tslgame", "PUBG"),
    ("vlc", "VLC"),
    ("whatsapp.root", "WhatsApp"),
    ("witcher3", "The Witcher 3"),
];

/// What Unreal Engine adds to the names of its games.
const BUILDS: [&str; 3] = ["-win64-shipping", "-wingdk-shipping", "-win32-shipping"];

/// "VALORANT" for "VALORANT-Win64-Shipping.exe".
fn name(exe: &str) -> String {
    let lower = exe.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    let stem = BUILDS.iter().find_map(|b| stem.strip_suffix(b)).unwrap_or(stem);
    if let Some((_, name)) = NAMES.iter().find(|(exe, _)| *exe == stem) {
        return name.to_string();
    }
    // Only ASCII letters changed, so the length is the same.
    let own = &exe[..stem.len()];
    match own.chars().next() {
        Some(first) if own == stem => first.to_uppercase().chain(own.chars().skip(1)).collect(),
        _ => own.to_string(),
    }
}

fn is_no_app(exe: &str) -> bool {
    let lower = exe.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    stem.is_empty() || NOT_APPS.contains(&stem) || NOT_FAMILIES.iter().any(|f| stem.starts_with(f))
}

fn find(pid: u32, processes: &[Process]) -> Option<&Process> {
    processes.iter().find(|p| p.pid == pid && pid != 0)
}

/// What started `pid`, what started that, and so on.
fn started_by(pid: u32, processes: &[Process]) -> impl Iterator<Item = &Process> {
    let above = move |p: &&Process| find(p.parent, processes).filter(|q| q.pid != p.pid);
    // Windows gives numbers of closed processes to new ones, so this could go
    // round in circles.
    core::iter::successors(find(pid, processes).and_then(|p| above(&p)), above).take(32)
}

/// Whether `pid` is one of `roots`, or was started by one.
fn belongs_to(pid: u32, roots: &[u32], processes: &[Process]) -> bool {
    roots.contains(&pid) || started_by(pid, processes).any(|p| roots.contains(&p.pid))
}

/// The name of the app that `process` is part of, if it should have a track.
fn app_of(process: &Process, processes: &[Process]) -> Option<String> {
    let web_view = |p: &Process| p.exe.to_ascii_lowercase().strip_suffix(".exe") == Some(WEB_VIEW);
    let mut app = process;
    if web_view(process) {
        app = started_by(process.pid, processes).find(|p| !web_view(p))?;
    }
    (!is_no_app(&app.exe)).then(|| name(&app.exe))
}

struct App {
    name: String,
    /// The processes of it that have made sound: number and exe.
    processes: Vec<(u32, String)>,
    /// Those of them to record.
    streams: Vec<u32>,
}

/// Who has which of the free tracks.
#[derive(Default)]
pub struct Detected {
    slots: [Option<App>; SLOTS],
}

impl Detected {
    /// The processes to record for a slot.
    pub fn streams(&self, slot: usize) -> &[u32] {
        self.slots[slot].as_ref().map_or(&[], |a| &a.streams)
    }

    /// `playing`: the processes that play sound now. `by_hand`: those that
    /// already have a track because the user said so. `is_empty`: whether the
    /// replay buffer has nothing (any more) on a slot's track.
    ///
    /// Returns the slots that went to another app, and its name.
    pub fn update(
        &mut self,
        playing: &[u32],
        by_hand: &[u32],
        processes: &[Process],
        mut is_empty: impl FnMut(usize) -> bool,
    ) -> Vec<(usize, String)> {
        for (i, slot) in self.slots.iter_mut().enumerate() {
            let Some(app) = slot else { continue };
            app.processes.retain(|(pid, exe)| find(*pid, processes).is_some_and(|p| p.exe == *exe));
            if app.processes.is_empty() && is_empty(i) {
                *slot = None;
            }
        }
        let mut new = Vec::new();
        for p in playing.iter().filter_map(|&pid| find(pid, processes)) {
            if self.slots.iter().flatten().any(|a| a.processes.iter().any(|(pid, _)| *pid == p.pid))
                || belongs_to(p.pid, by_hand, processes)
            {
                continue;
            }
            let Some(name) = app_of(p, processes) else { continue };
            let process = (p.pid, p.exe.clone());
            if let Some(app) = self.slots.iter_mut().flatten().find(|a| a.name == name) {
                app.processes.push(process);
                continue;
            }
            // If none is free, one whose app has been quiet for a while.
            let quiet = |a: &App| !a.processes.iter().any(|(pid, _)| playing.contains(pid));
            let free = self.slots.iter().position(Option::is_none).or_else(|| {
                (0..SLOTS).find(|&i| self.slots[i].as_ref().is_none_or(quiet) && is_empty(i))
            });
            let Some(slot) = free else { continue };
            self.slots[slot] = Some(App { name: name.clone(), processes: vec![process], streams: Vec::new() });
            new.push((slot, name));
        }
        self.choose_streams(by_hand, processes);
        new
    }

    /// A stream has the sound of a process and of everything it started. So
    /// that no sound is on two tracks, or twice on one, leave out processes
    /// that are in another's stream already, and those that started another
    /// app: a game launched from a browser isn't the browser's sound.
    fn choose_streams(&mut self, by_hand: &[u32], processes: &[Process]) {
        let all: Vec<(u32, String)> =
            self.slots.iter().flatten().flat_map(|a| a.processes.iter().map(|(pid, _)| (*pid, a.name.clone()))).collect();
        for app in self.slots.iter_mut().flatten() {
            let own: Vec<u32> = app.processes.iter().map(|(pid, _)| *pid).collect();
            let has_others = |pid: u32| {
                let others = all.iter().filter(|(_, name)| *name != app.name).map(|(other, _)| *other);
                others.chain(by_hand.iter().copied()).any(|other| belongs_to(other, &[pid], processes))
            };
            // Those first: what isn't recorded can't stand in for its children.
            let usable: Vec<u32> = own.into_iter().filter(|&pid| !has_others(pid)).collect();
            let inside = |pid: u32| started_by(pid, processes).any(|p| usable.contains(&p.pid));
            app.streams = usable
                .iter()
                .copied()
                .filter(|&pid| !inside(pid) && !belongs_to(pid, by_hand, processes))
                .collect();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "pid parent exe"
    fn running(list: &[&str]) -> Vec<Process> {
        let process = |line: &&str| {
            let mut words = line.splitn(3, ' ');
            let mut number = || words.next().unwrap().parse().unwrap();
            let (pid, parent) = (number(), number());
            Process { pid, parent, exe: words.next().unwrap().to_string() }
        };
        list.iter().map(process).collect()
    }

    fn names(d: &Detected) -> Vec<&str> {
        d.slots.iter().flatten().map(|a| a.name.as_str()).collect()
    }

    #[test]
    fn apps_get_the_names_people_know() {
        let all = [
            ("VALORANT-Win64-Shipping.exe", "VALORANT"),
            ("RobloxPlayerBeta.exe", "Roblox"),
            ("cs2.exe", "CS2"),
            ("r5apex_dx12.exe", "Apex Legends"),
            ("FortniteClient-Win64-Shipping.exe", "Fortnite"),
            ("Discord.exe", "Discord"),
            ("DiscordPTB.exe", "Discord"),
            ("Spotify.exe", "Spotify"),
            ("palia.exe", "Palia"),
            ("éclair.EXE", "Éclair"),
            ("NoExtension", "NoExtension"),
        ];
        for (exe, wanted) in all {
            assert_eq!(name(exe), wanted, "{exe}");
        }
        assert!(NAMES.is_sorted() && NAMES.iter().all(|(exe, _)| *exe == exe.to_lowercase()));
    }

    #[test]
    fn a_game_is_found_when_it_plays_something() {
        let mut d = Detected::default();
        let all = running(&["1 0 explorer.exe", "10 1 Discord.exe", "11 10 Discord.exe", "20 1 VALORANT-Win64-Shipping.exe"]);
        assert!(d.update(&[], &[], &all, |_| true).is_empty());
        assert_eq!(d.update(&[20, 11], &[], &all, |_| true), [(0, "VALORANT".into()), (1, "Discord".into())]);
        assert_eq!((d.streams(0), d.streams(1), d.streams(2)), (&[20][..], &[11][..], &[][..]));
        // Quiet for a moment: nothing changes.
        assert!(d.update(&[], &[], &all, |_| false).is_empty());
        assert_eq!((d.streams(0), d.streams(1)), (&[20][..], &[11][..]));
    }

    #[test]
    fn a_track_is_only_given_away_once_its_sound_is_gone() {
        let mut d = Detected::default();
        let all = running(&["20 0 cs2.exe", "30 0 Spotify.exe"]);
        d.update(&[20], &[], &all, |_| true);
        // Closed, but still in the buffer: another app takes the next one.
        let all = running(&["30 0 Spotify.exe"]);
        assert_eq!(d.update(&[30], &[], &all, |_| false), [(1, "Spotify".into())]);
        assert_eq!((names(&d), d.streams(0)), (vec!["CS2", "Spotify"], &[][..]));
        // Opened again: the same track.
        let all = running(&["30 0 Spotify.exe", "40 0 cs2.exe"]);
        assert!(d.update(&[30, 40], &[], &all, |_| false).is_empty());
        assert_eq!(d.streams(0), [40]);
        // Closed for long enough.
        let all = running(&["30 0 Spotify.exe"]);
        d.update(&[30], &[], &all, |_| true);
        assert_eq!(names(&d), ["Spotify"]);
        // Its number went to something else.
        d.update(&[], &[], &running(&["30 0 notepad.exe"]), |_| true);
        assert!(names(&d).is_empty());
    }

    #[test]
    fn quiet_apps_make_room() {
        let mut d = Detected::default();
        let mut all: Vec<Process> = (1..=SLOTS as u32).map(|pid| Process { pid, parent: 0, exe: format!("app{pid}.exe") }).collect();
        all.push(Process { pid: 50, parent: 0, exe: "game.exe".into() });
        let apps: Vec<u32> = (1..=SLOTS as u32).collect();
        assert_eq!(d.update(&apps, &[], &all, |_| true).len(), SLOTS);
        // All of them play, or can still be heard in the buffer.
        assert!(d.update(&[&apps[..], &[50]].concat(), &[], &all, |_| true).is_empty());
        assert!(d.update(&[50], &[], &all, |_| false).is_empty());
        assert_eq!(d.update(&[50], &[], &all, |slot| slot == 3), [(3, "Game".into())]);
        assert_eq!(d.streams(3), [50]);
    }

    #[test]
    fn what_passes_on_sound_is_not_an_app() {
        let mut d = Detected::default();
        let all = running(&[
            "1 0 explorer.exe",
            "2 0 voicemeeter8x64.exe",
            "3 0 obs64.exe",
            "4 0 SteelSeriesSonar.exe",
            "5 0 Pirouette.exe",
            "6 0 svchost.exe",
        ]);
        // 7 is gone already, and 0 is Windows' own sounds.
        assert!(d.update(&[0, 1, 2, 3, 4, 5, 6, 7], &[], &all, |_| true).is_empty());
    }

    #[test]
    fn no_sound_is_recorded_twice() {
        // Firefox plays from its main process, which also started Roblox.
        let mut d = Detected::default();
        let all = running(&["10 1 firefox.exe", "11 10 firefox.exe", "20 10 RobloxPlayerBeta.exe"]);
        d.update(&[10, 11], &[], &all, |_| true);
        // The second one is in the first one's stream.
        assert_eq!(d.streams(0), [10]);
        d.update(&[10, 11, 20], &[], &all, |_| true);
        assert_eq!((names(&d), d.streams(0), d.streams(1)), (vec!["Firefox", "Roblox"], &[11][..], &[20][..]));
        // Roblox closed: Firefox is whole again.
        d.update(&[10], &[], &all[..2], |_| true);
        assert_eq!(d.streams(0), [10]);
    }

    #[test]
    fn tracks_added_by_hand_come_first() {
        let mut d = Detected::default();
        let all = running(&["10 1 Discord.exe", "11 10 Discord.exe", "20 1 cs2.exe", "30 1 chrome.exe", "31 30 game.exe"]);
        assert_eq!(d.update(&[11, 20], &[10], &all, |_| true), [(0, "CS2".into())]);
        // Added while it was already found.
        d.update(&[20], &[20], &all, |_| true);
        assert!(d.streams(0).is_empty());
        // Chrome started something that has a track by hand.
        let mut d = Detected::default();
        d.update(&[30], &[31], &all, |_| true);
        assert!(d.streams(0).is_empty());
    }

    #[test]
    fn a_web_view_belongs_to_its_app() {
        let mut d = Detected::default();
        let all = running(&["10 1 ms-teams.exe", "11 10 msedgewebview2.exe", "12 11 msedgewebview2.exe", "13 99 msedgewebview2.exe"]);
        assert_eq!(d.update(&[12, 13], &[], &all, |_| true), [(0, "Teams".into())]);
        assert_eq!(d.streams(0), [12]);
    }

    #[test]
    fn going_round_in_circles_ends() {
        let mut d = Detected::default();
        let all = running(&["10 11 a.exe", "11 10 b.exe", "12 12 c.exe"]);
        d.update(&[10, 11, 12], &[], &all, |_| true);
        assert_eq!(d.streams(2), [12]);
    }
}
