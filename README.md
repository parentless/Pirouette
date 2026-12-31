<p align="center">
  <img src="assets/pirouette-icon.svg" alt="" width="112" height="112">
</p>

<h1 align="center">Pirouette</h1>

<p align="center">
  <b>Press a key, keep the last minute.</b><br>
  An always-on replay recorder for Windows, with a clip library, instant trimming, Discord-sized exports and screenshots.
</p>

<p align="center">
  <a href="../../releases/latest"><img src="https://img.shields.io/github/v/release/parentless/Pirouette?style=flat-square&label=download&labelColor=170c0f&color=b23340" alt="Download the latest release"></a>
  <a href="../../actions/workflows/build.yml"><img src="https://img.shields.io/github/actions/workflow/status/parentless/Pirouette/build.yml?branch=main&style=flat-square&labelColor=170c0f" alt="Build status"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-b23340?style=flat-square&labelColor=170c0f" alt="MIT license"></a>
</p>

<p align="center">
  <img src="docs/library.webp" alt="The Pirouette window: a sidebar with a switch for clips or screenshots and your games, the latest clip large at the top and recent clips below" width="860">
</p>

Pirouette sits in the tray and keeps the last minute of your screen in memory, already encoded by your graphics card. Press **Alt+F10** and that minute is an MP4 on your disk, with no re-encoding. Open the window when you want to browse, trim or share.

## Get it

1. Download **`Pirouette.exe`** from the [latest release](../../releases/latest). It's one file of about 11 MB, with no installer.
2. Run it. Windows may say "Windows protected your PC", because the exe isn't code-signed. Click **More info**, then **Run anyway**.
3. The window opens. Close it whenever you like: Pirouette keeps running in the tray. Windows hides new tray icons behind the **^** arrow; drag it onto the taskbar to keep it in sight.

You need Windows 10 or 11 and a graphics card with a hardware H.264 encoder (NVIDIA, AMD or Intel). HEVC is optional, for cards that can encode it.

| Press | To |
| --- | --- |
| **Alt+F10** | Save the last minute |
| **Ctrl+Alt+F9** | Start or stop a full recording |
| **Alt+F11** | Take a screenshot of the full screen |
| **Alt+F12** | Take a screenshot of the window you're in |
| **Ctrl+Alt+F11** | Pick what to take a screenshot of |
| **Double-click the tray icon** | Open the window |

The shortcuts and the replay length (15 seconds to 20 minutes) can be changed in the settings.

> [!NOTE]
> Pirouette is young and has only run on a few PCs. Its effect on game performance hasn't been measured yet either. If something breaks, please [open an issue](../../issues) and attach `%APPDATA%\pirouette\pirouette.log`.

## Trim it, mix it

<p align="center">
  <img src="docs/editor.webp" alt="The editor: a preview, a timeline with a selected part, and below it a lane with a volume for the game, voice chat and microphone" width="860">
</p>

Click anywhere on the timeline to play from there, and press <kbd>F</kbd> for full screen. Drag the two handles, or press <kbd>I</kbd> and <kbd>O</kbd> while it plays, to trim. The size of the result updates as you go. **Save** replaces the clip and **Save as copy** keeps both.

The picture there is a light preview, so the clip itself looks smoother and sharper. To see it at its best in Pirouette too, turn on **Full quality playback** under **Settings > Performance**. Your graphics card then does the work.

The picture is never re-encoded, so saving is quick and looks exactly like the original. In return, the start snaps back to the nearest keyframe before it, about one a second.

**Every sound gets a lane.** Turn the game down, your friends up, or your microphone off, and hear it while the clip plays. Sounds that are off aren't left in the saved file. On Windows 11 you don't set anything up: your game, Discord, music, or any other app gets its own lane as soon as it makes sound, and only in clips where it can be heard. Clips from before, and clips with a single track, have one lane for everything.

## Right-click, done

<p align="center">
  <img src="docs/menu.webp" alt="Right-click menu on a clip: Play, Edit, Show in folder, Compress, Compress to with a menu of sizes next to it, Copy file, Delete" width="720">
</p>

