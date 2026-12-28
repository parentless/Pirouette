<p align="center">
  <img src="assets/pirouette-icon.svg" alt="" width="112" height="112">
</p>

<h1 align="center">Pirouette</h1>

<p align="center">
  <b>Press a key, keep the last minute.</b><br>
  An always-on replay recorder for Windows, with a clip library, instant trimming and Discord-sized exports.
</p>

<p align="center">
  <a href="../../releases/latest"><img src="https://img.shields.io/github/v/release/parentless/Pirouette?style=flat-square&label=download&labelColor=170c0f&color=b23340" alt="Download the latest release"></a>
  <a href="../../actions/workflows/build.yml"><img src="https://img.shields.io/github/actions/workflow/status/parentless/Pirouette/build.yml?branch=main&style=flat-square&labelColor=170c0f" alt="Build status"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-b23340?style=flat-square&labelColor=170c0f" alt="MIT license"></a>
</p>

<p align="center">
  <img src="docs/library.webp" alt="The Pirouette window: a sidebar of games, the latest clip large at the top and recent clips below" width="860">
</p>

Pirouette sits in the tray and keeps the last minute of your screen in memory, already encoded by your graphics card. Press **Alt+F10** and that minute is an MP4 on your disk, with no re-encoding. Open the window when you want to browse, trim or share.

## Get it

1. Download **`Pirouette.exe`** from the [latest release](../../releases/latest). It's one file of about 11 MB, with no installer.
2. Run it. Windows may say "Windows protected your PC", because the exe isn't code-signed. Click **More info**, then **Run anyway**.
3. The window opens. Close it whenever you like: Pirouette keeps running in the tray. Windows hides new tray icons behind the **^** arrow; drag it onto the taskbar to keep it in sight.

You need Windows 10 or 11 and a graphics card with a hardware H.264 encoder (NVIDIA, AMD or Intel).

| Press | To |
| --- | --- |
| **Alt+F10** | Save the last minute |
| **Ctrl+Alt+F9** | Start or stop a full recording |
| **Double-click the tray icon** | Open the window |

The shortcuts and the replay length (15 seconds to 20 minutes) can be changed in the settings.

> [!NOTE]
> Pirouette is young and has only run on a few PCs. Its effect on game performance hasn't been measured yet either. If something breaks, please [open an issue](../../issues) and attach `%APPDATA%\pirouette\pirouette.log`.

## Trim it, mix it

<p align="center">
  <img src="docs/editor.webp" alt="The editor: a preview, a timeline with a selected part, and below it a lane with a volume for the game, voice chat and microphone" width="860">
</p>

Click anywhere on the timeline to play from there, and press <kbd>F</kbd> for full screen. Drag the two handles, or press <kbd>I</kbd> and <kbd>O</kbd> while it plays, to trim. The size of the result updates as you go. **Save** replaces the clip and **Save as copy** keeps both.

The picture is never re-encoded, so saving is quick and looks exactly like the original. In return, the start snaps back to the nearest keyframe before it, about one a second.

**Every sound gets a lane.** Turn the game down, your friends up, or your microphone off, and hear it while the clip plays. Sounds that are off aren't left in the saved file. Clips from before, and clips with a single track, have one lane for everything. For one lane each, turn on **Separate tracks** in the settings, and on Windows 11 add apps like your game or Discord.

## Right-click, done

<p align="center">
  <img src="docs/menu.webp" alt="Right-click menu on a clip: Play, Edit, Show in folder, Compress for Discord, Copy file, Delete" width="720">
</p>

**Compress for Discord** gets a clip under the size you pick in the settings: 8, 10, 20, 25, 50 or 100 MB. It starts at 50. If the clip already fits, it's copied as it is. If not, it's re-encoded at the best quality that fits. The sound stays exactly as recorded, unless a long clip needs the room. The picture does lose some quality, and more so for long clips and small sizes, where it gets smaller too. Trimming first helps, and the editor can do both in one go.

**Copy file** puts the clip on the clipboard, ready to paste into a chat. **Delete** moves it to the Recycle Bin.

<details>
<summary><b>Keyboard shortcuts in the window</b></summary>

