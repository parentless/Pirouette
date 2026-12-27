<p align="center">
  <img src="assets/pirouette-icon.svg" alt="Pirouette icon" width="96" height="96">
</p>

<h1 align="center">Pirouette</h1>

<p align="center">
  An always-on replay buffer for Windows, with a clip library, a lossless trim editor and one-click Discord compression. One exe.
</p>

---

Pirouette keeps the last minute (up to 20) of your screen in RAM, already encoded by your GPU's hardware video encoder. Press **Alt+F10** and it's saved as an MP4 in milliseconds, with no re-encode. Double-click the tray icon to browse, trim and shrink your clips.

> [!NOTE]
> Early software. It builds in CI, but the Windows-specific parts (capture, audio, thumbnails, compression) have not been verified on real hardware yet. Expect rough edges, and please file bugs.

## Download

Get **`Pirouette.exe`** from the [latest release](../../releases/latest) and run it. There's no installer. It sits in the tray (Windows hides new icons behind the **^** arrow; drag it onto the taskbar to keep it visible).

The exe isn't code-signed, so Windows may say "Windows protected your PC". Click **More info**, then **Run anyway**.

## One exe, two modes

`Pirouette.exe` is the recorder: a small tray app that does the capturing. **Open Pirouette** (tray menu, or double-click the icon) starts the same exe again as `Pirouette.exe --ui`, which shows the window. Closing the window ends that second process, so the window uses no memory while you play. The recorder keeps running.

The window never opens by itself: Pirouette starts silently in the tray, also when it starts with Windows. Turn on **Open this window on start** (Settings tab, or the recorder's settings) if you want it to open every time.

## Features

**Recorder**
- Replay buffer (**Alt+F10**) and full recordings (**Ctrl+Alt+F9**), both to MP4.
- Hardware H.264 through Media Foundation (NVIDIA, AMD, Intel). No overlay, no game hooks; capture uses Windows Desktop Duplication.
- Clips are named after the app on screen (`cs2 2026-12-16 21-14-03.mp4`).
- Choose monitor, resolution, frame rate (up to 360), bitrate, replay length (15 s to 20 min) and whether the cursor is drawn.
- Audio: system loopback (default or a chosen output), microphone with gain, optional separate tracks, and per-app tracks on Windows 11 (`Discord: discord.exe`).
- Audio problems (like a device another app has locked) show in the tray tooltip instead of silently recording silence.
- Game-impact options: **GPU priority** (low / normal / high) and **Low-impact mode**. They exist to keep capture from competing with your game. They have not been benchmarked yet, so measure with PresentMon if input latency matters to you.

**Window**
- Clip library with thumbnails and length badges, a sidebar that filters by game, and search (Ctrl+F). Your latest clip sits large at the top.
- Right-click a clip: Play, Edit, Show in folder, **Compress for Discord**, Copy file, Delete (to the Recycle Bin).
- Trim editor: preview, timeline with draggable start/end handles, live size estimate. Save over the original or **Save as copy**. The start snaps back to the previous keyframe (one a second in a moving picture), which is what makes trimming lossless and instant.
- **Compress for Discord (50 MB):** copies the file as-is if it already fits; otherwise re-encodes at the best quality that fits and verifies the size. Shrinking a video to a size budget is not lossless, and the app says so.
- Performance settings, and a button to open the full native settings (hotkeys, audio routing, folders).
- **Updates:** Settings → Check for updates. It downloads the newest release, swaps the exe and restarts. It only looks when you press the button.

Settings and logs live in `%APPDATA%\pirouette\`. Settings from the older `bufferless` folder are copied on first run.

## Build from source

Windows 10/11 and Rust (MSVC toolchain):

```powershell
cargo test --workspace
cargo build --release      # target\release\pirouette.exe (released as Pirouette.exe)
```

The window is built with [GPUI](https://crates.io/crates/gpui). On macOS you can develop it with demo data: `PIROUETTE_DEMO=1 cargo run -p pirouette-ui --example dev`. To type-check just the recorder from a non-Windows machine: `cargo check --no-default-features --target x86_64-pc-windows-msvc`.

| Crate | What it does |
| --- | --- |
| `pirouette` (`src/`) | Tray recorder: capture, encoding, audio, ring buffer, MP4 writer, settings dialog |
| `pirouette-core` | Pure Rust: MP4 probing and lossless trim, clip index, Discord bitrate planning, config |
| `pirouette-media` | Media Foundation: thumbnails, frame preview, compression |
| `pirouette-ui` | The GPUI window |

## Credits and license

Pirouette is built on [Bufferless](https://github.com/veyzyn/bufferless) by veyzyn (MIT): the capture, encoding, audio and MP4 writer come from there. [MIT](LICENSE).

The window uses the [Inter](https://github.com/rsms/inter) typeface under the SIL Open Font License ([OFL.txt](crates/pirouette-ui/assets/fonts/OFL.txt)).
