//! Whether a game is open, for "Only while a game is open". Looks at the
//! window in front every couple of seconds: nothing is injected or hooked, and
//! only the name of its exe is read.

use crate::prelude::*;

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_STYLE, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, WS_CAPTION,
};
use windows::core::{PCWSTR, PWSTR, w};

use crate::clock::{self, SECOND};
use crate::rt::path;
use crate::util::process_path;

/// How long after a game closes it still counts: some restart themselves, and
/// the end of a match is often worth a clip.
const LINGER: i64 = 60 * SECOND;

/// Programs that fill the screen without being games.
const NOT_GAMES: [&str; 36] = [
    "applicationframehost", "arc", "brave", "chrome", "code", "discord", "explorer", "firefox", "kodi", "librewolf",
    "lockapp", "mpc-hc64", "msedge", "mstsc", "obs64", "opera", "opera_gx", "photos", "pirouette", "pirouette-small",
    "plex", "potplayermini64", "powerpnt", "searchhost", "shellexperiencehost", "spotify", "startmenuexperiencehost",
    "steam", "steamwebhelper", "thorium", "video.ui", "vivaldi", "vlc", "wallpaper32", "wallpaper64", "zen",
];

#[derive(Default)]
pub struct GameWatch {
    /// The game that was in front last, and its exe.
    game: Option<(u32, String)>,
    last_seen: Option<i64>,
    /// The last exe that was looked up, and the answer.
    known: Option<(String, bool)>,
}

impl GameWatch {
    /// Whether a game is open. It stays one while it's in the background.
    pub fn playing(&mut self) -> bool {
        let now = clock::now();
        let open = self.game.as_ref().is_some_and(|(pid, exe)| process_path(*pid).as_ref() == Some(exe));
        if !open {
            self.game = None;
        }
        if open || self.look_in_front() {
            self.last_seen = Some(now);
        }
        self.last_seen.is_some_and(|t| now - t < LINGER)
    }

    fn look_in_front(&mut self) -> bool {
        let hwnd = unsafe { GetForegroundWindow() };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == 0 {
            return false;
        }
        let Some(exe) = process_path(pid) else { return false };
        if is_not_a_game(&exe) {
            return false;
        }
        if self.known.as_ref().is_none_or(|(path, _)| *path != exe) {
            self.known = Some((exe.clone(), installed_like_a_game(&exe) || windows_knows_it(&exe)));
        }
        let game = self.known.as_ref().is_some_and(|(_, game)| *game) || fills_the_screen(hwnd);
        if game {
            crate::log!("game: {}", path::file_name(&exe));
            self.game = Some((pid, exe));
        }
        game
    }
}

fn is_not_a_game(exe: &str) -> bool {
    let name = path::file_stem(exe).to_lowercase();
    NOT_GAMES.contains(&name.as_str())
}

/// Steam's folder, and what Unreal Engine calls its games.
fn installed_like_a_game(exe: &str) -> bool {
    let exe = exe.to_lowercase();
    exe.contains(r"\steamapps\common\") || exe.ends_with("-shipping.exe")
}

/// Windows keeps a list of the games it has seen, for its Game Bar.
fn windows_knows_it(exe: &str) -> bool {
    unsafe {
        let mut games = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, w!(r"System\GameConfigStore\Children"), None, KEY_READ, &mut games).is_err() {
            return false;
        }
        let mut found = false;
        for i in 0.. {
            let mut name = [0u16; 64];
            let mut len = name.len() as u32;
            if RegEnumKeyExW(games, i, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None).is_err() {
                break;
            }
            let mut value = [0u16; 1024];
            let mut size = size_of_val(&value) as u32;
            let read = RegGetValueW(
                games,
                PCWSTR(name.as_ptr()),
                w!("MatchedExeFullPath"),
                RRF_RT_REG_SZ,
                None,
                Some(value.as_mut_ptr() as _),
                Some(&mut size),
            );
            if read.is_ok() {
                let len = value.iter().position(|&c| c == 0).unwrap_or(value.len());
                found = String::from_utf16_lossy(&value[..len]).to_lowercase() == exe.to_lowercase();
            }
            if found {
                break;
            }
        }
        let _ = RegCloseKey(games);
        found
    }
}

/// Fullscreen or borderless. A maximized window has a title bar, and leaves
/// room for the taskbar.
fn fills_the_screen(hwnd: windows::Win32::Foundation::HWND) -> bool {
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let mut window = RECT::default();
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let known = GetWindowRect(hwnd, &mut window).is_ok()
            && GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info).as_bool();
        known && style & WS_CAPTION.0 != WS_CAPTION.0 && covers(&window, &info.rcMonitor)
    }
}

fn covers(window: &RECT, screen: &RECT) -> bool {
    window.left <= screen.left && window.top <= screen.top && window.right >= screen.right && window.bottom >= screen.bottom
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn games_are_told_from_other_apps() {
        assert!(is_not_a_game(r"C:\Windows\explorer.exe") && is_not_a_game(r"C:\Program Files\Google\Chrome.exe"));
        assert!(!is_not_a_game(r"C:\Games\cs2.exe"));
        assert!(installed_like_a_game(r"D:\SteamLibrary\steamapps\common\Counter-Strike\cs2.exe"));
        assert!(installed_like_a_game(r"C:\Riot Games\VALORANT\live\VALORANT-Win64-Shipping.exe"));
        assert!(!installed_like_a_game(r"C:\Windows\notepad.exe"));
    }

    #[test]
    fn a_window_has_to_cover_the_whole_screen() {
        let r = |left, top, right, bottom| RECT { left, top, right, bottom };
        let screen = r(1920, 0, 3840, 1080);
        assert!(covers(&screen, &screen));
        assert!(covers(&r(1919, -1, 3841, 1081), &screen));
        assert!(!covers(&r(1920, 0, 3840, 1040), &screen));
        assert!(!covers(&r(0, 0, 1920, 1080), &screen));
    }

    #[test]
    fn a_game_counts_while_it_runs_and_a_little_after() {
        let mut watch = GameWatch::default();
        // This very process stands in for the game.
        let pid = std::process::id();
        watch.game = Some((pid, process_path(pid).unwrap()));
        assert!(watch.playing());
        // Its number now belongs to some other program.
        watch.game = Some((pid, r"C:\gone.exe".into()));
        assert!(watch.playing());
        assert!(watch.game.as_ref().is_none_or(|g| g.1 != r"C:\gone.exe"));
        // Nothing for a long time.
        let mut watch = GameWatch { last_seen: Some(clock::now() - LINGER - SECOND), ..Default::default() };
        if !watch.look_in_front() {
            assert!(!watch.playing());
        }
    }
}
