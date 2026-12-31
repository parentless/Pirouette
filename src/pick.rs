//! The frozen screen a part of a screenshot is picked on: a window over the
//! whole display that shows the picture that was already taken. What happens
//! under the mouse is decided in select.rs, and drawn in overlay.rs.
//!
//! It works over fullscreen games because the picture comes first. One that has
//! the display to itself may minimize when this window shows up, and is brought
//! back afterwards.

use crate::prelude::*;

use core::sync::atomic::{AtomicUsize, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_F4, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

use crate::clock::{self, SECOND};
use crate::dib::Dib;
use crate::log;
use crate::overlay::{self, Action, Overlay, Tone, px};
use crate::picture::{Area, Picture, scale_point};
use crate::select::{Kind, Selection, Spot};

const CLASS: PCWSTR = w!("Pirouette.Pick");

// Windows tells the window procedure about these directly, which passes them on
// so that the loop below is the only one with the state.
const WM_LOST_FOCUS: u32 = WM_APP + 1;
const WM_NEW_MODE: u32 = WM_APP + 2;
const WM_CANCEL: u32 = WM_APP + 3;

/// A game that's pushed aside can fight for the focus for a moment.
const SETTLES_WITHIN: i64 = SECOND * 7 / 10;

/// The window while it's open. One picker is enough.
static OPEN: AtomicUsize = AtomicUsize::new(0);
/// In place of the window while it's opening or closing. Never send this one a
/// message: to Windows, -1 means every window there is.
const BUSY: usize = usize::MAX;

/// Close it, if it's open. Returns whether it was, or is about to be.
pub fn cancel() -> bool {
    match OPEN.load(Ordering::Acquire) {
        0 => false,
        BUSY => true,
        hwnd => unsafe { PostMessageW(Some(HWND(hwnd as _)), WM_CANCEL, WPARAM(0), LPARAM(0)) }.is_ok(),
    }
}

/// What to do with what was picked.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Then {
    Save,
    /// Onto the clipboard, without a file.
    Copy,
}

/// Copies a part of the picture, and says whether that worked.
pub type CopyPart<'a> = &'a dyn Fn(Area) -> bool;

/// Show `picture`, which was taken of `place` on the desktop, and let the user
/// pick a part of it or one of the `windows`. None if they'd rather not.
/// `usual` is what happens to it, unless they choose otherwise. `auto_copy` gets
/// the box each time it's let go of. `front` is the window that
/// gets the focus back.
pub fn run(
    picture: &Picture,
    place: Area,
    windows: Vec<Area>,
    adjust: bool,
    accent: u32,
    usual: Then,
    auto_copy: Option<CopyPart>,
    front: HWND,
) -> Option<(Area, Kind, Then)> {
    // Taken until there's a window, so a second press can't start another.
    if OPEN.compare_exchange(0, BUSY, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return None;
    }
    let was_minimized = unsafe { IsIconic(front) }.as_bool();
    let result = Picker::open(picture, place, windows, adjust, accent, usual).map(|mut p| {
        p.auto_copy = auto_copy;
        OPEN.store(p.hwnd.0 as usize, Ordering::Release);
        let result = p.run();
        OPEN.store(BUSY, Ordering::Release);
        unsafe {
            // While this window still has the focus, it may give it away.
            if !p.lost && IsWindow(Some(front)).as_bool() {
                if IsIconic(front).as_bool() && !was_minimized {
                    let _ = ShowWindowAsync(front, SW_RESTORE);
                }
                let _ = SetForegroundWindow(front);
            }
        }
        result
    });
    OPEN.store(0, Ordering::Release);
    result.unwrap_or_else(|e| {
        log!("can't show the screen to pick from: {e}");
        None
    })
}

/// The picture at the size it's shown.
struct Stage {
    bright: Picture,
    dim: Picture,
    canvas: Dib,
}