**Compress** makes a copy as close as it can get to the size you pick in the settings, and never over it: 8, 10, 15, 20, 25, 50 or 100 MB. It starts at 50. **Compress to** lets you pick another size for just this clip. If the first pass comes out too small or too big, it takes another, up to four in all, so no quality is given away. Only a clip where little happens can end up smaller, when more wouldn't make a difference. If the clip already fits, it's copied as it is. If not, or if it's an HEVC clip that Discord may not play, it's re-encoded to H.264 at the best quality that fits. Your graphics card does all of it if it can, from reading the clip to writing the new one. The sound stays exactly as recorded, unless a long clip needs the room. The picture does lose some quality, and more so for long clips and small sizes, where it gets smaller too. Trimming first helps, and the editor can do both in one go.

**Copy file** puts the clip on the clipboard, ready to paste into a chat. **Delete** moves it to the Recycle Bin without asking, and <kbd>Ctrl</kbd>+<kbd>Z</kbd> brings it straight back.

**Several at once:** click one, then hold <kbd>Shift</kbd> and click another to pick everything in between. <kbd>Ctrl</kbd> and a click adds one or takes it out again. Then press <kbd>Delete</kbd>, or use the line at the bottom, a right-click, or drag them down. It works the same for screenshots.

## Screenshots, too

<p align="center">
  <img src="docs/pick.webp" alt="Picking a part of a game: the screen is frozen and dark, except for a box with handles, its size in pixels, that it was copied, and the buttons Save, Copy and Close" width="860">
</p>

The full screen and the window you're in are saved the moment you press their keys. **Pick** freezes the screen instead: click a window, or drag a box over any part. The box stays, so you can move it, pull its handles, or nudge it with the arrow keys (<kbd>Shift</kbd> resizes it) until it's just right. <kbd>Enter</kbd> or a double-click saves it, <kbd>Ctrl</kbd>+<kbd>C</kbd> only copies it, without making a file, and <kbd>Esc</kbd> cancels. The picture is taken before anything shows up on the screen, so this works over full-screen games as well. An online game goes on behind it, though.

<p align="center">
  <img src="docs/screenshots.webp" alt="The switch set to Screenshots: pictures of games, a window and parts of the screen, each in its own shape, with a right-click menu: Edit, Open in default app, Copy picture, Show in folder, Delete" width="860">
</p>

**Auto-copy** puts every screenshot on the clipboard, ready to paste. With **Pick** that happens as soon as you let go of the box, and again when you change it, so you don't have to save anything. It's on at first. **If you only want to paste them,** turn off **Save to this PC** under **Settings > Screenshots**: they're copied and no file is made. For just one, use **Pick** and then <kbd>Ctrl</kbd>+<kbd>C</kbd>, or <kbd>Ctrl</kbd>+<kbd>S</kbd> to save one after all. Otherwise the files go to `Pictures\Pirouette`, and into the window: the **Clips | Screenshots** switch at the top left goes from one to the other and stays with the game you picked. You can show just the full screens, windows or areas. Under **Settings > Screenshots** you can change the keys and the folder, switch from PNG to smaller JPG files, turn off Auto-copy or the sound, include the mouse cursor, or turn it all off, which frees the keys for other apps.

<p align="center">
  <img src="docs/draw.webp" alt="A screenshot open in the editor with a yellow circle, a red arrow, words and a green box drawn on it. Below it are the tools, six colours, three sizes, undo and redo, and the buttons Cancel, Save as copy and Save" width="860">
</p>

**Double-click a screenshot to draw on it.** There's a pen, an arrow, a box and text, in six colours and three sizes. Turn the mouse wheel to zoom in and out, and drag to move around, or with the right button while you draw. Click words with the text tool to change them. <kbd>Ctrl</kbd>+<kbd>Z</kbd> goes back as far as you like. **Save as copy** keeps both, and **Save** replaces the screenshot, with the old one in the Recycle Bin. If you leave with a drawing that isn't saved, it asks first.

## Deleted isn't gone yet

<p align="center">
  <img src="docs/deleted.webp" alt="The drawer with deleted clips, open over the clips: their size and when they were deleted, a Restore button on one of them, and at the bottom how many there are and Delete all" width="860">
</p>

Once something is deleted, a small line at the bottom says how many. Click it, or pull it up, and a drawer slides over the page with your clips that are in the Windows Recycle Bin, the newest deletion first, and how much space they take. Screenshots have a drawer of their own, and with a game picked it's only about that game. Hover one to restore it or to delete it for good, or clear them all at once. To delete a clip or screenshot you can also drag it: the bottom of the window is then the place to drop it.

