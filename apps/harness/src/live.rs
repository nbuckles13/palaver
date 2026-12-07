//! A [`Voice`] on the system's devices, on a thread of its own.
//!
//! The thread opens the speaker and the microphone (a device's stream has to stay on
//! the thread that opened it), then turns the voice each time the speaker has taken
//! sound. It ends when told to, or when the codec fails, and gives the call back.

use crate::check::Finding;
use crate::voice::{Turn, Voice};
use palaver_media::Channels;
use palaver_media::process::{NoiseStrength, Settings};
use palaver_sdk::{Call, VoiceGauge};
use palaver_sound::{Device, Microphone, SoundError, Speaker};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How much sound is kept waiting for the speaker, unless told otherwise.
pub const AHEAD_MS: u32 = 20;

/// What can be tried at different settings, to find how little delay a network allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tuning {
    /// The least delay each voice's jitter buffer may aim for, in frames of 20 ms.
    pub floor_frames: u32,
    /// How many frames the jitter buffer adds to what the lateness seen calls for.
    pub margin_frames: u32,
    /// How much sound is kept waiting for the speaker, in milliseconds.
    pub lead_ms: u32,
    /// How hard the microphone's steady noise is turned down. `None` leaves it to the
    /// ear: as usual, and harder for a microphone found to have much noise of its own.
    pub noise: Option<NoiseStrength>,
}

/// Which microphone and speaker to carry sound on, by the system's names for them.
/// `None` is the system's own: whichever it has as its default when sound starts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Devices {
    pub microphone: Option<String>,
    pub speaker: Option<String>,
}

/// The microphones or the speakers there are to choose among, by name, and which of
/// them the system has as its default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listed {
    pub names: Vec<String>,
    pub usual: Option<String>,
}

impl Default for Tuning {
    /// No floor and no margin in the jitter buffer, which starts at its two frames and
    /// comes down as far as the network allows; 20 ms waiting for the speaker.
    fn default() -> Self {
        Self {
            floor_frames: 0,
            margin_frames: 0,
            lead_ms: AHEAD_MS,
            noise: None,
        }
    }
}

impl Tuning {
    /// `jitter` with this tuning's floor and margin.
    #[must_use]
    pub const fn applied(
        self,
        mut jitter: palaver_media::jitter::Config,
    ) -> palaver_media::jitter::Config {
        jitter.min_delay_frames = self.floor_frames;
        jitter.margin_frames = self.margin_frames;
        jitter
    }

    /// Every kind of cleaning, with noise turned down as hard as this tuning says, or
    /// as usual to begin with where it is left to the ear.
    #[must_use]
    pub fn cleaning(self) -> Settings {
        Settings {
            noise_strength: self.noise.unwrap_or_default(),
            ..Settings::default()
        }
    }
}
/// How long a turn waits for the speaker before looking at the microphone anyway.
const PATIENCE: Duration = Duration::from_millis(20);

/// The voices' gauges are refreshed once in this many turns: they change slowly, and
/// gathering them takes a lock.
const GAUGE_EVERY: u32 = 10;

/// What the thread has been doing, for whoever shows it.
#[derive(Debug, Default)]
pub struct Meter {
    loudest: AtomicU8,
    voices: AtomicUsize,
    captured: AtomicU64,
    sent: AtomicU64,
    /// Bytes of coded sound sent on.
    sent_bytes: AtomicU64,
    played: AtomicU64,
    /// In microseconds of sound.
    starved: AtomicU64,
    dropped: AtomicU64,
    /// The longest stretch between two turns, in microseconds, since the last reading.
    longest_gap: AtomicU64,
    /// The most frames the microphone had waiting at one turn, since the last reading.
    largest_burst: AtomicUsize,
    /// How many turns found more than one frame waiting from the microphone.
    stalls: AtomicU64,
    voices_now: Mutex<Vec<VoiceGauge>>,
    /// The most that waited for the speaker, in microseconds of sound, since the last
    /// reading.
    lead: AtomicU64,
    /// A [`Finding`], as its number.
    microphone: AtomicU8,
    /// Whether noise is being turned down at "high" or harder.
    noise_high: AtomicBool,
}

