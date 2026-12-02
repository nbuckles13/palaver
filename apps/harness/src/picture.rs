//! Pictures on their way to the window.
//!
//! A [`Slot`] holds the newest picture of one tile. Whoever makes pictures (a camera, a
//! decoder, a pattern) puts each in; the window takes the newest when it draws, and is
//! woken when there is one. Nothing waits on anything: a picture not taken before the
//! next arrives is dropped, which is right for something to look at.
//!
//! [`Feed`] makes a moving pattern on a thread of its own, in place of a camera; and can
//! put each picture through the encoder and the decoder as well, to show what someone
//! at the far end would see and what that costs.

use crate::lab::Bench;
use palaver_camera::Camera;
use palaver_media::picture::{Pattern, Picture, Size};
use palaver_media::video::{Decode, Encode, Settings, SoftwareDecoder, SoftwareEncoder};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How many pictures a second a feed makes.
pub const PER_SECOND: u32 = 30;

type Wake = Box<dyn Fn() + Send>;

/// The newest picture of one tile.
#[derive(Default)]
pub struct Slot {
    newest: Mutex<Option<Arc<Picture>>>,
    /// How many pictures have been put in.
    count: AtomicU64,
    /// Whoever draws the picture.
    wake: Mutex<Option<Wake>>,
    /// Whoever works on it: a camera's picture is coded as well as drawn.
    work: Mutex<Option<Wake>>,
}

impl std::fmt::Debug for Slot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Slot")
            .field("count", &self.count())
            .finish_non_exhaustive()
    }
}

impl Slot {
    /// Put a picture in, in place of the one before, and wake whoever asked to be.
    pub fn put(&self, picture: Picture) {
        if let Ok(mut newest) = self.newest.lock() {
            *newest = Some(Arc::new(picture));
        }
        self.count.fetch_add(1, Ordering::Relaxed);
        for asked in [&self.wake, &self.work] {
            if let Ok(wake) = asked.lock()
                && let Some(wake) = wake.as_ref()
            {
                wake();
            }
        }
    }

    /// The newest picture, if it is newer than the one counted `seen`; with its count,
    /// to be given back the next time.
    #[must_use]
    pub fn newer_than(&self, seen: u64) -> Option<(u64, Arc<Picture>)> {
        let count = self.count.load(Ordering::Relaxed);
        if count == seen {
            return None;
        }
        let newest = self.newest.lock().ok()?.clone()?;
        Some((count, newest))
    }

    /// How many pictures have been put in.
    #[must_use]
    pub fn count(&self) -> u64 {
        self.count.load(Ordering::Relaxed)
    }

    /// Have `wake` called each time a picture is put in: for whoever draws it.
    pub fn on_new(&self, wake: impl Fn() + Send + 'static) {
        if let Ok(mut held) = self.wake.lock() {
            *held = Some(Box::new(wake));
        }
    }

    /// Have `wake` called each time a picture is put in, as well as whoever draws it
    /// is: for whoever works on the picture. The one asked last is the one called.
    pub fn on_new_for_work(&self, wake: impl Fn() + Send + 'static) {
        if let Ok(mut held) = self.work.lock() {
            *held = Some(Box::new(wake));
        }
    }
}

/// What coding a feed's pictures costs, over the last stretch of them from one key frame
/// to the next: a second with a key frame in it costs far more than one without.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cost {
    /// What was made, in bits a second.
    pub bitrate: u64,
    /// How long a picture took to encode, and a frame to decode, on average.
    pub encode: Duration,
    pub decode: Duration,
    /// Pictures the encoder let go to hold its rate.
    pub let_go: u32,
    /// Why coding stopped, if it did.
    pub failed: Option<String>,
}

/// Where a feed says what its coding costs, for whoever shows it.
#[derive(Debug, Default)]
pub struct Coding(Mutex<Cost>);

impl Coding {
    #[must_use]
    pub fn cost(&self) -> Cost {
        self.0.lock().map(|cost| cost.clone()).unwrap_or_default()
    }

    fn set(&self, cost: Cost) {
        if let Ok(mut held) = self.0.lock() {
            *held = cost;
        }
    }
}

/// The sums of a stretch of pictures, on the way to a [`Cost`].
#[derive(Default)]
struct Tally {
    pictures: u32,
    bytes: u64,
    encode: Duration,
    decode: Duration,
    let_go: u32,
}

