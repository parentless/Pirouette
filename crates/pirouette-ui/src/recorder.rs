//! What the window needs from the recorder's code and can't reach itself: the
//! recorder is the exe this crate is linked into, so it hands these over.

/// Whether HEVC is any use on this PC.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Hevc {
    /// Not looked at yet.
    #[default]
    Unknown,
    /// The graphics card can't encode it.
    NoEncoder,
    /// It can, but Windows can't play the result.
    NoDecoder,
    Works,
}

/// What the settings can choose from right now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Devices {
    /// Names, in the order the `monitor` setting counts them.
    pub displays: Vec<String>,
    /// (id, name)
    pub outputs: Vec<(String, String)>,
    pub microphones: Vec<(String, String)>,
    /// Whether this Windows can record single apps.
    pub app_capture: bool,
    /// Whether the graphics card can encode HEVC.
    pub hevc_encoder: bool,
}

/// All but `hotkey_name` may take a moment.
#[derive(Clone, Copy)]
pub struct Recorder {
    /// Add or remove the Windows startup entry; says whether that worked.
    pub set_autostart: fn(bool) -> bool,
    /// Have hotkeys work in games that run as administrator, or stop doing so.
    /// Waits for the user to answer Windows' question.
    pub set_admin_games: fn(bool) -> Result<(), String>,
    pub devices: fn() -> Devices,
    /// Exe names of the apps with sound open.
    pub apps_with_audio: fn() -> Vec<String>,
    /// Exe names of everything that's running.
    pub running_apps: fn() -> Vec<String>,
    /// "Ctrl+Alt+F9" for modifier flags and a virtual key code.
    pub hotkey_name: fn(u32, u32) -> String,
    /// Play a .wav file, or the built-in chime for "".
    pub play_sound: fn(&str),
    /// Put a picture on the clipboard: width, height, BGRA rows from the top,
    /// and the PNG file it comes from, if it's one.
    pub copy_picture: fn(u32, u32, &[u8], Option<&[u8]>) -> Result<(), String>,
}

impl Default for Recorder {
    /// Stand-ins, for running the window on its own.
    fn default() -> Self {
        Self {
            set_autostart: |_| false,
            set_admin_games: |_| Err("This only works on Windows".into()),
            devices: Devices::default,
            apps_with_audio: Vec::new,
            running_apps: Vec::new,
            hotkey_name: crate::hotkey::plain_name,
            play_sound: |_| {},
            copy_picture: |_, _, _, _| Err("Copying pictures only works on Windows".into()),
        }
    }
}
