//! "Check for updates": ask GitHub for the newest release, download its exe and
//! swap it in for this one. Uses the `curl` that ships with Windows and macOS,
//! so there is no HTTP library to carry. Only runs when the user asks.
//! Nothing in this file touches GPUI.
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::platform;

const RELEASES: &str = "https://github.com/parentless/Pirouette/releases";
/// Far smaller than any real build: catches an error page saved as the exe.
const MIN_EXE: u64 = 500_000;

/// The release this exe was built as; CI sets it. `None` for local builds.
pub const VERSION: Option<&str> = option_env!("PIROUETTE_VERSION");

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(String),
    Installing(String),
    /// The new exe is in place; restarting waits for running jobs.
    Ready,
    Restarting,
    Failed(String),
}

fn parse(v: &str) -> Option<(u32, u32, u32)> {
    let mut parts = v.trim().trim_start_matches('v').split('.').map(|p| p.parse().ok());
    let version = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(version)
}

/// A local build counts as older than every release.
fn newer(latest: &str, current: Option<&str>) -> bool {
    let current = current.and_then(parse).unwrap_or((0, 0, 0));
    parse(latest).is_some_and(|l| l > current)
}

/// "…/releases/tag/v0.0.3" → "0.0.3".
fn version_from_url(url: &str) -> Option<String> {
    let tag = url.trim().rsplit_once("/releases/tag/")?.1;
    parse(tag)?;
    Some(tag.trim_start_matches('v').to_string())
}

fn curl(args: &[&str]) -> Result<String, String> {
    let out = platform::curl()
        .args(["--silent", "--show-error", "--fail", "--proto", "=https", "--proto-redir", "=https"])
        .args(args)
        .output()
        .map_err(|e| format!("Couldn't run curl: {e}"))?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        return Err(why.lines().next().unwrap_or("The download failed").to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The newer version on offer, if there is one.
pub fn check() -> Result<Option<String>, String> {
    // `releases/latest` redirects to the newest tag: no API, no rate limit.
    let sink = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let url = curl(&["--max-time", "20", "-o", sink, "-w", "%{redirect_url}", &format!("{RELEASES}/latest")])?;
    let latest = version_from_url(&url).ok_or("GitHub didn't name a release")?;
    Ok(newer(&latest, VERSION).then_some(latest))
}

fn looks_like_exe(path: &Path) -> bool {
    let mut head = [0u8; 2];
    let read = std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut head));
    read.is_ok() && &head == b"MZ" && std::fs::metadata(path).is_ok_and(|m| m.len() >= MIN_EXE)
}

/// Put `new` where `exe` is. Windows won't overwrite a running exe but will
/// rename it, so the old one is moved aside and removed on a later start.
fn swap(exe: &Path, new: &Path) -> std::io::Result<()> {
    let old = exe.with_extension("old.exe");
    let _ = std::fs::remove_file(&old);
    std::fs::rename(exe, &old)?;
    if let Err(e) = std::fs::rename(new, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(e);
    }
    Ok(())
}

/// Download `version` and swap it in. Returns the exe to restart.
pub fn install(version: &str) -> Result<PathBuf, String> {
    if !platform::CAN_UPDATE {
        return Err("Installing updates only works on Windows".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let new = exe.with_extension("new.exe");
    let url = format!("{RELEASES}/download/v{version}/Pirouette.exe");
    let target = new.to_str().ok_or("Pirouette's folder has a name curl can't take")?;
    let done = curl(&["--location", "--max-time", "600", "-o", target, &url]).and_then(|_| {
        if !looks_like_exe(&new) {
            return Err("The download wasn't a program".into());
        }
        swap(&exe, &new).map_err(|e| format!("Couldn't replace Pirouette.exe: {e}"))
    });
    if done.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    done.map(|()| exe)
}

/// Remove what an earlier update left beside the exe.
pub fn clean_up() {
    if let Ok(exe) = std::env::current_exe() {
        for left in ["old.exe", "new.exe"] {
            let _ = std::fs::remove_file(exe.with_extension(left));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number() {
        assert!(newer("0.0.10", Some("0.0.9")));
        assert!(newer("0.2.0", Some("0.1.7")));
        assert!(!newer("0.0.3", Some("0.0.3")));
        assert!(!newer("0.0.2", Some("0.0.3")));
        assert!(newer("0.0.2", None));
        assert!(!newer("nonsense", None));
    }

    #[test]
    fn version_comes_from_the_redirect() {
        let url = "https://github.com/parentless/Pirouette/releases/tag/v0.0.2\n";
        assert_eq!(version_from_url(url).as_deref(), Some("0.0.2"));
        assert_eq!(version_from_url("https://github.com/parentless/Pirouette/releases"), None);
        assert_eq!(version_from_url(".../releases/tag/v1.2"), None);
    }

    #[test]
    fn swap_moves_the_old_exe_aside() {
        let dir = std::env::temp_dir().join(format!("pirouette-swap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (exe, new) = (dir.join("Pirouette.exe"), dir.join("Pirouette.new.exe"));
        std::fs::write(&exe, "old").unwrap();

        // A missing download leaves the running exe where it was.
        assert!(swap(&exe, &new).is_err());
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "old");

        std::fs::write(&new, "new").unwrap();
        swap(&exe, &new).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(dir.join("Pirouette.old.exe")).unwrap(), "old");
        assert!(!looks_like_exe(&exe));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