| Library | | Editor | |
| --- | --- | --- | --- |
| Arrow keys | Pick a clip | <kbd>Space</kbd> | Play or pause |
| <kbd>Enter</kbd> | Play | <kbd>I</kbd> / <kbd>O</kbd> | Set start / end |
| <kbd>E</kbd> | Edit | <kbd>←</kbd> / <kbd>→</kbd> | Small step |
| <kbd>Ctrl</kbd>+<kbd>D</kbd> | Compress for Discord | <kbd>Shift</kbd>+<kbd>←</kbd> / <kbd>→</kbd> | Bigger step |
| <kbd>Ctrl</kbd>+<kbd>C</kbd> | Copy file | <kbd>Esc</kbd> | Back to the library |
| <kbd>Ctrl</kbd>+<kbd>F</kbd> | Search | <kbd>F</kbd> | Full screen |
| <kbd>Delete</kbd> | Move to the Recycle Bin | | |

</details>

## Made to stay out of the way

<p align="center">
  <img src="docs/settings.webp" alt="Settings: save hotkey, replay length, video, audio and more, all on one page" width="860">
</p>

- **The window is optional.** It's the same exe, started a second time as its own process. Close it and it's gone from memory, while the recorder carries on. Double-click the tray icon, or start Pirouette again, to get it back.
- **Starts with your PC, if you like.** **Start with Windows** puts Pirouette in the tray when you sign in. The window stays closed, unless you turn on **Open this window at sign-in**.
- **Nothing in your game.** No overlay and nothing injected. The screen is captured with Windows Desktop Duplication and encoded on the graphics card.
- **As little memory as you like.** Four switches under **Memory** on the Settings page, all off at first: record only while a game is open, keep less spare footage, use less graphics memory, and write the real memory use to the log.
- **You decide who goes first.** **GPU priority** and **Low-impact mode** set how much the recorder gives way to your game.
- **Updates only when you ask.** **Check for updates** downloads the newest release, swaps the exe and restarts. Pirouette doesn't go online otherwise.

## Recording options

- **Hotkeys:** any key with Ctrl, Alt or Shift, like <kbd>Ctrl</kbd>+<kbd>\\</kbd>, even if another app already uses it. Then both apps react.
- **Video:** monitor, resolution, 10 to 360 fps, bitrate, and whether the cursor is drawn.
- **Audio:** system sound from the default or a chosen output, plus a microphone with its own volume. Each can get a separate track. On Windows 11, single apps can too (`Discord: discord.exe`).
- **Clip names:** after the app on screen, like `cs2 2026-12-26 21-14-03.mp4`. That's how the window sorts them by game.
- **Audio trouble:** if a device can't be recorded, a warning sign shows up at the bottom of the window. Click it for what's wrong and how to fix it, and for details to send to someone who helps you.

Everything is on the window's **Settings** page, which the tray menu opens too. Settings and the log live in `%APPDATA%\pirouette\`.

## Build it yourself

You need Windows and [Rust](https://rustup.rs) with the MSVC toolchain:

```powershell
cargo test --workspace
cargo build --release      # target\release\pirouette.exe
```

| Crate | What it does |
| --- | --- |
| `pirouette` (`src/`) | The recorder: capture, encoding, audio, replay buffer, MP4 writer, tray and settings dialog |
| `pirouette-core` | Plain Rust: MP4 reading and lossless trim, clip list, Discord bitrate planning, config |
| `pirouette-media` | Media Foundation: thumbnails, preview, compression |
| `pirouette-ui` | The window, built with [GPUI](https://crates.io/crates/gpui) |

<details>
<summary><b>Working on it from a Mac</b></summary>

The window runs with made-up clips:

```sh
PIROUETTE_DEMO=1 PIROUETTE_DEMO_ART=1 cargo run -p pirouette-ui --example dev
```

Type-check the recorder for Windows:

```sh
cargo check --no-default-features --target x86_64-pc-windows-msvc
```

</details>

Every push to `main` is tested, built and released by [GitHub Actions](.github/workflows/build.yml).

## Credits

Pirouette grew out of [Bufferless](https://github.com/veyzyn/bufferless) by veyzyn (MIT), where the capture, encoding, audio and MP4 writing come from. The window uses the [Inter](https://github.com/rsms/inter) typeface ([SIL Open Font License](crates/pirouette-ui/assets/fonts/OFL.txt)).

The clips in the screenshots are scenes drawn for this page, not footage of the games they're named after.

[MIT](LICENSE)