Deleting for good always asks first, because it can't be undone. Only what came from your clips and screenshots folders is listed or deleted here. Everything else in the Recycle Bin is left alone.

<details>
<summary><b>Keyboard shortcuts in the window</b></summary>

| Library | | Editor | |
| --- | --- | --- | --- |
| Arrow keys | Pick a clip | <kbd>Space</kbd> | Play or pause |
| <kbd>Enter</kbd> | Play | <kbd>I</kbd> / <kbd>O</kbd> | Set start / end |
| <kbd>E</kbd> | Edit | <kbd>←</kbd> / <kbd>→</kbd> | Small step |
| <kbd>Ctrl</kbd>+<kbd>D</kbd> | Compress | <kbd>Shift</kbd>+<kbd>←</kbd> / <kbd>→</kbd> | Bigger step |
| <kbd>Ctrl</kbd>+<kbd>C</kbd> | Copy file | <kbd>Esc</kbd> | Back to the library |
| <kbd>Ctrl</kbd>+<kbd>F</kbd> | Search | <kbd>F</kbd> | Full screen |
| <kbd>Delete</kbd> | Move to the Recycle Bin | | |
| <kbd>Ctrl</kbd>+<kbd>Z</kbd> | Undo a delete, and the ones before it | | |
| <kbd>Shift</kbd>+arrow keys | Pick several | | |

With **Screenshots**, <kbd>Enter</kbd> or <kbd>E</kbd> opens the one you picked to draw on it, and <kbd>Ctrl</kbd>+<kbd>C</kbd> copies the picture itself. While drawing, <kbd>V</kbd> is for moving around, <kbd>P</kbd>, <kbd>A</kbd>, <kbd>B</kbd> and <kbd>T</kbd> are the pen, arrow, box and text, <kbd>Ctrl</kbd>+<kbd>Z</kbd> undoes, <kbd>Ctrl</kbd>+<kbd>Y</kbd> redoes, and <kbd>Esc</kbd> goes back.

With the drawer open and a deleted one picked, <kbd>Enter</kbd> restores it, and <kbd>Delete</kbd> twice deletes it for good. <kbd>Esc</kbd> closes the drawer.

</details>

## Made to stay out of the way

<p align="center">
  <img src="docs/settings.webp" alt="The Video tab of the settings: display, resolution, frame rate, format and bitrate" width="860">
</p>

- **The window is optional.** It's the same exe, started a second time as its own process. Close it and it's gone from memory, while the recorder carries on. Double-click the tray icon, or start Pirouette again, to get it back.
- **Starts with your PC, if you like.** **Start with Windows** puts Pirouette in the tray when you sign in. The window stays closed, unless you turn on **Open this window at sign-in**.
- **Nothing in your game.** No overlay and nothing injected. Only picking a screenshot covers the screen, until you save or cancel. The screen is captured with Windows Desktop Duplication and encoded on the graphics card.
- **A lid on memory.** A long replay holds about 500 MB of video in memory. The older part waits on disk.
- **As little memory as you like.** Four switches under **Settings > Performance**, all off at first: record only while a game is open, keep less spare footage, use less graphics memory, and write the real memory use to the log.
- **You decide who goes first.** **GPU priority** and **Low-impact mode** set how much the recorder gives way to your game.
- **Updates only when you ask.** **Check for updates** downloads the newest release, swaps the exe and restarts. Pirouette doesn't go online otherwise.

## Why it works this way

A replay recorder runs all the time, for the few moments you want to keep. So every choice here follows one rule: **do as little as possible while you play, and never touch the game.**

| What Pirouette does | Instead of | Why |
| --- | --- | --- |
| Keeps the replay in **memory** | Writing it to disk all the time | At 20 Mbps, constant recording writes about 9 GB an hour, nearly all of it thrown away. In memory, no video is written until you save. |
| Keeps it **encoded** | Keeping raw pictures | A minute of raw 1080p at 60 fps is about 11 GB. Encoded at 20 Mbps it's about 150 MB. |
| Keeps it in **normal memory** | Graphics memory | Games need their graphics memory for textures, and the encoded video has to leave the card to become a file anyway. |
| Encodes on the **graphics card's video encoder** | The processor | That's a separate part of the card, made for this. Your processor has little to do with it. |
| Copies the screen with **Desktop Duplication** | Hooking into the game | It's a normal Windows feature. Nothing runs inside the game, so there's nothing in there to crash it. |
| Saves and trims by **copying** the video | Encoding it again | It's quick, and not a pixel changes. Only Compress encodes again, because it has to. |