/// A reading of the [`Meter`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reading {
    /// The loudest frame from the microphone since the last reading, after cleaning.
    pub loudest: u8,
    /// How many voices are being played.
    pub voices: usize,
    /// Frames the microphone has given, frames of those sent on, and frames played.
    pub captured: u64,
    pub sent: u64,
    pub played: u64,
    /// How many bytes the frames sent on came to, coded.
    pub sent_bytes: u64,
    /// How much sound the speaker wanted and did not get since it was first given some,
    /// and how much it was too slow to take.
    pub starved: Duration,
    pub dropped: Duration,
    /// The longest the sound thread went between two turns since the last reading. It
    /// should be about how often the speaker takes sound (10 ms); much more means the
    /// thread was kept waiting for the processor.
    pub longest_gap: Duration,
    /// The most frames the microphone had waiting at one turn since the last reading.
    /// One is right. More means frames are sent in bursts, which the far end's jitter
    /// buffer takes for a bad network.
    pub largest_burst: usize,
    /// How many times the microphone has stalled since the sound began: turns that
    /// found more than one frame waiting, where one is right.
    pub stalls: u64,
    /// How each voice being played is faring.
    pub gauges: Vec<VoiceGauge>,
    /// The most sound that waited for the speaker since the last reading: how long
    /// after a frame is made it is played.
    pub lead: Duration,
    /// What the last few seconds say of the microphone, as the device gives it.
    pub microphone: Finding,
    /// Whether the microphone's noise is being turned down harder than usual.
    pub noise_high: bool,
}