impl Stage {
    fn new(picture: &Picture, size: (i32, i32)) -> Result<Self> {
        let bright = picture.resized(size);
        let dim = overlay::dimmed(&bright);
        let canvas = Dib::new(bright.width as i32, bright.height as i32)?;
        Ok(Self { bright, dim, canvas })
    }
}

struct Fonts {
    dc: HDC,
    normal: HFONT,
    small: HFONT,
}

impl Fonts {
    fn new(dpi: i32) -> Self {
        let font = |height: i32, weight: i32| unsafe {
            CreateFontW(
                -height, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY, 0, w!("Segoe UI"),
            )
        };
        let dc = unsafe { CreateCompatibleDC(None) };
        Self { dc, normal: font(px(13, dpi), 600), small: font(px(12, dpi), 400) }
    }

    fn of(&self, tone: Tone) -> HFONT {
        if tone.is_small() { self.small } else { self.normal }
    }

    fn measure(&self, text: &str, tone: Tone) -> (i32, i32) {
        let text: Vec<u16> = text.encode_utf16().collect();
        let mut size = SIZE::default();
        unsafe {
            let before = SelectObject(self.dc, self.of(tone).into());
            let _ = GetTextExtentPoint32W(self.dc, &text, &mut size);
            SelectObject(self.dc, before);
        }
        (size.cx, size.cy)
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.normal.into());
            let _ = DeleteObject(self.small.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

enum Step {
    Go,
    Cancel,
    Done(Then),
}

struct Picker<'a> {
    hwnd: HWND,
    picture: &'a Picture,
    selection: Selection,
    stage: Stage,
    fonts: Fonts,
    dpi: i32,
    accent: u32,
    shown: Overlay,
    /// The button under the pointer, and the one that was pressed.
    over: Option<Action>,
    pressed: Option<Action>,
    opened: i64,
    /// How often the focus was taken back.
    retaken: u32,
    /// Another window has it now, because the user wanted that.
    lost: bool,
    /// What Enter and the like do.
    usual: Then,
    auto_copy: Option<CopyPart<'a>>,
    /// The part that's on the clipboard.
    copied: Option<Area>,
}

impl<'a> Picker<'a> {
    fn open(picture: &'a Picture, place: Area, windows: Vec<Area>, adjust: bool, accent: u32, usual: Then) -> Result<Self> {
        let hwnd = unsafe {
            let instance = GetModuleHandleW(None)?.into();
            let class = WNDCLASSW {
                style: CS_DBLCLKS,
                lpfnWndProc: Some(wndproc),
                hInstance: instance,
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassW(&class); // fails the second time, which is fine
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                CLASS,
                w!("Pirouette"),
                WS_POPUP,
                place.left,
                place.top,
                place.width(),
                place.height(),
                None,
                None,
                Some(instance),
                None,
            )?
        };
        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96) as i32;
        let stage = match Stage::new(picture, client_size(hwnd)) {
            Ok(stage) => stage,
            Err(e) => {
                let _ = unsafe { DestroyWindow(hwnd) };
                return Err(e);
            }
        };
        let mut p = Self {
            hwnd,
            picture,
            selection: Selection::new(picture.size(), windows, adjust),
            stage,
            fonts: Fonts::new(dpi),
            dpi,
            accent,
            shown: Overlay::default(),
            over: None,
            pressed: None,
            opened: clock::now(),
            retaken: 0,
            lost: false,
            usual,
            auto_copy: None,
            copied: None,
        };
        p.shown = p.layout();
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            // Before anything else happens, so there's no empty window to see.
            p.paint();
            take_focus(hwnd);
            // A game may have kept the pointer in its window.
            let _ = ClipCursor(None);
        }
        p.point();
        Ok(p)
    }

    fn view(&self) -> (i32, i32) {
        self.stage.bright.size()
    }

    fn layout(&self) -> Overlay {
        let measure = |text: &str, tone| self.fonts.measure(text, tone);
        let copied = self.copied.is_some() && self.copied == self.selection.area() && !self.selection.is_dragging();
        Overlay::new(&self.selection, self.picture.size(), self.view(), self.dpi, self.usual == Then::Save, copied, &measure)
    }

    fn run(&mut self) -> Option<(Area, Kind, Then)> {
        let mut msg = MSG::default();
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
            #[cfg(test)]
            if tests::is_real_mouse(&msg) {
                continue;
            }
            match self.on_message(&msg) {
                Step::Go => {}
                Step::Cancel => return None,
                Step::Done(then) => return self.selection.result().map(|(area, kind)| (area, kind, then)),
            }
        }
        None
    }

    fn on_message(&mut self, msg: &MSG) -> Step {
        let at = || ((msg.lParam.0 & 0xffff) as i16 as i32, (msg.lParam.0 >> 16 & 0xffff) as i16 as i32);
        match msg.message {
            WM_PAINT => self.paint(),
            WM_MOUSEMOVE => self.on_move(at()),
            WM_LBUTTONDOWN => self.on_press(at()),
            // The second click of two: the first one may have picked a window.
            WM_LBUTTONDBLCLK => {
                if self.shown.panel_at(at()).is_none() && self.selection.spot(self.on_picture(at()), 0) == Spot::Inside {
                    return Step::Done(self.usual);
                }
                self.on_press(at());
            }
            WM_LBUTTONUP => return self.on_release(at()),
            WM_RBUTTONUP => return Step::Cancel,
            WM_KEYDOWN | WM_SYSKEYDOWN => return self.on_key(msg.wParam.0 as u16),
            WM_LOST_FOCUS => {
                if clock::now() - self.opened > SETTLES_WITHIN || self.retaken == 3 {
                    self.lost = true;
                    return Step::Cancel;
                }
                self.retaken += 1;
                take_focus(self.hwnd);
            }
            WM_NEW_MODE => self.fit(),
            WM_CANCEL => return Step::Cancel,
            // Not with every step an arrow key takes while it's held.
            WM_KEYUP => self.copy_by_itself(),
            // Holding Alt from the hotkey would open a menu that isn't there.
            WM_SYSKEYUP | WM_SYSCHAR | WM_CHAR => {}
            _ => {
                unsafe { DispatchMessageW(msg) };
            }
        }
        Step::Go
    }

    fn on_picture(&self, p: (i32, i32)) -> (i32, i32) {
        scale_point(p, self.view(), self.picture.size())
    }

    /// `n` of the screen's pixels at 100%, in the picture's.
    fn reach(&self, n: i32) -> i32 {
        self.on_picture((px(n, self.dpi), 0)).0.max(1)
    }

    fn on_move(&mut self, p: (i32, i32)) {
        let on_panel = if self.selection.is_dragging() { None } else { self.shown.panel_at(p) };
        let over = on_panel.flatten();
        match on_panel {
            Some(_) => self.selection.leave(),
            None if self.pressed.is_none() => {
                let threshold = self.reach(4);
                self.selection.pointer(self.on_picture(p), threshold);
            }
            None => {}
        }
        let changed = self.over != over;
        self.over = over;
        self.refresh(changed);
        self.set_cursor(p, on_panel);
    }

    fn on_press(&mut self, p: (i32, i32)) {
        match self.shown.panel_at(p) {
            Some(action) => self.pressed = action,
            None => {
                let reach = self.reach(13);
                self.selection.press(self.on_picture(p), reach);
                // To hear about it when the button comes up on another display.
                unsafe { SetCapture(self.hwnd) };
            }
        }
    }

    fn on_release(&mut self, p: (i32, i32)) -> Step {
        let _ = unsafe { ReleaseCapture() };
        if let Some(action) = self.pressed.take() {
            if self.shown.panel_at(p) != Some(Some(action)) {
                return Step::Go;
            }
            return match action {
                Action::Save => Step::Done(Then::Save),
                Action::Copy => Step::Done(Then::Copy),
                Action::Cancel => Step::Cancel,
                Action::All => {
                    if self.selection.choose_all() {
                        return Step::Done(self.usual);
                    }
                    self.refresh(false);
                    self.copy_by_itself();
                    Step::Go
                }
            };
        }
        if self.selection.release(self.on_picture(p)) {
            return Step::Done(self.usual);
        }
        self.refresh(false);
        self.copy_by_itself();
        self.on_move(p); // it may be on the panel now
        Step::Go
    }

    /// Have the box on the clipboard, if that's wanted and it isn't yet.
    fn copy_by_itself(&mut self) {
        let Some(copy) = self.auto_copy else { return };
        let area = self.selection.result().map(|r| r.0).filter(|_| self.selection.is_held() && !self.selection.is_dragging());
        if area.is_some() && area != self.copied {
            self.copied = area.filter(|a| copy(*a));
            self.refresh(false);
        }
    }

    fn on_key(&mut self, key: u16) -> Step {
        let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
        let ready = self.selection.result().is_some() && !self.selection.is_dragging();
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        let (dx, dy) = match key {
            k if k == VK_ESCAPE.0 => return Step::Cancel,
            k if k == VK_F4.0 && unsafe { GetKeyState(0x12) } < 0 => return Step::Cancel,
            k if k == VK_RETURN.0 && ready => return Step::Done(self.usual),
            k if k == b'C' as u16 && ready && ctrl => return Step::Done(Then::Copy),
            k if k == b'S' as u16 && ready && ctrl => return Step::Done(Then::Save),
            k if k == VK_LEFT.0 => (-1, 0),
            k if k == VK_RIGHT.0 => (1, 0),
            k if k == VK_UP.0 => (0, -1),
            k if k == VK_DOWN.0 => (0, 1),
            _ => return Step::Go,
        };
        self.selection.nudge(dx, dy, shift);
        self.refresh(false);
        Step::Go
    }

    /// Bring the window up to date with the selection.
    fn refresh(&mut self, buttons: bool) {
        let next = self.layout();
        let mut dirty = self.shown.difference(&next, self.view());
        if buttons {
            dirty = self.shown.buttons.iter().chain(&next.buttons).fold(dirty, |all, b| all.around(b.area));
        }
        self.shown = next;
        if !dirty.is_empty() {
            let r = RECT { left: dirty.left, top: dirty.top, right: dirty.right, bottom: dirty.bottom };
            let _ = unsafe { InvalidateRect(Some(self.hwnd), Some(&r), false) };
        }
    }

    /// The pointer is somewhere already.
    fn point(&mut self) {
        let mut at = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut at);
            let _ = ScreenToClient(self.hwnd, &mut at);
        }
        self.on_move((at.x, at.y));
    }

    fn set_cursor(&self, p: (i32, i32), on_panel: Option<Option<Action>>) {
        let shape = match (on_panel, self.selection.spot(self.on_picture(p), self.reach(13))) {
            (Some(Some(_)), _) => IDC_HAND,
            (Some(None), _) => IDC_ARROW,
            (None, Spot::Outside) => IDC_CROSS,
            (None, Spot::Inside) => IDC_SIZEALL,
            (None, Spot::Handle(0, _)) => IDC_SIZENS,
            (None, Spot::Handle(_, 0)) => IDC_SIZEWE,
            (None, Spot::Handle(x, y)) if x == y => IDC_SIZENWSE,
            (None, Spot::Handle(..)) => IDC_SIZENESW,
        };
        unsafe {
            SetCursor(LoadCursorW(None, shape).ok());
        }
    }

    /// The display has another resolution now, say because a fullscreen game
    /// minimized. The picture stays the one that was taken.
    fn fit(&mut self) {
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        unsafe {
            let monitor = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return;
            }
            let r = info.rcMonitor;
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), r.left, r.top, w, h, SWP_NOACTIVATE);
        }
        let size = client_size(self.hwnd);
        if size == self.view() {
            return;
        }
        match Stage::new(self.picture, size) {
            Ok(stage) => self.stage = stage,
            Err(e) => return log!("pick: {e}"),
        }
        self.dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96) as i32;
        self.fonts = Fonts::new(self.dpi);
        self.shown = self.layout();
        let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
    }

    fn paint(&mut self) {
        let mut ps = PAINTSTRUCT::default();
        unsafe {
            let dc = BeginPaint(self.hwnd, &mut ps);
            let r = ps.rcPaint;
            let clip = Area::new(r.left, r.top, r.right, r.bottom).and(self.stage.bright.area());
            if !dc.is_invalid() && !clip.is_empty() {
                self.compose(clip);
                let (w, h) = (clip.width(), clip.height());
                let _ = BitBlt(dc, clip.left, clip.top, w, h, Some(self.stage.canvas.dc), clip.left, clip.top, SRCCOPY);
            }
            let _ = EndPaint(self.hwnd, &ps);
        }
    }

    fn compose(&mut self, clip: Area) {
        let Stage { bright, dim, canvas } = &mut self.stage;
        self.shown.draw(canvas.pixels(), bright, dim, clip, self.accent, self.over);
        unsafe {
            let dc = canvas.dc;
            let before = SaveDC(dc);
            IntersectClipRect(dc, clip.left, clip.top, clip.right, clip.bottom);
            SetBkMode(dc, TRANSPARENT);
            for t in &self.shown.texts {
                let c = t.tone.color();
                SetTextColor(dc, windows::Win32::Foundation::COLORREF(c >> 16 | c & 0xff00 | (c & 0xff) << 16));
                SelectObject(dc, self.fonts.of(t.tone).into());
                let text: Vec<u16> = t.text.encode_utf16().collect();
                let _ = TextOutW(dc, t.at.0, t.at.1, &text);
            }
            let _ = RestoreDC(dc, before);
        }
    }
}