impl Tally {
    /// What these sums come to, for pictures made `per_second`.
    fn cost(&self, per_second: u32) -> Cost {
        let each = |sum: Duration| sum / self.pictures.max(1);
        Cost {
            bitrate: self
                .bytes
                .saturating_mul(8)
                .saturating_mul(u64::from(per_second))
                / u64::from(self.pictures.max(1)),
            encode: each(self.encode),
            decode: each(self.decode),
            let_go: self.let_go,
            failed: None,
        }
    }
}

/// What makes this machine's own pictures and puts them into a slot, until dropped: a
/// moving pattern thirty times a second, or a camera as often as it gives one.
pub struct Feed {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// Why it stopped by itself, if it did: a camera may be unplugged.
    trouble: Arc<Mutex<Option<String>>>,
    /// Whether its thread waits on a device, and so cannot be waited for in turn.
    waits_on_a_device: bool,
}

/// A camera that opened: what it is called, how large its pictures are, and how it
/// gives them, in words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub name: String,
    pub size: Size,
    pub mode: String,
}

/// What came of opening a camera: what it is, or why there is none.
pub type CameraFound = Result<Opened, String>;

/// The size asked of a camera: it gives this, or the nearest it has below.
pub const WANTED: (u32, u32) = (1280, 720);
/// How long a camera is given to open before the window goes on without it.
const OPENING: Duration = Duration::from_secs(5);

impl Feed {
    /// Start making `speaker`'s pattern, `size` large, into `slot`.
    #[must_use]
    pub fn pattern(slot: Arc<Slot>, size: Size, speaker: u32) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            let mut pattern = Pattern::new(size, speaker);
            let every = Duration::from_secs(1) / PER_SECOND;
            let mut due = Instant::now();
            while !stopping.load(Ordering::Relaxed) {
                slot.put(pattern.next_picture());
                due += every;
                std::thread::park_timeout(due.saturating_duration_since(Instant::now()));
            }
        });
        Self {
            stop,
            thread: Some(thread),
            trouble: Arc::default(),
            waits_on_a_device: false,
        }
    }

    /// Open the system's camera and put its pictures into `slot`. Waits until it has
    /// opened, or will not: with what it is, or why there is none.
    ///
    /// A camera quicker than [`PER_SECOND`] has the pictures between let go, so that
    /// no more are coded than the meeting was told of. Whether the camera keeps its
    /// pace in a dim room is as `bench` says, whenever that changes.
    pub fn camera(slot: Arc<Slot>, bench: Arc<Bench>) -> (Self, Result<Opened, String>) {
        let (feed, opened) = Self::camera_opening(slot, bench, None);
        let found = opened
            .recv_timeout(OPENING)
            .unwrap_or_else(|_| Err(String::from("the camera did not open in time")));
        if found.is_err() {
            // Whatever the thread is still doing, it is to stop when it can.
            feed.stop.store(true, Ordering::Relaxed);
        }
        (feed, found)
    }

    /// As [`Feed::camera`], without waiting: what the camera is, or why there is
    /// none, is sent once it is known. The camera is the one called `which`, or the
    /// system's first.
    #[must_use]
    pub fn camera_opening(
        slot: Arc<Slot>,
        bench: Arc<Bench>,
        which: Option<String>,
    ) -> (Self, Receiver<CameraFound>) {
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let trouble = Arc::new(Mutex::new(None));
        let troubled = Arc::clone(&trouble);
        let (opening, opened) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            // A camera is read on the thread that opened it.
            let opened = Camera::open_named(which.as_deref(), WANTED.0, WANTED.1, PER_SECOND);
            let mut camera = match opened {
                Ok(camera) => camera,
                Err(error) => {
                    let _ = opening.send(Err(error.to_string()));
                    return;
                }
            };
            let _ = opening.send(Ok(Opened {
                name: camera.name().to_owned(),
                size: camera.size(),
                mode: camera.mode().to_string(),
            }));
            // A little under the time between two pictures, so that a camera that
            // keeps the pace exactly, give or take, loses none.
            let least = Duration::from_secs(1) / PER_SECOND * 3 / 4;
            let mut put_at: Option<Instant> = None;
            // Whether it may slow down in a dim room is told once, however an earlier
            // run or another program left it, and at each change after.
            let mut held = None;
            while !stopping.load(Ordering::Relaxed) {
                let steady = bench.get().steady;
                if held != Some(steady) {
                    held = Some(steady);
                    let _ = camera.hold_pace(steady);
                }
                let ended = match camera.next_picture() {
                    Ok(Some(picture)) => {
                        let now = Instant::now();
                        if put_at.is_none_or(|at| now.duration_since(at) >= least) {
                            put_at = Some(now);
                            slot.put(picture);
                        }
                        continue;
                    }
                    Ok(None) => String::from("the camera was taken away"),
                    Err(error) => error.to_string(),
                };
                if let Ok(mut trouble) = troubled.lock() {
                    *trouble = Some(ended);
                }
                return;
            }
        });
        let feed = Self {
            stop,
            thread: Some(thread),
            trouble,
            waits_on_a_device: true,
        };
        (feed, opened)
    }

    /// Why it stopped by itself, if it did.
    #[must_use]
    pub fn trouble(&self) -> Option<String> {
        self.trouble.lock().ok()?.clone()
    }
}

