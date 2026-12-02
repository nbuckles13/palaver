//! Trying the microphone: how loud it is, on a meter, and whether what it gives can be
//! used as it is.
//!
//! [`Ear`] is the judging, and plain logic: it is given frames and says what it finds.
//! [`MicCheck`] runs one on the default microphone before a meeting; in a meeting the
//! sound thread runs one on what it captures, before any cleaning of our own.

use palaver_media::Channels;
use palaver_media::level::audio_level;
use palaver_media::pcm::to_i16;
use palaver_sound::{Microphone, Speaker};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// How many frames the ear judges by: the last five seconds.
const WINDOW: usize = 250;
/// How many it wants before it says anything: one second.
const ENOUGH: usize = 50;
/// Speech is judged by the level of the twelfth loudest frame: about the loudest quarter
/// second, which one click or knock does not reach.
const LOUDEST_FEW: usize = 12;
/// Only sound that lasts counts as speech: this many frames in a row above the floor,
/// 160 ms. A syllable lasts that long and a phrase far longer; the click of a key is
/// over in a frame or two, however many keys are struck.
const LASTING: usize = 8;
/// How many frames are let go by when a microphone is first heard: half a second.
/// A device may open with a burst of sound that is nobody's voice.
const OPENING: usize = 25;
/// Below this nothing has been said yet. On the scale of [`palaver_media::level`], 67 is
/// -60 dB: the room, not a voice.
pub const SPEECH_FLOOR: u8 = 67;
/// A voice below this is faint: 87 is -40 dB. A headset at an ordinary level gave -35 dB;
/// the same one behind the system's own cleaning gave -44 to -63 dB.
pub const FAINT_BELOW: u8 = 87;
/// A microphone is noisy when the quietest tenth of what it gives is this loud or more.
///
/// 77 is -50 dB. A headset in a room sits near -60 dB or below; a handheld's built-in
/// microphone, heard pulsing at the far end, sat at -40 dB.
pub const NOISY_FLOOR: u8 = 77;

/// With this share of its frames exactly silent, in tenths, a microphone that also gives
/// sound is being gated before it gets here. No microphone is that silent by itself.
const GATED_TENTHS: usize = 1;

/// What an [`Ear`] makes of a microphone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Finding {
    /// Not enough has been heard to say.
    #[default]
    TooSoon,
    /// Every sample is exactly nought: muted or switched off somewhere before here.
    NoSignal,
    /// Sound with stretches of exact silence in it: something before here is cleaning
    /// it, and cutting it off between sounds.
    Processed,
    /// Sound, and nothing as loud as a voice yet.
    NothingSaid,
    /// A voice, and a faint one.
    Faint,
    /// A voice at a level that can be worked with.
    Good,
}

impl Finding {
    /// As a number, to be kept where threads share it.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::TooSoon => 0,
            Self::NoSignal => 1,
            Self::Processed => 2,
            Self::NothingSaid => 3,
            Self::Faint => 4,
            Self::Good => 5,
        }
    }

    #[must_use]
    pub const fn from_code(code: u8) -> Self {
        match code {
            1 => Self::NoSignal,
            2 => Self::Processed,
            3 => Self::NothingSaid,
            4 => Self::Faint,
            5 => Self::Good,
            _ => Self::TooSoon,
        }
    }
}

/// Judges a microphone by the last few seconds of what it gave.
#[derive(Debug, Clone, Default)]
pub struct Ear {
    /// The level of each frame, or `None` for one that was exactly silent.
    heard: VecDeque<Option<u8>>,
    silent: usize,
    /// How many frames have been let go by since the microphone was first heard.
    let_by: usize,
    /// Set once sound and exact silence have been heard together, and kept through
    /// silence: a gated microphone gives nothing at all while nobody speaks.
    gated: bool,
}

