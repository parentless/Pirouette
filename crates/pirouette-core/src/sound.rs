//! The sounds of a clip: which of them the editor shows, how loud each one is,
//! and what that means for the tracks in the file.
//!
//! The recorder puts everything on the first track. With "Separate tracks" on,
//! each source follows on a track of its own, and then the first one is called
//! "All audio".

/// What the recorder calls its tracks (`src/audio.rs`).
const MIX: &str = "All audio";
const SYSTEM: &str = "System audio";
const MICROPHONE: &str = "Microphone";

/// The loudest a sound can be made, in percent.
pub const MAX_PERCENT: u32 = 150;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// The only sound there is.
    Everything,
    /// All that was heard, including the apps with tracks of their own.
    System,
    Microphone,
    Voice,
    App,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Lane {
    /// Which of the file's audio tracks this is.
    pub track: usize,
    pub name: String,
    pub kind: Kind,
    pub percent: u32,
    pub on: bool,
    on_at_first: bool,
}

/// (audio track, volume; 1 = as recorded)
pub type Gain = (usize, f32);

/// What saving does with one of the file's audio tracks.
#[derive(Clone, PartialEq, Debug)]
pub enum Action {
    Copy,
    /// Leave it out.
    Drop,
    /// Replace it with these, mixed.
    Mix(Vec<Gain>),
}

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Levels {
    pub lanes: Vec<Lane>,
    /// The first track is all the others mixed, and has to be mixed again when
    /// one of them changes.
    mixed: bool,
    tracks: usize,
}

fn kind(name: &str) -> Kind {
    let lower = name.to_lowercase();
    let voice = ["voice", "chat", "discord", "teamspeak", "teams", "ts3", "mumble", "party", "call"];
    let games = ["call of duty", "vrchat", "party animals"];
    match name {
        SYSTEM => Kind::System,
        MICROPHONE => Kind::Microphone,
        _ if games.iter().any(|g| lower.contains(g)) => Kind::App,
        _ if voice.iter().any(|v| lower.contains(v)) => Kind::Voice,
        _ => Kind::App,
    }
}

impl Levels {
    /// `names`: the file's audio tracks, in order.
    pub fn new(names: &[String]) -> Self {
        let tracks = names.len();
        let mixed = tracks > 1 && names[0] == MIX;
        if !mixed {
            // Players only ever play the first track.
            let lane = |_: &String| Lane {
                track: 0,
                name: "Sound".into(),
                kind: Kind::Everything,
                percent: 100,
                on: true,
                on_at_first: true,
            };
            return Self { lanes: names.first().map(lane).into_iter().collect(), mixed, tracks };
        }
        let mut lanes: Vec<Lane> = names
            .iter()
            .enumerate()
            .skip(1)
            .map(|(track, name)| Lane { track, name: name.clone(), kind: kind(name), percent: 100, on: true, on_at_first: true })
            .collect();
        // The apps are in the system audio too. With both, they'd be heard
        // twice, and turning one down wouldn't do much.
        if lanes.iter().any(|l| matches!(l.kind, Kind::App | Kind::Voice)) {
            for lane in lanes.iter_mut().filter(|l| l.kind == Kind::System) {
                (lane.on, lane.on_at_first) = (false, false);
            }
        }
        lanes.sort_by_key(|l| match l.kind {
            Kind::App => 0,
            Kind::Voice => 1,
            Kind::Microphone => 2,
            Kind::System | Kind::Everything => 3,
        });
        Self { lanes, mixed, tracks }
    }

    /// Whether the clip should sound different from how it was recorded.
    pub fn changed(&self) -> bool {
        self.lanes.iter().any(|l| l.on != l.on_at_first || (l.on && l.percent != 100))
    }

    fn mix(&self) -> Vec<Gain> {
        self.lanes.iter().filter(|l| l.on && l.percent > 0).map(|l| (l.track, l.percent as f32 / 100.0)).collect()
    }

    /// What's heard. Until something is changed, that's the clip's own mix.
    pub fn heard(&self) -> Vec<Gain> {
        match self.changed() {
            true => self.mix(),
            false => self.lanes.first().map(|_| (0, 1.0)).into_iter().collect(),
        }
    }

    /// Every track `heard` can ask for.
    pub fn sources(&self) -> Vec<usize> {
        let mut v: Vec<usize> = self.lanes.iter().map(|l| l.track).collect();
        if self.mixed {
            v.push(0);
        }
        v
    }