impl Feed {
    /// As [`Feed::pattern`], and each picture is also encoded and decoded again, as it
    /// would be for someone at the far end, and what comes back put into `back`. What
    /// that costs is said in `coding` once a second.
    #[must_use]
    pub fn coded(
        raw: Arc<Slot>,
        back: Arc<Slot>,
        coding: Arc<Coding>,
        settings: Settings,
        speaker: u32,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            // The codec is made on the thread that uses it.
            let both = SoftwareEncoder::new(settings)
                .and_then(|encoder| SoftwareDecoder::new().map(|decoder| (encoder, decoder)));
            let (mut encoder, mut decoder) = match both {
                Ok(both) => both,
                Err(error) => {
                    return coding.set(Cost {
                        failed: Some(error.to_string()),
                        ..Cost::default()
                    });
                }
            };
            let mut pattern = Pattern::new(settings.size, speaker);
            let every = Duration::from_secs(1) / settings.per_second.max(1);
            let mut due = Instant::now();
            let mut tally = Tally::default();
            // From one key frame to the next, and a second at the least.
            let stretch = settings
                .key_every
                .unwrap_or(settings.per_second)
                .max(settings.per_second)
                .max(1);
            let mut bytes = Vec::new();
            while !stopping.load(Ordering::Relaxed) {
                let picture = pattern.next_picture();
                let began = Instant::now();
                let kind = encoder.encode(&picture, &mut bytes);
                tally.encode += began.elapsed();
                raw.put(picture);
                tally.pictures += 1;
                let back_again = match kind {
                    Ok(Some(_)) => {
                        tally.bytes += bytes.len() as u64;
                        let began = Instant::now();
                        let picture = decoder.decode(&bytes);
                        tally.decode += began.elapsed();
                        picture
                    }
                    Ok(None) => {
                        tally.let_go += 1;
                        Ok(None)
                    }
                    Err(error) => Err(error),
                };
                match back_again {
                    Ok(Some(picture)) => back.put(picture),
                    Ok(None) => {}
                    Err(error) => {
                        return coding.set(Cost {
                            failed: Some(error.to_string()),
                            ..Cost::default()
                        });
                    }
                }
                if tally.pictures >= stretch {
                    coding.set(std::mem::take(&mut tally).cost(settings.per_second));
                }
                due += every;
                std::thread::park_timeout(due.saturating_duration_since(Instant::now()));
            }
        });
        Self {
            stop,
            thread: Some(thread),
            trouble: Arc::default(),
            waits_on_a_device: false,
        }
    }
}

impl Drop for Feed {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            // A pattern's thread is woken and ends at once. A camera's is waiting on
            // the camera, which may never give another picture: it is left to end
            // when it can, and the camera is let go there.
            if self.waits_on_a_device && !thread.is_finished() {
                return;
            }
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size() -> Size {
        Size::new(16, 8).unwrap_or_else(|| unreachable!())
    }