impl Meter {
    fn note(&self, turn: Turn, starved_and_dropped: (u64, u64)) {
        self.loudest.fetch_max(turn.loudest, Ordering::Relaxed);
        if turn.played > 0 {
            self.voices.store(turn.voices, Ordering::Relaxed);
        }
        self.captured
            .fetch_add(turn.captured as u64, Ordering::Relaxed);
        self.sent.fetch_add(turn.sent as u64, Ordering::Relaxed);
        self.played.fetch_add(turn.played as u64, Ordering::Relaxed);
        self.starved.store(starved_and_dropped.0, Ordering::Relaxed);
        self.dropped.store(starved_and_dropped.1, Ordering::Relaxed);
        self.largest_burst
            .fetch_max(turn.captured, Ordering::Relaxed);
        if turn.captured > 1 {
            self.stalls.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn note_lead(&self, lead: Duration) {
        let micros = u64::try_from(lead.as_micros()).unwrap_or(u64::MAX);
        self.lead.fetch_max(micros, Ordering::Relaxed);
    }

    fn note_gap(&self, gap: Duration) {
        let micros = u64::try_from(gap.as_micros()).unwrap_or(u64::MAX);
        self.longest_gap.fetch_max(micros, Ordering::Relaxed);
    }

    fn note_microphone(&self, finding: Finding, noise: Option<NoiseStrength>) {
        self.microphone.store(finding.code(), Ordering::Relaxed);
        let high = matches!(noise, Some(NoiseStrength::High | NoiseStrength::VeryHigh));
        self.noise_high.store(high, Ordering::Relaxed);
    }

    fn note_gauges(&self, gauges: Vec<VoiceGauge>, sent_bytes: u64) {
        self.sent_bytes.store(sent_bytes, Ordering::Relaxed);
        if let Ok(mut now) = self.voices_now.lock() {
            *now = gauges;
        }
    }

    /// What has happened. The loudest level, the longest gap and the largest burst start
    /// again from here.
    pub fn read(&self) -> Reading {
        Reading {
            loudest: self.loudest.swap(0, Ordering::Relaxed),
            voices: self.voices.load(Ordering::Relaxed),
            captured: self.captured.load(Ordering::Relaxed),
            sent: self.sent.load(Ordering::Relaxed),
            played: self.played.load(Ordering::Relaxed),
            sent_bytes: self.sent_bytes.load(Ordering::Relaxed),
            starved: Duration::from_micros(self.starved.load(Ordering::Relaxed)),
            dropped: Duration::from_micros(self.dropped.load(Ordering::Relaxed)),
            longest_gap: Duration::from_micros(self.longest_gap.swap(0, Ordering::Relaxed)),
            largest_burst: self.largest_burst.swap(0, Ordering::Relaxed),
            stalls: self.stalls.load(Ordering::Relaxed),
            gauges: self
                .voices_now
                .lock()
                .map(|now| now.clone())
                .unwrap_or_default(),
            lead: Duration::from_micros(self.lead.swap(0, Ordering::Relaxed)),
            microphone: Finding::from_code(self.microphone.load(Ordering::Relaxed)),
            noise_high: self.noise_high.load(Ordering::Relaxed),
        }
    }
}

/// The devices could not be opened.
pub struct Failed {
    pub error: SoundError,
    /// The call, unused, to be stopped; `None` only if the sound thread panicked.
    pub call: Option<Call>,
}

/// A voice running on the system's devices.
pub struct Live {
    stop: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
    thread: JoinHandle<Call>,
    meter: Arc<Meter>,
    microphone: Device,
    speaker: Device,
}

impl Live {
    /// Open the speaker and microphone `devices` names and start carrying `call` on
    /// them. `call` must send one channel and play `playout`. From `tuning` come how much
    /// sound is kept waiting for the speaker, and whether the strength of the noise
    /// suppression is left to the ear.
    ///
    /// # Errors
    ///
    /// When either device cannot be opened; the call comes back with the reason.
    pub fn start(
        call: Call,
        cleaning: Option<Settings>,
        playout: Channels,
        tuning: Tuning,
        devices: Devices,
    ) -> Result<Self, Box<Failed>> {
        let lead_ms = tuning.lead_ms;
        let stop = Arc::new(AtomicBool::new(false));
        let muted = Arc::new(AtomicBool::new(false));
        let muting = Arc::clone(&muted);
        let meter = Arc::new(Meter::default());
        let (opened, found) = mpsc::channel();
        let (stopping, metering) = (Arc::clone(&stop), Arc::clone(&meter));
        let thread = std::thread::spawn(move || {
            // The speaker first: what the microphone gathers while the other opens
            // would be sent late.
            let both =
                Speaker::open_named(devices.speaker.as_deref(), playout).and_then(|speaker| {
                    Microphone::open_named(devices.microphone.as_deref(), Channels::Mono)
                        .map(|mic| (mic, speaker))
                });
            let (microphone, speaker) = match both {
                Ok(both) => both,
                Err(error) => {
                    let _ = opened.send(Err(error));
                    return call;
                }
            };
            let _ = opened.send(Ok((microphone.device().clone(), speaker.device().clone())));
            let rate = u64::from(speaker.device().format.rate);
            let ahead = usize::try_from(rate.saturating_mul(u64::from(lead_ms)) / 1000)
                .unwrap_or(usize::MAX);
            let mut voice = Voice::new(call, microphone, speaker, cleaning, playout, ahead);
            voice.set_noise_by_ear(tuning.noise.is_none());
            let mut last = Instant::now();
            let mut turns = 0u32;
            while !stopping.load(Ordering::Relaxed) {
                // Room or no room, the microphone is looked at as often as this.
                let _ = voice.speaker().wait_for_room(ahead, PATIENCE);
                let now = Instant::now();
                metering.note_gap(now.saturating_duration_since(last));
                last = now;
                voice.set_muted(muting.load(Ordering::Relaxed));
                let Ok(turn) = voice.turn() else { break };
                // Samples at the speaker's rate, as microseconds of sound.
                let micros = |samples: u64| samples.saturating_mul(1_000_000) / rate.max(1);
                let (starved, dropped) = voice.speaker().starved_and_dropped();
                metering.note(turn, (micros(starved), micros(dropped)));
                let waiting = u64::try_from(turn.waiting).unwrap_or(u64::MAX);
                metering.note_lead(Duration::from_micros(micros(waiting)));
                turns = turns.wrapping_add(1);
                if turns.is_multiple_of(GAUGE_EVERY) {
                    metering.note_gauges(voice.gauges(), voice.sent_bytes());
                    metering.note_microphone(voice.microphone_finding(), voice.noise_strength());
                }
            }
            voice.into_call()
        });
        match found.recv() {
            Ok(Ok((microphone, speaker))) => Ok(Self {
                stop,
                muted,
                thread,
                meter,
                microphone,
                speaker,
            }),
            Ok(Err(error)) => Err(Box::new(Failed {
                error,
                call: thread.join().ok(),
            })),
            // The thread ended without a word, which takes a panic in a device's code.
            Err(_) => Err(Box::new(Failed {
                error: SoundError::Stream(String::from("the sound thread ended")),
                call: thread.join().ok(),
            })),
        }
    }

    #[must_use]
    pub const fn microphone(&self) -> &Device {
        &self.microphone
    }

    #[must_use]
    pub const fn speaker(&self) -> &Device {
        &self.speaker
    }

    #[must_use]
    pub fn meter(&self) -> &Meter {
        &self.meter
    }

    /// Stop sending what the microphone gives, or start again.
    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    /// Whether the thread is still carrying sound; it stops by itself if the codec fails.
    #[must_use]
    pub fn running(&self) -> bool {
        !self.thread.is_finished()
    }

    /// Stop carrying sound and give the call back. `None` if the thread panicked.
    #[must_use]
    pub fn stop(self) -> Option<Call> {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.join().ok()
    }
}
