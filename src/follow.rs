//! Which output to record. "Default" means Windows' default output, but some
//! setups (Voicemeeter, Sonar, a headset picked in the game) play everything
//! on another one, and clips would be silent. So when the default stays quiet
//! while another output has sound, that one is recorded as well.

use crate::prelude::*;

/// Quieter than this counts as silence: -60 dB.
pub const QUIET: f32 = 0.001;

/// Checks (one a second) with sound before another output is
/// believed, so a stray notification doesn't count.
const BELIEVE: u32 = 3;
/// The same for the default output, once another one is recorded. More, as
/// Pirouette's own "saved" sound plays there.
const RETURN: u32 = 4;

#[derive(Default)]
pub struct Follow {
    candidate: String,
    hits: u32,
    back: u32,
}

#[derive(PartialEq, Debug)]
pub enum Step {
    Stay,
    /// Record this output too.
    Follow(String),
    /// The default output is enough again. Both at once could be the same
    /// sound twice.
    Return,
}

impl Follow {
    /// Whether what's recorded has been silent for so long that the others are
    /// worth a look. `quiet`: seconds without sound. `never`: not a sound yet.
    pub fn should_look(quiet: i64, never: bool) -> bool {
        quiet >= if never { 3 } else { 10 }
    }

    /// Once a second. `following`: another output is recorded already.
    /// `default_plays`: the default had sound in the last second. `loudest`:
    /// the loudest output that isn't recorded, if it was worth a look.
    pub fn check(&mut self, following: bool, default_plays: bool, loudest: Option<String>) -> Step {
        self.back = match (following, default_plays) {
            (true, true) => self.back + 1,
            _ => self.back.saturating_sub(1),
        };
        if self.back >= RETURN {
            *self = Self::default();
            return Step::Return;
        }
        if default_plays {
            self.hits = 0;
            return Step::Stay;
        }
        // Silence in between is fine: people pause when they talk.
        let Some(id) = loudest else { return Step::Stay };
        if id != self.candidate {
            (self.candidate, self.hits) = (id, 0);
        }
        self.hits += 1;
        if self.hits < BELIEVE {
            return Step::Stay;
        }
        let id = core::mem::take(&mut self.candidate);
        *self = Self::default();
        Step::Follow(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(id: &str) -> Option<String> {
        Some(id.into())
    }

    #[test]
    fn goes_where_the_sound_is() {
        let mut f = Follow::default();
        assert_eq!(f.check(false, false, on("headset")), Step::Stay);
        assert_eq!(f.check(false, false, None), Step::Stay);
        assert_eq!(f.check(false, false, on("headset")), Step::Stay);
        assert_eq!(f.check(false, false, on("headset")), Step::Follow("headset".into()));
        // And on from there, if that one goes quiet as well.
        for _ in 0..2 {
            assert_eq!(f.check(true, false, on("speakers")), Step::Stay);
        }
        assert_eq!(f.check(true, false, on("speakers")), Step::Follow("speakers".into()));
    }

    #[test]
    fn stays_while_the_default_plays() {
        let mut f = Follow::default();
        for _ in 0..20 {
            assert_eq!(f.check(false, false, on("cable")), Step::Stay);
            assert_eq!(f.check(false, false, on("cable")), Step::Stay);
            assert_eq!(f.check(false, true, None), Step::Stay);
        }
        // Two outputs taking turns are neither.
        for _ in 0..10 {
            assert_eq!(f.check(false, false, on("a")), Step::Stay);
            assert_eq!(f.check(false, false, on("b")), Step::Stay);
        }
    }

    #[test]
    fn comes_back_for_real_sound_but_not_for_a_chime() {
        let mut f = Follow::default();
        for _ in 0..10 {
            for plays in [true, true, false, false, false] {
                assert_eq!(f.check(true, plays, None), Step::Stay);
            }
        }
        for _ in 0..3 {
            assert_eq!(f.check(true, true, None), Step::Stay);
        }
        assert_eq!(f.check(true, true, None), Step::Return);
    }

    #[test]
    fn looks_sooner_when_there_was_never_a_sound() {
        assert_eq!([2, 3, 9, 10].map(|q| Follow::should_look(q, true)), [false, true, true, true]);
        assert_eq!([2, 3, 9, 10].map(|q| Follow::should_look(q, false)), [false, false, false, true]);
    }
}