impl Ear {
    /// Hear one frame, as the device gave it.
    pub fn hear(&mut self, frame: &[f32]) {
        if self.let_by < OPENING {
            self.let_by = self.let_by.saturating_add(1);
            return;
        }
        // Dead silence is the sign looked for: under half a step of 16 bits (-96 dB), as
        // it was measured. A gate leaves that; a microphone open to a room never does.
        // Not exact noughts: what a gate leaves may be dither, or a filter's tail.
        let silent = frame.iter().all(|sample| to_i16(*sample) == 0);
        self.heard.push_back((!silent).then(|| audio_level(frame)));
        self.silent = self.silent.saturating_add(usize::from(silent));
        if self.heard.len() > WINDOW && self.heard.pop_front() == Some(None) {
            self.silent = self.silent.saturating_sub(1);
        }
        if self.heard.len() < ENOUGH {
            return;
        }
        let much_silence = self.silent.saturating_mul(10) >= self.heard.len() * GATED_TENTHS;
        if self.silent < self.heard.len() {
            // Some sound: gated if there is much exact silence with it, and not if not.
            self.gated = much_silence;
        }
    }

    #[must_use]
    pub fn finding(&self) -> Finding {
        if self.heard.len() < ENOUGH {
            return Finding::TooSoon;
        }
        if self.gated {
            return Finding::Processed;
        }
        if self.silent == self.heard.len() {
            return Finding::NoSignal;
        }
        let mut levels = self.lasting();
        levels.sort_unstable_by(|a, b| b.cmp(a));
        match levels.get(LOUDEST_FEW.saturating_sub(1)).copied() {
            Some(level) if level >= FAINT_BELOW => Finding::Good,
            Some(_) => Finding::Faint,
            None => Finding::NothingSaid,
        }
    }

    /// The levels of the frames that may be speech: those above the floor that stand
    /// in a row of [`LASTING`] or more such.
    fn lasting(&self) -> Vec<u8> {
        let mut lasting = Vec::new();
        let mut row = Vec::new();
        // One more turn than there are frames, to close a row that runs to the end.
        for heard in self.heard.iter().copied().chain([None]) {
            match heard {
                Some(level) if level >= SPEECH_FLOOR => row.push(level),
                _ => {
                    if row.len() >= LASTING {
                        lasting.append(&mut row);
                    }
                    row.clear();
                }
            }
        }
        lasting
    }
}

impl Ear {
    /// Whether the microphone has much noise of its own: with five seconds heard, the
    /// quietest tenth of them, which is what lies between words, is still loud. Not said
    /// of a microphone that is gated or gives nothing.
    #[must_use]
    pub fn noisy(&self) -> bool {
        if self.heard.len() < WINDOW || self.gated || self.silent > 0 {
            return false;
        }
        let mut levels: Vec<u8> = self.heard.iter().flatten().copied().collect();
        levels.sort_unstable();
        levels
            .get(levels.len() / 10)
            .is_some_and(|floor| *floor >= NOISY_FLOOR)
    }
}

/// How long a finding that says something of a voice stays on the screen at the least.
/// A quiet voice is faint at one word and nothing at the next; nobody can read, or
/// act on, what changes that often.
pub const HELD_FOR: Duration = Duration::from_secs(4);

/// The finding to show: the newest, but not changed oftener than can be read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Held {
    shown: Finding,
    since: Duration,
}

impl Held {
    /// What to show at `now`, the ear having just found `finding`. Waiting for a
    /// voice gives way at once, to whatever is found; anything else stays
    /// [`HELD_FOR`] before it gives way.
    pub fn show(&mut self, finding: Finding, now: Duration) -> Finding {
        let waiting = matches!(self.shown, Finding::TooSoon | Finding::NothingSaid);
        let held = now.saturating_sub(self.since) < HELD_FOR;
        if finding != self.shown && (waiting || !held) {
            self.shown = finding;
            self.since = now;
        }
        self.shown
    }
}

/// What the check has found so far.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Found {
    /// Still opening the device.
    #[default]
    Opening,
    /// Listening to the microphone of this name.
    Listening(String),
    /// The microphone could not be opened, and why.
    Failed(String),
}

