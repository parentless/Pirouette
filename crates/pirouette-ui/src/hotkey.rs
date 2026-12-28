//! Recording a new hotkey: what each key press means.

/// Windows' modifier flags for hotkeys.
pub const ALT: u32 = 1;
pub const CONTROL: u32 = 2;
pub const SHIFT: u32 = 4;
pub const WIN: u32 = 8;

const TAB: u32 = 0x09;
const ESCAPE: u32 = 0x1b;
const PRINT_SCREEN: u32 = 0x2c;
const F4: u32 = 0x73;

/// A key going down or up.
#[derive(Clone, Copy, Debug)]
pub struct Press {
    /// Virtual key code.
    pub vk: u32,
    /// The modifiers held, as flags.
    pub held: u32,
    pub up: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Only modifiers so far.
    Held(u32),
    Set(u32, u32),
    /// No hotkey at all.
    Clear,
    Cancel,
}

fn modifier(vk: u32) -> Option<u32> {
    match vk {
        0x10 | 0xa0 | 0xa1 => Some(SHIFT),
        0x11 | 0xa2 | 0xa3 => Some(CONTROL),
        0x12 | 0xa4 | 0xa5 => Some(ALT),
        0x5b | 0x5c => Some(WIN),
        _ => None,
    }
}

pub fn step(Press { vk, held, up }: Press) -> Option<Step> {
    if let Some(flag) = modifier(vk) {
        return Some(Step::Held(if up { held & !flag } else { held | flag }));
    }
    match vk {
        // Print Screen may arrive only as a key going up.
        PRINT_SCREEN => Some(Step::Set(held, vk)),
        _ if up => None,
        // Windows' own: switching windows, the Start menu, Task Manager,
        // closing this one. As a hotkey they would do both.
        ESCAPE => Some(Step::Cancel),
        TAB | F4 if held & ALT != 0 => Some(Step::Cancel),
        0x08 | 0x2e if held == 0 => Some(Step::Clear),
        // Not real keys: from an input method, pasted text, or nothing.
        0 | 0xe5 | 0xe7 | 0xff => None,
        _ => Some(Step::Set(held, vk)),
    }
}

/// A hotkey takes its key away from every other program, so keys used for
/// typing and moving about need more than Shift with them.
pub fn blocks_typing(modifiers: u32, vk: u32) -> bool {
    modifiers & !SHIFT == 0
        && matches!(vk, 0x08 | 0x09 | 0x0d | 0x1b | 0x20 | 0x25..=0x28 | 0x2e | 0x30..=0x39 | 0x41..=0x5a | 0xba..=0xe2)
}

/// The code for one of GPUI's key names, where Windows can't be asked.
pub fn code(key: &str) -> Option<u32> {
    let b = key.as_bytes();
    match b {
        [k @ (b'a'..=b'z' | b'0'..=b'9')] => Some(k.to_ascii_uppercase() as u32),
        [b'f', n @ ..] if !n.is_empty() => key[1..].parse().ok().filter(|n| (1..=24).contains(n)).map(|n: u32| 0x6f + n),
        _ => match key {
            "escape" => Some(0x1b),
            "backspace" => Some(0x08),
            "delete" => Some(0x2e),
            "space" => Some(0x20),
            "enter" => Some(0x0d),
            "tab" => Some(0x09),
            _ => None,
        },
    }
}

/// "Ctrl+Alt+F9", without asking Windows what the keys are called.
pub fn plain_name(modifiers: u32, vk: u32) -> String {
    if vk == 0 {
        return "None".into();
    }
    let mut name = String::new();
    for (flag, text) in [(CONTROL, "Ctrl+"), (ALT, "Alt+"), (SHIFT, "Shift+"), (WIN, "Win+")] {
        if modifiers & flag != 0 {
            name += text;
        }
    }
    match vk {
        0x70..=0x87 => name += &format!("F{}", vk - 0x6f),
        0x30..=0x39 | 0x41..=0x5a => name.push(vk as u8 as char),
        _ => name += &format!("Key {vk}"),
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    fn down(vk: u32, held: u32) -> Option<Step> {
        step(Press { vk, held, up: false })
    }

    fn up(vk: u32, held: u32) -> Option<Step> {
        step(Press { vk, held, up: true })
    }

    #[test]
    fn combinations_build_up() {
        // Windows may or may not count the modifier itself as held already.
        assert_eq!(down(0xa2, 0), Some(Step::Held(CONTROL)));
        assert_eq!(down(0x12, CONTROL | ALT), Some(Step::Held(CONTROL | ALT)));
        assert_eq!(up(0x12, CONTROL | ALT), Some(Step::Held(CONTROL)));
        assert_eq!(down(0x78, CONTROL | ALT), Some(Step::Set(CONTROL | ALT, 0x78)));
        assert_eq!(up(0x78, CONTROL | ALT), None);
        assert_eq!(up(PRINT_SCREEN, ALT), Some(Step::Set(ALT, PRINT_SCREEN)));
    }

    #[test]
    fn escape_and_backspace_are_special_only_on_their_own() {
        assert_eq!(down(0x1b, 0), Some(Step::Cancel));
        assert_eq!(down(0x08, 0), Some(Step::Clear));
        assert_eq!(down(0x2e, 0), Some(Step::Clear));
        assert_eq!(down(0x2e, CONTROL), Some(Step::Set(CONTROL, 0x2e)));
        assert_eq!(down(0xe5, 0), None);
    }

    #[test]
    fn punctuation_works_with_ctrl() {
        assert_eq!(down(0xdc, CONTROL), Some(Step::Set(CONTROL, 0xdc))); // Ctrl+\
        assert!(!blocks_typing(CONTROL, 0xdc));
    }

    #[test]
    fn windows_own_shortcuts_cancel() {
        for (vk, held) in [(TAB, ALT), (TAB, ALT | SHIFT), (F4, ALT), (ESCAPE, ALT), (ESCAPE, CONTROL | SHIFT)] {
            assert_eq!(down(vk, held), Some(Step::Cancel));
        }
        assert_eq!(down(F4, CONTROL), Some(Step::Set(CONTROL, F4)));
        assert_eq!(down(TAB, CONTROL), Some(Step::Set(CONTROL, TAB)));
    }

    #[test]
    fn typing_keys_need_a_modifier() {
        assert!(blocks_typing(0, 'G' as u32) && blocks_typing(SHIFT, 'G' as u32) && blocks_typing(0, 0x20));
        assert!(!blocks_typing(ALT, 'G' as u32));
        // F-keys, Insert, Home and the number pad are fine alone.
        assert!([0x79, 0x2d, 0x24, 0x61].iter().all(|&vk| !blocks_typing(0, vk)));
    }

    #[test]
    fn names_and_codes() {
        assert_eq!(plain_name(1, 0x79), "Alt+F10");
        assert_eq!(plain_name(CONTROL | SHIFT, 'S' as u32), "Ctrl+Shift+S");
        assert_eq!(plain_name(1, 0), "None");
        assert_eq!((code("f10"), code("a"), code("f"), code("7")), (Some(0x79), Some(0x41), Some(0x46), Some(0x37)));
        assert_eq!((code("f99"), code("ü")), (None, None));
    }
}