impl Drop for Picker<'_> {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

fn client_size(hwnd: HWND) -> (i32, i32) {
    let mut r = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut r) };
    (r.right.max(1), r.bottom.max(1))
}

/// Windows only lets the program in front give the focus away. A hotkey counts
/// as permission, but not when it was heard through raw input; then sharing the
/// input queue of the window in front for a moment does. Without the focus the
/// mouse works all the same.
fn take_focus(hwnd: HWND) {
    unsafe {
        if SetForegroundWindow(hwnd).as_bool() && GetForegroundWindow() == hwnd {
            return;
        }
        let front = GetForegroundWindow();
        let (us, them) = (GetCurrentThreadId(), GetWindowThreadProcessId(front, None));
        // Sharing it with one that hangs would hang this one too.
        if them == 0 || them == us || IsHungAppWindow(front).as_bool() {
            return;
        }
        if AttachThreadInput(us, them, true).as_bool() {
            let _ = SetForegroundWindow(hwnd);
            let _ = AttachThreadInput(us, them, false);
        }
        if GetForegroundWindow() != hwnd {
            log!("pick: the window in front keeps the keyboard");
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let tell = |msg| {
        let _ = unsafe { PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(0)) };
        LRESULT(0)
    };
    match msg {
        WM_ACTIVATE if wparam.0 & 0xffff == WA_INACTIVE as usize => tell(WM_LOST_FOCUS),
        WM_DISPLAYCHANGE => tell(WM_NEW_MODE),
        WM_CLOSE => tell(WM_CANCEL),
        // The pointer's shape is set when it moves.
        WM_SETCURSOR => LRESULT(1),
        WM_ERASEBKGND => LRESULT(1),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::picture::OPAQUE;
    use std::cell::{Cell, RefCell};
    use std::io::Write;
    use std::time::Duration;
    use windows::Win32::UI::Input::KeyboardAndMouse::SetKeyboardState;

    /// Tests that need the screen, the clipboard or the focus take turns.
    pub static DESKTOP: std::sync::Mutex<()> = std::sync::Mutex::new(());

    const PLACE: Area = Area::new(0, 0, 800, 600);

    /// Marks the mouse messages that `pick` sends.
    const OURS: usize = 1 << 16;

    /// Windows reports where the real pointer is whenever it likes, and what it
    /// says can be older than what a test sent. A real mouse is the only one, so
    /// its messages are always in order.
    pub fn is_real_mouse(msg: &MSG) -> bool {
        (WM_MOUSEFIRST..=WM_MOUSELAST).contains(&msg.message) && msg.wParam.0 & OURS == 0
    }

    /// Open the real window, on a picture twice its size, and send it messages.
    fn pick(adjust: bool, windows: Vec<Area>, messages: &[(u32, usize, (i32, i32))]) -> Option<(Area, Kind)> {
        let picker = std::thread::spawn(move || {
            let picture = Picture { width: 1600, height: 1200, pixels: vec![OPAQUE | 0x406080; 1600 * 1200] };
            let picked = run(&picture, PLACE, windows, adjust, 0xf14d58, Then::Save, None, HWND::default());
            picked.map(|(area, kind, then)| {
                assert_eq!(then, Then::Save);
                (area, kind)
            })
        });
        for _ in 0..200 {
            if !matches!(OPEN.load(Ordering::Acquire), 0 | BUSY) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let hwnd = HWND(OPEN.load(Ordering::Acquire) as _);
        for &(msg, wparam, (x, y)) in messages {
            let mouse = (WM_MOUSEFIRST..=WM_MOUSELAST).contains(&msg);
            let wparam = if mouse { wparam | OURS } else { wparam };
            let at = LPARAM((x & 0xffff | y << 16) as isize);
            if unsafe { PostMessageW(Some(hwnd), msg, WPARAM(wparam), at) }.is_err() {
                break; // closed already
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        picker.join().unwrap()
    }

    const DOWN: u32 = WM_LBUTTONDOWN;
    const UP: u32 = WM_LBUTTONUP;
    const MOVE: u32 = WM_MOUSEMOVE;
    const ENTER: (u32, usize, (i32, i32)) = (WM_KEYDOWN, VK_RETURN.0 as usize, (0, 0));

    #[test]
    fn a_box_can_be_dragged_resized_and_saved() {
        let _one = DESKTOP.lock().unwrap_or_else(|e| e.into_inner());
        // The window is as big as asked, or the rest makes no sense.
        let drag = [(MOVE, 0, (100, 100)), (DOWN, 0, (100, 100)), (MOVE, 0, (150, 150)), (MOVE, 0, (300, 250)), (UP, 0, (300, 250))];
        let mut steps = drag.to_vec();
        steps.push(ENTER);
        assert_eq!(pick(true, vec![], &steps), Some((Area::new(200, 200, 600, 500), Kind::Part)));
        // Its bottom right handle, then an arrow key.
        let mut steps = drag.to_vec();
        steps.extend([(DOWN, 0, (301, 251)), (MOVE, 0, (351, 281)), (UP, 0, (351, 281))]);
        steps.extend([(WM_KEYDOWN, VK_LEFT.0 as usize, (0, 0)), ENTER]);
        assert_eq!(pick(true, vec![], &steps), Some((Area::new(199, 200, 699, 560), Kind::Part)));
        // Without adjusting there's nothing to confirm.
        assert_eq!(pick(false, vec![], &drag), Some((Area::new(200, 200, 600, 500), Kind::Part)));
        // Changed their mind.
        let mut steps = drag.to_vec();
        steps.push((WM_KEYDOWN, VK_ESCAPE.0 as usize, (0, 0)));
        assert_eq!(pick(true, vec![], &steps), None);
        assert_eq!(OPEN.load(Ordering::Acquire), 0);
    }

    #[test]
    fn the_hotkey_closes_it_again() {
        let _one = DESKTOP.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!cancel());
        // Pressed while it's opening, there's nothing to send a message to.
        OPEN.store(BUSY, Ordering::Release);
        let mut msg = MSG::default();
        unsafe {
            let window =
                CreateWindowExW(WS_EX_TOOLWINDOW, w!("STATIC"), w!(""), WS_POPUP, 0, 0, 9, 9, None, None, None, None).unwrap();
            assert!(cancel());
            assert!(!PeekMessageW(&mut msg, Some(window), WM_CANCEL, WM_CANCEL, PM_REMOVE).as_bool());
            let _ = DestroyWindow(window);
        }
        OPEN.store(0, Ordering::Release);
        assert_eq!(pick(true, vec![], &[(WM_CANCEL, 0, (0, 0))]), None);
    }

    #[test]
    fn a_window_can_be_clicked() {
        let _one = DESKTOP.lock().unwrap_or_else(|e| e.into_inner());
        let window = Area::new(400, 300, 1000, 900);
        let click = [(MOVE, 0, (250, 200)), (DOWN, 0, (250, 200)), (UP, 0, (250, 200))];
        assert_eq!(pick(false, vec![window], &click), Some((window, Kind::Window)));
        let twice = [click[0], click[1], click[2], (WM_LBUTTONDBLCLK, 0, (250, 200))];
        assert_eq!(pick(true, vec![window], &twice), Some((window, Kind::Window)));
        assert_eq!(pick(true, vec![window], &[(WM_RBUTTONUP, 0, (0, 0))]), None);
    }

    #[test]
    fn a_box_can_be_copied() {
        let _one = DESKTOP.lock().unwrap_or_else(|e| e.into_inner());
        let picture = Picture { width: 800, height: 600, pixels: vec![OPAQUE; 480_000] };
        let (copies, works) = (RefCell::new(Vec::new()), Cell::new(true));
        let copy = |area| {
            copies.borrow_mut().push(area);
            works.get()
        };
        let mut p = Picker::open(&picture, PLACE, vec![], true, 0xf14d58, Then::Save).unwrap();
        let send = |p: &mut Picker, msg, key: u16, at: (i32, i32)| {
            let lparam = LPARAM((at.0 | at.1 << 16) as isize);
            p.on_message(&MSG { message: msg, wParam: WPARAM(key as usize), lParam: lparam, ..Default::default() })
        };
        let drag = |p: &mut Picker, from, to| {
            for (msg, at) in [(DOWN, from), (MOVE, to), (UP, to)] {
                assert!(matches!(send(p, msg, 0, at), Step::Go));
            }
        };
        let says_copied = |p: &Picker| p.shown.texts[0].text.ends_with("Copied");
        let hold_ctrl = |on: bool| unsafe {
            let mut keys = [0u8; 256];
            keys[VK_CONTROL.0 as usize] = if on { 0x80 } else { 0 };
            SetKeyboardState(&keys).unwrap();
        };
        hold_ctrl(true);
        assert!(matches!(send(&mut p, WM_KEYDOWN, b'C' as u16, (0, 0)), Step::Go), "there's nothing to copy yet");
        hold_ctrl(false);

        // Not by itself, unless that's wanted.
        drag(&mut p, (200, 200), (500, 400));
        assert!(copies.borrow().is_empty() && !says_copied(&p));
        p.auto_copy = Some(&copy);
        drag(&mut p, (300, 300), (310, 320));
        let mut expected = vec![Area::new(210, 220, 510, 420)];
        assert_eq!(*copies.borrow(), expected);
        assert!(says_copied(&p));
        // An arrow key that's held: once it's let go.
        for _ in 0..5 {
            send(&mut p, WM_KEYDOWN, VK_LEFT.0, (0, 0));
        }
        assert!(!says_copied(&p));
        for _ in 0..2 {
            send(&mut p, WM_KEYUP, VK_LEFT.0, (0, 0));
        }
        expected.push(Area::new(205, 220, 505, 420));
        assert_eq!(*copies.borrow(), expected);
        assert!(says_copied(&p));
        // It never says so when it isn't true.
        works.set(false);
        drag(&mut p, (300, 300), (300, 310));
        assert_eq!(copies.borrow().len(), 3);
        assert!(!says_copied(&p));

        // By hand: the button, and the keys.
        let button = p.shown.buttons.iter().find(|b| b.action == Action::Copy).unwrap().area;
        let at = ((button.left + button.right) / 2, (button.top + button.bottom) / 2);
        assert!(matches!(send(&mut p, DOWN, 0, at), Step::Go));
        assert!(matches!(send(&mut p, UP, 0, at), Step::Done(Then::Copy)));
        assert!(matches!(send(&mut p, WM_KEYDOWN, b'C' as u16, (0, 0)), Step::Go));
        hold_ctrl(true);
        assert!(matches!(send(&mut p, WM_KEYDOWN, b'C' as u16, (0, 0)), Step::Done(Then::Copy)));
        assert!(matches!(send(&mut p, WM_KEYDOWN, b'S' as u16, (0, 0)), Step::Done(Then::Save)));
        hold_ctrl(false);
        assert!(matches!(send(&mut p, WM_KEYDOWN, VK_RETURN.0, (0, 0)), Step::Done(Then::Save)));
        // When they aren't saved, that copies too. The button to save stays.
        p.usual = Then::Copy;
        p.refresh(true);
        assert_eq!(p.shown.buttons.iter().map(|b| b.action).collect::<Vec<_>>(), [Action::Copy, Action::Save, Action::Cancel]);
        assert!(matches!(send(&mut p, WM_KEYDOWN, VK_RETURN.0, (0, 0)), Step::Done(Then::Copy)));
        let middle = (355, 320);
        assert!(matches!(send(&mut p, WM_LBUTTONDBLCLK, 0, middle), Step::Done(Then::Copy)));
    }

    /// Also writes down what it looks like, for whoever wants to see it.
    #[test]
    fn what_changed_is_drawn_like_everything_is() {
        let _one = DESKTOP.lock().unwrap_or_else(|e| e.into_inner());
        let picture = Picture { width: 800, height: 600, pixels: (0..480_000).map(|i| OPAQUE | i * 7).collect() };
        let mut p = Picker::open(&picture, PLACE, vec![Area::new(50, 60, 300, 200)], true, 0xf14d58, Then::Save).unwrap();
        let all = p.stage.bright.area();
        p.compose(all);
        for (msg, at) in [(MOVE, (90, 90)), (MOVE, (600, 500)), (DOWN, (200, 200)), (MOVE, (500, 400)), (UP, (500, 400)), (MOVE, (450, 425))] {
            let before = p.shown.clone();
            let msg = MSG { message: msg, lParam: LPARAM((at.0 | at.1 << 16) as isize), ..Default::default() };
            assert!(matches!(p.on_message(&msg), Step::Go));
            let buttons = before.buttons.iter().chain(&p.shown.buttons).fold(Area::default(), |all, b| all.around(b.area));
            p.compose(before.difference(&p.shown, p.view()).around(buttons));
            let small_steps = p.stage.canvas.pixels().to_vec();
            p.compose(all);
            let strip = |v: &[u32]| v.iter().map(|p| p & 0xffffff).collect::<Vec<_>>();
            assert!(strip(&small_steps) == strip(p.stage.canvas.pixels()), "{at:?}");
        }
        let _ = writeln!(std::io::stderr(), "pick test: {:?}", p.shown);
        if let Ok(path) = std::env::var("PIROUETTE_PICK_PNG") {
            let bytes: Vec<u8> = p.stage.canvas.pixels().iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
            let mut e = png::Encoder::new(std::fs::File::create(path).unwrap(), 800, 600);
            e.set_color(png::ColorType::Rgb);
            e.write_header().unwrap().write_image_data(&bytes).unwrap();
        }
    }
}