/// A microphone, listened to on a thread of its own until dropped.
pub struct MicCheck {
    stop: Arc<AtomicBool>,
    loudest: Arc<AtomicU8>,
    finding: Arc<AtomicU8>,
    noisy: Arc<AtomicBool>,
    found: Arc<Mutex<Found>>,
    thread: Option<JoinHandle<()>>,
}

impl MicCheck {
    /// Listen to the microphone called `name`, or to the system's own.
    #[must_use]
    pub fn start(name: Option<String>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let loudest = Arc::new(AtomicU8::new(0));
        let found = Arc::new(Mutex::new(Found::Opening));
        let finding = Arc::new(AtomicU8::new(Finding::TooSoon.code()));
        let noisy = Arc::new(AtomicBool::new(false));
        let (stopping, level, finding_out, judged, hissing) = (
            Arc::clone(&stop),
            Arc::clone(&loudest),
            Arc::clone(&found),
            Arc::clone(&finding),
            Arc::clone(&noisy),
        );
        let thread = std::thread::spawn(move || {
            let say = |what: Found| {
                if let Ok(mut found) = finding_out.lock() {
                    *found = what;
                }
            };
            let microphone = match Microphone::open_named(name.as_deref(), Channels::Mono) {
                Ok(microphone) => microphone,
                Err(error) => return say(Found::Failed(error.to_string())),
            };
            say(Found::Listening(microphone.device().name.clone()));
            let mut frame = vec![0.0; Channels::Mono.frame_len()];
            let mut ear = Ear::default();
            while !stopping.load(Ordering::Relaxed) {
                while microphone.pop(&mut frame) {
                    level.fetch_max(audio_level(&frame), Ordering::Relaxed);
                    ear.hear(&frame);
                }
                judged.store(ear.finding().code(), Ordering::Relaxed);
                hissing.store(ear.noisy(), Ordering::Relaxed);
                std::thread::park_timeout(Duration::from_millis(20));
            }
        });
        Self {
            stop,
            loudest,
            finding,
            noisy,
            found,
            thread: Some(thread),
        }
    }

    /// The loudest frame since the last reading, on the scale of [`palaver_media::level`].
    #[must_use]
    pub fn loudest(&self) -> u8 {
        self.loudest.swap(0, Ordering::Relaxed)
    }

    /// What the last few seconds say of the microphone.
    #[must_use]
    pub fn finding(&self) -> Finding {
        Finding::from_code(self.finding.load(Ordering::Relaxed))
    }

    /// Whether the microphone has much noise of its own.
    #[must_use]
    pub fn noisy(&self) -> bool {
        self.noisy.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn found(&self) -> Found {
        self.found
            .lock()
            .map(|found| found.clone())
            .unwrap_or_default()
    }
}

/// How long the sound that tries a speaker lasts, in samples at 48 kHz (0.6 s), and
/// how its two notes are pitched.
const TRIED_SAMPLES: usize = 28_800;
const NOTES: [f32; 2] = [660.0, 880.0];

/// One frame of the sound that tries a speaker: the first note, then the second,
/// each fading away. `at` is how many samples have gone before, at 48 kHz.
#[expect(
    clippy::cast_precision_loss,
    reason = "a count of samples within a second, far below where a float loses any"
)]
fn tried_frame(frame: &mut [f32], at: usize) {
    let half = TRIED_SAMPLES / 2;
    for (step, sample) in frame.iter_mut().enumerate() {
        let now = at + step;
        let (note, into) = (NOTES[(now / half).min(1)], now % half);
        let fade = 1.0 - into as f32 / half as f32;
        let turn = core::f32::consts::TAU * note * now as f32 / 48_000.0;
        *sample = 0.25 * fade * turn.sin();
    }
}

/// Play a short sound on the speaker called `name`, or on the system's own, to hear
/// that it is the right one. It is heard here alone: nothing of it goes to a meeting.
pub fn try_speaker(name: Option<String>) {
    std::thread::spawn(move || {
        let Ok(speaker) = Speaker::open_named(name.as_deref(), Channels::Mono) else {
            return;
        };
        let mut frame = vec![0.0; Channels::Mono.frame_len()];
        let len = frame.len().max(1);
        for at in 0..TRIED_SAMPLES / len {
            tried_frame(&mut frame, at * len);
            speaker.push(&frame);
            let _ = speaker.wait_for_room(frame.len(), Duration::from_millis(200));
        }
        // Until the last of it has been taken, the speaker is kept.
        let _ = speaker.wait_for_room(1, Duration::from_secs(1));
    });
}