    /// What to do with each of the file's audio tracks, in order. A sound
    /// that's off isn't left in the file for others to find.
    pub fn actions(&self) -> Vec<Action> {
        if !self.changed() {
            return vec![Action::Copy; self.tracks];
        }
        let mix = self.mix();
        if mix.is_empty() {
            return vec![Action::Drop; self.tracks];
        }
        (0..self.tracks)
            .map(|track| match self.lanes.iter().find(|l| l.track == track) {
                None if track == 0 => Action::Mix(mix.clone()),
                None => Action::Copy,
                Some(l) if !l.on || l.percent == 0 => Action::Drop,
                Some(l) if l.percent == 100 => Action::Copy,
                Some(l) => Action::Mix(vec![(track, l.percent as f32 / 100.0)]),
            })
            .collect()
    }

    /// Whether to explain why the system audio starts out off.
    pub fn system_is_extra(&self) -> bool {
        self.lanes.iter().any(|l| l.kind == Kind::System && !l.on_at_first)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels(names: &[&str]) -> Levels {
        Levels::new(&names.iter().map(|n| n.to_string()).collect::<Vec<_>>())
    }

    fn separate() -> Levels {
        levels(&["All audio", "System audio", "Microphone", "Voice chat", "Game"])
    }

    #[test]
    fn one_track_is_one_sound() {
        let mut l = levels(&["SoundHandler"]);
        assert_eq!((l.lanes.len(), l.lanes[0].name.as_str(), l.changed()), (1, "Sound", false));
        assert_eq!(l.heard(), [(0, 1.0)]);
        l.lanes[0].percent = 50;
        assert_eq!((l.heard(), l.actions()), (vec![(0, 0.5)], vec![Action::Mix(vec![(0, 0.5)])]));
        l.lanes[0].on = false;
        assert_eq!((l.heard(), l.actions()), (vec![], vec![Action::Drop]));
        // Files from elsewhere with more: only the first is touched, unless
        // the sound is off, or players would pick the next one.
        let mut l = levels(&["English", "Commentary"]);
        l.lanes[0].percent = 50;
        assert_eq!(l.actions(), [Action::Mix(vec![(0, 0.5)]), Action::Copy]);
        l.lanes[0].on = false;
        assert_eq!(l.actions(), [Action::Drop, Action::Drop]);
        let none = levels(&[]);
        assert!(none.lanes.is_empty() && none.heard().is_empty() && none.actions().is_empty() && !none.changed());
    }

    #[test]
    fn separate_tracks_get_a_lane_each() {
        let l = separate();
        let shown: Vec<_> = l.lanes.iter().map(|l| (l.name.as_str(), l.kind, l.track, l.on)).collect();
        assert_eq!(
            shown,
            [
                ("Game", Kind::App, 4, true),
                ("Voice chat", Kind::Voice, 3, true),
                ("Microphone", Kind::Microphone, 2, true),
                ("System audio", Kind::System, 1, false),
            ]
        );
        // Nothing touched: the clip as it is.
        assert!(!l.changed() && l.system_is_extra());
        assert_eq!((l.heard(), l.actions()), (vec![(0, 1.0)], vec![Action::Copy; 5]));
        assert_eq!(l.sources(), [4, 3, 2, 1, 0]);
        // Without app tracks the system audio is all there is besides the mic.
        let l = levels(&["All audio", "System audio", "Microphone"]);
        assert!(l.lanes.iter().all(|l| l.on) && !l.system_is_extra());
    }

    #[test]
    fn games_are_not_voice_chat() {
        assert_eq!(["Discord", "Teams", "Voice call", "TeamSpeak"].map(kind), [Kind::Voice; 4]);
        assert_eq!(["Call of Duty", "VRChat", "Party Animals", "VALORANT"].map(kind), [Kind::App; 4]);
    }

    #[test]
    fn a_change_mixes_what_is_on_and_leaves_out_what_is_off() {
        let mut l = separate();
        l.lanes[1].on = false;
        l.lanes[2].percent = 120;
        assert_eq!(l.heard(), [(4, 1.0), (2, 1.2)]);
        let mix = Action::Mix(vec![(4, 1.0), (2, 1.2)]);
        assert_eq!(l.actions(), [mix, Action::Drop, Action::Mix(vec![(2, 1.2)]), Action::Drop, Action::Copy]);
        // Back to how it was.
        l.lanes[1].on = true;
        l.lanes[2].percent = 100;
        assert!(!l.changed());
        l.lanes.iter_mut().for_each(|l| l.on = false);
        assert_eq!(l.actions(), vec![Action::Drop; 5]);
        // A volume of 0 is the same as off.
        let mut l = separate();
        l.lanes[0].percent = 0;
        assert_eq!(l.actions()[4], Action::Drop);
        // The volume of a sound that's off makes no difference.
        let mut l = separate();
        l.lanes[3].percent = 30;
        assert!(!l.changed());
    }
}