**Memory isn't free, so there's a limit.** A minute fits easily. Twenty minutes at 20 Mbps would take about 3 GB, and that's memory your game may want. So Pirouette holds about 500 MB of video in memory, and the older part of a longer replay moves to temporary files. They're written in the background, a chunk at a time, at the lowest disk priority, and they delete themselves. At 20 Mbps, replays of up to about four minutes never touch the disk. And if the disk is nearly full, the video stays in memory after all.

**Calm scenes take less.** The bitrate you pick is what fast scenes get. In a menu or a quiet corner there's little to describe, so the encoder may spend less once the picture is already very good. Not every graphics driver supports this. Where it doesn't work, the bitrate stays the same all the time.

**H.264 first, HEVC if you want it.** H.264 plays on practically everything, and a clip is only worth something if your friends can watch it. HEVC needs less space for the same picture, so it's there under **Video format**. The catch is playing it: Windows needs Microsoft's [HEVC Video Extensions](https://apps.microsoft.com/detail/9nmzlz57r3t7), a small paid download, and some apps and websites don't play it at all. Pirouette uses your graphics card to encode it and Windows to play it, rather than bringing a decoder of its own: that keeps the exe small, and the graphics card can do the work.

**What this costs.** Memory is quick but forgetful: if the PC crashes or loses power, the replay is gone. And a clip starts at a keyframe, so it can be up to a second longer than you asked for.

## Recording options

- **Hotkeys:** any key with Ctrl, Alt or Shift, like <kbd>Ctrl</kbd>+<kbd>\\</kbd>, even if another app already uses it or blocks it. Then both apps react. Holding <kbd>Shift</kbd> as well, to run in a game, doesn't get in the way.
- **Games that run as administrator:** Windows keeps your keys from other apps there. A hotkey that's only Pirouette's still works, but one that another app has too doesn't. **Settings > Saving > Work in games that run as administrator** fixes that. Windows asks for permission once, and puts a small listener in Program Files that hears your hotkeys and nothing else. Pirouette itself stays a normal app. If a hotkey may not work in the game you're in, Pirouette tells you.
- **Video:** monitor, resolution, 10 to 360 fps, H.264 or HEVC, bitrate, and whether the cursor is drawn.
- **Audio:** system sound from the default or a chosen output (if the default is silent and another output isn't, Pirouette records that one too), plus a microphone with its own volume. If your voice is only on one side of it, like with many audio interfaces, it still goes to both ears. Each gets a separate track, unless you turn off **Separate tracks**. On Windows 11, so does every app that makes sound, up to six at once. They're looked for every two seconds, so the very first moment of an app's sound may only be on the main track. Programs that pass on the sound of others, like Voicemeeter or OBS, are left out. You can also add tracks yourself, to put several apps on one (`Voice: discord.exe, ts3client.exe`). An app that's closed is left out of the clip.
- **Clip names:** after the app on screen, like `cs2 2026-12-26 21-14-03.mp4`. That's how the window sorts them by game.
- **Audio trouble:** if a device can't be recorded, a warning sign shows up at the bottom of the window. Click it for what's wrong and how to fix it, and for details to send to someone who helps you.

Everything is on the window's **Settings** page, which the tray menu opens too. Under **App** you can swap the red for blue, white, or any colour you like. Settings and the log live in `%APPDATA%\pirouette\`.

Two more are only in `config.toml` there:

| Setting | At first | What it does |
| --- | --- | --- |
| `replay_memory_mb` | `500` | How much video a long replay holds in memory before the rest goes to disk. At least 100. |
| `steady_bitrate` | `false` | `true` uses the same bitrate all the time, also for calm scenes. |

## Build it yourself

You need Windows and [Rust](https://rustup.rs) with the MSVC toolchain:

```powershell
cargo test --workspace
cargo build --release      # target\release\pirouette.exe
```

| Crate | What it does |
| --- | --- |
| `pirouette` (`src/`) | The recorder: capture, encoding, audio, replay buffer, MP4 writer, screenshots, tray and settings dialog |
| `pirouette-core` | Plain Rust: MP4 reading and lossless trim, clip and screenshot lists, Discord bitrate planning, config |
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