impl Drop for MicCheck {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame of a steady tone at `amplitude`; nought gives exact silence.
    fn frame(amplitude: f32) -> Vec<f32> {
        (0..Channels::Mono.frame_len())
            .map(|n| if n % 2 == 0 { amplitude } else { -amplitude })
            .collect()
    }

    /// An ear that has heard each of `stretches`: so many frames at an amplitude.
    /// Before them the device opened with half a second of loud sound, as some do,
    /// which must count for nothing in any of what follows.
    fn heard(stretches: &[(usize, f32)]) -> Ear {
        let mut ear = Ear::default();
        for _ in 0..OPENING {
            ear.hear(&frame(VOICE));
        }
        for (frames, amplitude) in stretches {
            for _ in 0..*frames {
                ear.hear(&frame(*amplitude));
            }
        }
        ear
    }

    /// The hiss of a room, a faint voice and an ordinary one: -70, -50 and -30 dB.
    const ROOM: f32 = 0.0003;
    const FAINT: f32 = 0.003;
    const VOICE: f32 = 0.03;

    #[test]
    fn it_says_nothing_until_it_has_heard_a_second() {
        assert_eq!(heard(&[(49, VOICE)]).finding(), Finding::TooSoon);
        assert_eq!(heard(&[(50, VOICE)]).finding(), Finding::Good);
    }

    #[test]
    fn what_a_device_opens_with_is_not_judged() {
        // A burst as the microphone opens, and then the room: nobody has spoken.
        let mut ear = Ear::default();
        for _ in 0..20 {
            ear.hear(&frame(VOICE));
        }
        for _ in 0..60 {
            ear.hear(&frame(ROOM));
        }
        assert_eq!(ear.finding(), Finding::NothingSaid);
    }

    #[test]
    fn keys_struck_are_not_a_voice_however_many() {
        // Five seconds of typing, eight keys a second: each a frame or two of sound
        // as loud as a voice, and the room between.
        let typing: Vec<(usize, f32)> = (0..40).flat_map(|_| [(2, VOICE), (4, ROOM)]).collect();
        assert_eq!(heard(&typing).finding(), Finding::NothingSaid);
        let softly: Vec<(usize, f32)> = (0..40).flat_map(|_| [(2, FAINT), (4, ROOM)]).collect();
        assert_eq!(heard(&softly).finding(), Finding::NothingSaid);
        // Words, with breaths between, are: each lasts.
        let speaking: Vec<(usize, f32)> = (0..8).flat_map(|_| [(15, VOICE), (10, ROOM)]).collect();
        assert_eq!(heard(&speaking).finding(), Finding::Good);
        // And a voice is still found among the keys.
        let both: Vec<(usize, f32)> = (0..10)
            .flat_map(|_| [(2, VOICE), (4, ROOM), (12, FAINT), (4, ROOM)])
            .collect();
        assert_eq!(heard(&both).finding(), Finding::Faint);
    }

    #[test]
    fn a_room_with_nobody_speaking_is_waiting_for_a_voice() {
        assert_eq!(heard(&[(100, ROOM)]).finding(), Finding::NothingSaid);
        // A knock is not a voice: it takes a quarter second of sound.
        assert_eq!(
            heard(&[(100, ROOM), (5, VOICE), (50, ROOM)]).finding(),
            Finding::NothingSaid
        );
    }

    #[test]
    fn a_voice_is_good_or_faint_by_its_level() {
        assert_eq!(heard(&[(100, ROOM), (20, VOICE)]).finding(), Finding::Good);
        assert_eq!(heard(&[(100, ROOM), (20, FAINT)]).finding(), Finding::Faint);
        // And it is forgotten five seconds on.
        assert_eq!(
            heard(&[(20, VOICE), (250, ROOM)]).finding(),
            Finding::NothingSaid
        );
    }