    #[test]
    fn a_slot_gives_only_what_is_newer_and_drops_what_was_not_taken() {
        let slot = Slot::default();
        assert!(slot.newer_than(0).is_none());
        let mut pattern = Pattern::new(size(), 1);
        let (first, second) = (pattern.next_picture(), pattern.next_picture());
        slot.put(first);
        slot.put(second.clone());
        // Two were put in; the newest is the one given, once.
        let Some((seen, newest)) = slot.newer_than(0) else {
            unreachable!()
        };
        assert_eq!((seen, &*newest), (2, &second));
        assert!(slot.newer_than(seen).is_none());
    }

    #[test]
    fn whoever_asked_is_woken_for_each_picture() {
        let slot = Slot::default();
        let woken = Arc::new(AtomicU64::new(0));
        let counting = Arc::clone(&woken);
        slot.on_new(move || {
            counting.fetch_add(1, Ordering::Relaxed);
        });
        slot.put(Picture::black(size()));
        slot.put(Picture::black(size()));
        assert_eq!(woken.load(Ordering::Relaxed), 2);
        // Whoever works on the picture is woken as well, not instead.
        let working = Arc::clone(&woken);
        slot.on_new_for_work(move || {
            working.fetch_add(10, Ordering::Relaxed);
        });
        slot.put(Picture::black(size()));
        assert_eq!(woken.load(Ordering::Relaxed), 13);
    }

    #[test]
    fn a_coded_feed_gives_the_picture_back() {
        let (raw, back) = (Arc::new(Slot::default()), Arc::new(Slot::default()));
        let coding = Arc::new(Coding::default());
        let (made, pictures) = std::sync::mpsc::channel();
        back.on_new(move || {
            let _ = made.send(());
        });
        // A thousand a second, so that the test does not wait on the clock.
        let settings = Settings {
            per_second: 1000,
            ..Settings::new(Size::new(64, 36).unwrap_or_else(|| unreachable!()), 200_000)
        };
        let feed = Feed::coded(
            Arc::clone(&raw),
            Arc::clone(&back),
            Arc::clone(&coding),
            settings,
            1,
        );
        for _ in 0..5 {
            assert!(pictures.recv_timeout(Duration::from_secs(10)).is_ok());
        }
        drop(feed);
        let Some((_, came_back)) = back.newer_than(0) else {
            unreachable!()
        };
        assert_eq!(came_back.size(), settings.size);
        assert_eq!(coding.cost().failed, None);
        assert!(raw.count() >= back.count());
    }

    #[test]
    fn a_seconds_sums_become_a_rate_and_what_each_picture_cost() {
        // Two seconds of pictures at thirty a second.
        let tally = Tally {
            pictures: 60,
            bytes: 120_000,
            encode: Duration::from_millis(120),
            decode: Duration::from_millis(30),
            let_go: 2,
        };
        assert_eq!(
            tally.cost(30),
            Cost {
                bitrate: 480_000,
                encode: Duration::from_millis(2),
                decode: Duration::from_micros(500),
                let_go: 2,
                failed: None,
            }
        );
        // Nothing made is nothing spent, and not a division by nothing.
        assert_eq!(Tally::default().cost(30), Cost::default());
    }

    #[test]
    fn a_coded_feed_that_cannot_start_says_why() {
        let coding = Arc::new(Coding::default());
        let odd = Settings::new(Size::new(63, 36).unwrap_or_else(|| unreachable!()), 200_000);
        let feed = Feed::coded(
            Arc::new(Slot::default()),
            Arc::new(Slot::default()),
            Arc::clone(&coding),
            odd,
            1,
        );
        // Dropping waits for its thread, which has ended by itself.
        drop(feed);
        assert!(coding.cost().failed.is_some());
    }

    #[test]
    fn a_feed_makes_pictures_until_it_is_dropped() {
        let slot = Arc::new(Slot::default());
        let (made, pictures) = std::sync::mpsc::channel();
        slot.on_new(move || {
            let _ = made.send(());
        });
        let feed = Feed::pattern(Arc::clone(&slot), size(), 2);
        for _ in 0..3 {
            assert!(pictures.recv_timeout(Duration::from_secs(5)).is_ok());
        }
        // Dropping it waits for its thread to end: nothing is made after.
        drop(feed);
        let stopped = slot.count();
        assert!(stopped >= 3);
        while pictures.try_recv().is_ok() {}
        assert_eq!(slot.count(), stopped);
    }
}