    #[test]
    fn nothing_but_exact_silence_is_no_signal() {
        assert_eq!(heard(&[(100, 0.0)]).finding(), Finding::NoSignal);
        // A few silent frames as the device starts are not a sign of anything.
        assert_eq!(heard(&[(3, 0.0), (100, VOICE)]).finding(), Finding::Good);
    }

    #[test]
    fn silence_is_what_would_round_to_nothing_in_16_bits_and_not_only_exact_noughts() {
        // -100 dB: what a gate may leave behind.
        let residue = 0.00001;
        assert_eq!(heard(&[(100, residue)]).finding(), Finding::NoSignal);
        let gated = [(30, residue), (20, FAINT), (30, residue), (20, FAINT)];
        assert_eq!(heard(&gated).finding(), Finding::Processed);
        // The same faint voice over a room's hiss is only faint.
        let open = [(30, ROOM), (20, FAINT), (30, ROOM), (20, FAINT)];
        assert_eq!(heard(&open).finding(), Finding::Faint);
    }

    #[test]
    fn sound_with_exact_silence_between_is_a_microphone_already_processed() {
        let gated = [(30, 0.0), (20, FAINT), (30, 0.0), (20, VOICE)];
        assert_eq!(heard(&gated).finding(), Finding::Processed);
        // It stays so through the silence of nobody speaking, however long.
        let mut ear = heard(&gated);
        for _ in 0..600 {
            ear.hear(&frame(0.0));
        }
        assert_eq!(ear.finding(), Finding::Processed);
        // And is taken back once the microphone gives a room's sound again.
        for _ in 0..250 {
            ear.hear(&frame(ROOM));
        }
        assert_eq!(ear.finding(), Finding::NothingSaid);
    }

    #[test]
    fn a_microphone_is_noisy_when_it_is_loud_between_words() {
        // -40 dB between words, as one handheld's microphone gave.
        let loud_floor = 0.01;
        assert!(heard(&[(200, loud_floor), (50, VOICE)]).noisy());
        // A room's hiss is not, however much is said over it.
        assert!(!heard(&[(50, ROOM), (200, VOICE)]).noisy());
        assert!(!heard(&[(250, ROOM)]).noisy());
        // It takes five seconds to say so, and is not said of a gated microphone or of
        // one that gives nothing.
        assert!(!heard(&[(200, loud_floor)]).noisy());
        assert!(!heard(&[(100, 0.0), (150, loud_floor)]).noisy());
        assert!(!heard(&[(250, 0.0)]).noisy());
    }

    #[test]
    fn what_is_shown_does_not_change_oftener_than_can_be_read() {
        let at = Duration::from_secs;
        let mut held = Held::default();
        assert_eq!(held.show(Finding::TooSoon, at(0)), Finding::TooSoon);
        // Waiting for a voice gives way at once.
        assert_eq!(held.show(Finding::NothingSaid, at(1)), Finding::NothingSaid);
        assert_eq!(held.show(Finding::Faint, at(2)), Finding::Faint);
        // What is said of a voice stays, through a word that was not heard and one
        // that was heard well.
        assert_eq!(held.show(Finding::NothingSaid, at(3)), Finding::Faint);
        assert_eq!(held.show(Finding::Good, at(5)), Finding::Faint);
        // Its time up, it gives way to what is found then.
        assert_eq!(held.show(Finding::Good, at(6)), Finding::Good);
        assert_eq!(held.show(Finding::NothingSaid, at(9)), Finding::Good);
        assert_eq!(
            held.show(Finding::NothingSaid, at(10)),
            Finding::NothingSaid
        );
    }

    #[test]
    fn a_finding_survives_being_kept_as_a_number() {
        for finding in [
            Finding::TooSoon,
            Finding::NoSignal,
            Finding::Processed,
            Finding::NothingSaid,
            Finding::Faint,
            Finding::Good,
        ] {
            assert_eq!(Finding::from_code(finding.code()), finding);
        }
    }
}
