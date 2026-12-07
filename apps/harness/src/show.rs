//! The pictures of a meeting, between the node and the window.
//!
//! The window gives the session a [`Screen`]: the slot its own pictures are put in (a
//! camera's or a pattern's), and a slot for the picture of someone else. While a meeting
//! lasts, a [`Show`] runs a thread between those and the node: what is in the first is
//! coded and sent while somebody watches, and what the node is given of the track it
//! watches is decoded into the second.
//!
//! Coding is on a thread of its own because it takes milliseconds, which neither the
//! network nor the window has to spare. The work of each turn is in [`Projector`], which
//! never waits, so that tests can turn it by hand.

use crate::lab::Bench;
use crate::picture::{PER_SECOND, Slot};
use palaver_media::picture::Picture;
use palaver_media::video::{
    CameraEncoder, Decode, Encode, Error, Kind, Prefer, Settings, SoftwareDecoder,
};
use palaver_proto::ParticipantId;
use palaver_sdk::{Offer, Pictures, Status, VideoPort, VideoTrack};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use tokio::sync::watch;

/// How long the thread rests if no picture wakes it: how late, at most, it sees what
/// is not a picture (a tile drawn larger, a setting of the Lab, a change of plan).
const REST: Duration = Duration::from_millis(50);
/// The rate a picture is coded at when its track does not say, in bits a second.
const BITRATE: u32 = 500_000;
/// The least height coded on the graphics hardware. Below it the processor is as
/// quick, starts at once, and leaves the hardware's few encoders for the sizes they help.
pub const HARDWARE_FROM: u32 = 360;

/// What coding has come to so far, one way.
#[derive(Debug, Default)]
pub struct Count {
    frames: AtomicU64,
    /// How many of the frames were key frames.
    keys: AtomicU64,
    bytes: AtomicU64,
    nanos: AtomicU64,
    /// Whether the newest was coded on the graphics hardware.
    hardware: AtomicBool,
}

/// A [`Count`] as it stood at one moment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counted {
    pub frames: u64,
    pub keys: u64,
    pub bytes: u64,
    pub spent: Duration,
}

impl Count {
    fn add(&self, bytes: usize, spent: Duration, key: bool) {
        self.frames.fetch_add(1, Ordering::Relaxed);
        self.keys.fetch_add(u64::from(key), Ordering::Relaxed);
        self.bytes.fetch_add(bytes as u64, Ordering::Relaxed);
        let nanos = u64::try_from(spent.as_nanos()).unwrap_or(u64::MAX);
        self.nanos.fetch_add(nanos, Ordering::Relaxed);
    }

    #[must_use]
    pub fn read(&self) -> Counted {
        Counted {
            frames: self.frames.load(Ordering::Relaxed),
            keys: self.keys.load(Ordering::Relaxed),
            bytes: self.bytes.load(Ordering::Relaxed),
            spent: Duration::from_nanos(self.nanos.load(Ordering::Relaxed)),
        }
    }
}

/// What a meeting's pictures cost, for whoever shows it.
#[derive(Debug, Default)]
pub struct Meter {
    /// Frames coded to send, for each size of the camera, by what the size is called.
    sent: Mutex<BTreeMap<Vec<u8>, Arc<Count>>>,
    failed: Mutex<Option<String>>,
}

impl Meter {
    /// Where what is coded of the size called `name` is counted.
    #[must_use]
    pub fn sent_of(&self, name: &[u8]) -> Arc<Count> {
        let Ok(mut sent) = self.sent.lock() else {
            return Arc::default();
        };
        Arc::clone(sent.entry(name.to_vec()).or_default())
    }

    /// What has been coded of each size so far, by what the size is called.
    #[must_use]
    pub fn sent_by_size(&self) -> Vec<(Vec<u8>, Counted)> {
        self.sent.lock().map_or_else(
            |_| Vec::new(),
            |sent| {
                sent.iter()
                    .map(|(name, count)| (name.clone(), count.read()))
                    .collect()
            },
        )
    }

    /// What has been coded of every size together.
    #[must_use]
    pub fn sent_total(&self) -> Counted {
        self.sent_by_size()
            .into_iter()
            .fold(Counted::default(), |sum, (_, each)| Counted {
                frames: sum.frames.saturating_add(each.frames),
                keys: sum.keys.saturating_add(each.keys),
                bytes: sum.bytes.saturating_add(each.bytes),
                spent: sum.spent.saturating_add(each.spent),
            })
    }

    /// Of the sizes of the camera that have been coded, how many were last coded on
    /// the graphics hardware, and how many there are.
    #[must_use]
    pub fn on_hardware(&self) -> (usize, usize) {
        let Ok(sent) = self.sent.lock() else {
            return (0, 0);
        };
        let coded = sent.values().filter(|count| count.read().frames > 0);
        let (mut hardware, mut all) = (0usize, 0usize);
        for count in coded {
            all = all.saturating_add(1);
            if count.hardware.load(Ordering::Relaxed) {
                hardware = hardware.saturating_add(1);
            }
        }
        (hardware, all)
    }

    /// Why the pictures stopped, one way or both, if they did.
    #[must_use]
    pub fn failed(&self) -> Option<String> {
        self.failed.lock().ok()?.clone()
    }

    fn fail(&self, why: &Error) {
        if let Ok(mut failed) = self.failed.lock() {
            *failed = Some(why.to_string());
        }
    }
}

/// A codec that counts what it does.
pub struct Timed<C> {
    codec: C,
    count: Arc<Count>,
}

impl<E: Encode> Encode for Timed<E> {
    fn encode(&mut self, picture: &Picture, out: &mut Vec<u8>) -> Result<Option<Kind>, Error> {
        let began = std::time::Instant::now();
        let kind = self.codec.encode(picture, out)?;
        if kind.is_some() {
            let key = kind == Some(Kind::Key);
            self.count.add(out.len(), began.elapsed(), key);
            let hardware = self.codec.on_hardware();
            self.count.hardware.store(hardware, Ordering::Relaxed);
        }
        Ok(kind)
    }

    fn ask_for_key(&mut self) {
        self.codec.ask_for_key();
    }

    fn on_hardware(&self) -> bool {
        self.codec.on_hardware()
    }
}

impl<D: Decode> Decode for Timed<D> {
    fn decode(&mut self, coded: &[u8]) -> Result<Option<Picture>, Error> {
        let began = std::time::Instant::now();
        let picture = self.codec.decode(coded)?;
        self.count
            .add(coded.len(), began.elapsed(), holds_key_frame(coded));
        Ok(picture)
    }
}

/// Whether a coded frame, as an H.264 byte stream, holds a key frame: a slice of the
/// kind every picture after it can be decoded from (an IDR slice, unit type 5).
#[must_use]
pub fn holds_key_frame(coded: &[u8]) -> bool {
    // Each unit follows the bytes 0, 0, 1; its kind is the low five bits of the next.
    coded
        .windows(4)
        .any(|at| matches!(at, [0, 0, 1, kind] if kind & 0x1f == 5))
}

/// One of the others' pictures: where it is put, and what decoding it has come to.
#[derive(Debug, Default)]
pub struct Seat {
    pub slot: Arc<Slot>,
    pub count: Arc<Count>,
    /// How large the newest picture is: its width above its height.
    size: AtomicU64,
    /// How many key frames have been asked for.
    keys: AtomicU64,
    /// How high this picture is drawn, in pixels of the screen, where it is not as
    /// high as the rest: nought for as the rest.
    tall: AtomicU32,
}

impl Seat {
    /// Put a picture in the seat's slot, and remember how large it is.
    pub fn put(&self, picture: Picture) {
        let size = picture.size();
        let both = u64::from(size.width()) << 32 | u64::from(size.height());
        self.size.store(both, Ordering::Relaxed);
        self.slot.put(picture);
    }

    /// How large the newest picture is, across and down, if there has been one.
    #[must_use]
    pub fn size(&self) -> Option<(u32, u32)> {
        let both = self.size.load(Ordering::Relaxed);
        let across = u32::try_from(both >> 32).ok()?;
        let down = u32::try_from(both & u64::from(u32::MAX)).ok()?;
        (across > 0).then_some((across, down))
    }

    /// How many key frames have been asked for of whoever sits here.
    #[must_use]
    pub fn keys(&self) -> u64 {
        self.keys.load(Ordering::Relaxed)
    }
}

type Wake = Arc<dyn Fn() + Send + Sync>;

/// The pictures of the others in a meeting, each under whose it is. Whoever decodes
/// them and whoever draws them hold the same wall.
#[derive(Default)]
pub struct Wall {
    /// How high each picture is drawn, in pixels of the screen.
    tall: AtomicU32,
    /// Whose pictures are on the screen, if not everyone's.
    visible: Mutex<Option<Vec<ParticipantId>>>,
    seats: Mutex<BTreeMap<ParticipantId, Arc<Seat>>>,
    wake: Mutex<Option<Wake>>,
}

impl std::fmt::Debug for Wall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Wall").finish_non_exhaustive()
    }
}

impl Wall {
    /// How high each picture is drawn, in pixels of the screen: what whoever decodes
    /// chooses a size by. Nought until whoever draws has said.
    #[must_use]
    pub fn tall(&self) -> u32 {
        self.tall.load(Ordering::Relaxed)
    }

    pub fn set_tall(&self, tall: u32) {
        self.tall.store(tall, Ordering::Relaxed);
    }

    /// The pictures of `who` are drawn `tall` pixels high, and everyone else's as
    /// [`set_tall`](Self::set_tall) says.
    pub fn set_taller(&self, who: &[ParticipantId], tall: u32) {
        if let Ok(seats) = self.seats.lock() {
            for (id, seat) in seats.iter() {
                let own = if who.contains(id) { tall } else { 0 };
                seat.tall.store(own, Ordering::Relaxed);
            }
        }
    }

    /// How high `who`'s picture is drawn, in pixels of the screen.
    #[must_use]
    pub fn tall_of(&self, who: &ParticipantId) -> u32 {
        let own = self
            .get(who)
            .map_or(0, |seat| seat.tall.load(Ordering::Relaxed));
        if own > 0 { own } else { self.tall() }
    }

    /// Whose pictures are on the screen: nobody else's need be watched. `None` for
    /// everyone's.
    pub fn set_visible(&self, who: Option<Vec<ParticipantId>>) {
        if let Ok(mut visible) = self.visible.lock()
            && *visible != who
        {
            *visible = who;
        }
    }

    /// Whether `who`'s picture is on the screen.
    #[must_use]
    pub fn shows(&self, who: &ParticipantId) -> bool {
        self.visible.lock().map_or(true, |visible| {
            visible.as_ref().is_none_or(|v| v.contains(who))
        })
    }

    /// Have `wake` called each time a picture is put in any seat.
    pub fn on_new(&self, wake: impl Fn() + Send + Sync + 'static) {
        if let Ok(mut held) = self.wake.lock() {
            *held = Some(Arc::new(wake));
        }
    }

    /// The seat for `who`'s picture, if there is one.
    #[must_use]
    pub fn get(&self, who: &ParticipantId) -> Option<Arc<Seat>> {
        self.seats.lock().ok()?.get(who).cloned()
    }

    /// The seat for `who`'s picture, made now if there was none.
    #[must_use]
    pub fn of(&self, who: &ParticipantId) -> Arc<Seat> {
        if let Some(seat) = self.get(who) {
            return seat;
        }
        let seat = Arc::new(Seat::default());
        if let Ok(wake) = self.wake.lock()
            && let Some(wake) = wake.clone()
        {
            seat.slot.on_new(move || wake());
        }
        if let Ok(mut seats) = self.seats.lock() {
            seats.insert(who.clone(), Arc::clone(&seat));
        }
        seat
    }

    /// Forget every seat but those of `who`.
    pub fn keep(&self, who: &[&ParticipantId]) {
        if let Ok(mut seats) = self.seats.lock() {
            seats.retain(|id, _| who.contains(&id));
        }
    }
}

/// What the window gives a session for its pictures.
#[derive(Debug, Clone)]
pub struct Screen {
    /// Where this machine's own pictures are put, if it makes any: they are sent to
    /// whoever watches.
    pub camera: Option<Arc<Slot>>,
    /// How large the camera's pictures are: see [`Screen::size`]. Shared, because
    /// another camera may be chosen while a meeting lasts.
    pub size: Arc<AtomicU64>,
    /// What may be changed while the program runs.
    pub bench: Arc<Bench>,
    /// Where the pictures of the others are put.
    pub wall: Arc<Wall>,
    pub meter: Arc<Meter>,
    /// Whether the camera is turned off: nothing of it is offered while it is.
    pub off: Arc<AtomicBool>,
}

impl Screen {
    /// A screen for a camera whose pictures are `size` large (across and down), or for
    /// none. The camera is offered at that size, halved and quartered.
    #[must_use]
    pub fn new(camera: Option<Arc<Slot>>, size: (u32, u32)) -> Self {
        Self {
            camera,
            size: Arc::new(AtomicU64::new(both(size))),
            bench: Arc::new(Bench::default()),
            wall: Arc::new(Wall::default()),
            meter: Arc::new(Meter::default()),
            off: Arc::default(),
        }
    }
}

impl Screen {
    /// The sizes of its camera this machine offers the meeting now: none while the
    /// camera is turned off.
    #[must_use]
    pub fn offers(&self) -> Vec<Offer> {
        if self.off.load(Ordering::Relaxed) {
            return Vec::new();
        }
        let size = self.size();
        self.bench.get().offers(size.0, size.1, PER_SECOND)
    }

    /// How large the camera's pictures are, across and down.
    #[must_use]
    pub fn size(&self) -> (u32, u32) {
        let both = self.size.load(Ordering::Relaxed);
        let across = u32::try_from(both >> 32).unwrap_or(0);
        let down = u32::try_from(both & u64::from(u32::MAX)).unwrap_or(0);
        (across, down)
    }

    /// Another camera gives pictures of this size: what is offered follows.
    pub fn set_size(&self, size: (u32, u32)) {
        self.size.store(both(size), Ordering::Relaxed);
    }
}

/// What an encoder was made for: its rate, how often it makes a key frame by itself,
/// which encoder was asked for, and how large its pictures are.
type MadeFor = (u32, u32, Prefer, Option<(u32, u32)>);

/// A size, across and down, in one number.
fn both(size: (u32, u32)) -> u64 {
    (u64::from(size.0) << 32) | u64::from(size.1)
}

/// Everyone else with a picture, of the video tracks in the plan, each with the sizes
/// they offer, in the plan's order.
#[must_use]
pub fn others(tracks: &[VideoTrack]) -> Vec<(&ParticipantId, Vec<&VideoTrack>)> {
    let mut found: Vec<(&ParticipantId, Vec<&VideoTrack>)> = Vec::new();
    for track in tracks.iter().filter(|track| !track.own) {
        match found.iter_mut().find(|(who, _)| *who == &track.participant) {
            Some((_, sizes)) => sizes.push(track),
            None => found.push((&track.participant, vec![track])),
        }
    }
    found
}

/// Which of the sizes someone offers to watch for a picture drawn `tall` pixels high.
///
/// The smallest that need not be stretched by more than `stretch` percent to fill it;
/// the largest there is, if none is that large. (A picture a pixel higher than a size
/// is not worth the next size up, which costs three times as much to send.) Nothing
/// higher than `largest` is taken while anything else is offered. A track that does
/// not say what it is is taken only when none does.
#[must_use]
pub fn pick<'a>(
    sizes: &[&'a VideoTrack],
    tall: u32,
    stretch: u32,
    largest: Option<u32>,
) -> Option<&'a VideoTrack> {
    let high = |track: &VideoTrack| track.shape.map(|shape| shape.height);
    // Nothing above the largest that may be asked for, unless there is nothing else.
    let allowed: Vec<&VideoTrack> = sizes
        .iter()
        .copied()
        .filter(|track| largest.is_none_or(|most| high(track).is_none_or(|high| high <= most)))
        .collect();
    let sizes: &[&VideoTrack] = if allowed.is_empty() { sizes } else { &allowed };
    let covers = |track: &VideoTrack| {
        high(track).is_some_and(|high| {
            let stretched =
                u64::from(high).saturating_mul(u64::from(stretch.saturating_add(100))) / 100;
            stretched >= u64::from(tall)
        })
    };
    let said = || sizes.iter().copied().filter(|track| track.shape.is_some());
    said()
        .filter(|track| covers(track))
        .min_by_key(|track| high(track))
        .or_else(|| said().max_by_key(|track| high(track)))
        .or_else(|| sizes.first().copied())
}

/// Someone whose picture is watched.
struct Watched {
    seat: Arc<Seat>,
    /// The track whose pictures are shown.
    showing: Option<u64>,
    /// A track asked for in its place, which has shown nothing yet. The one before is
    /// kept until it does, so that the picture does not stop for the change.
    coming: Option<u64>,
    /// The size that would be better, and since when it has been.
    wish: Option<(u64, Duration)>,
}

/// The work between the node's pictures and the window's slots, a turn at a time.
pub struct Projector {
    pictures: Pictures<Timed<CameraEncoder>, Timed<SoftwareDecoder>>,
    screen: Screen,
    /// The count of the last of this machine's pictures that was taken.
    seen: u64,
    watching: BTreeMap<ParticipantId, Watched>,
    /// What the encoder of each size of the camera was made for: its rate, how often
    /// it makes a key frame by itself, which encoder was asked for, and how large
    /// its pictures are.
    made: BTreeMap<Vec<u8>, MadeFor>,
    /// Since when the camera's pictures have not been of the sizes the plan has for
    /// them: so it is for a moment when another camera is chosen.
    misfit: Option<Duration>,
}

impl Projector {
    #[must_use]
    pub fn new(port: VideoPort, status: watch::Receiver<Status>, screen: Screen) -> Self {
        Self {
            pictures: Pictures::new(port, status),
            // What was made before the meeting is not for it.
            seen: screen.camera.as_ref().map_or(0, |slot| slot.count()),
            screen,
            watching: BTreeMap::new(),
            made: BTreeMap::new(),
            misfit: None,
        }
    }

    /// Begin to watch `alias`, whose pictures go to `seat`.
    fn watch(&mut self, alias: u64, seat: &Seat) {
        match SoftwareDecoder::new() {
            Ok(codec) => {
                let count = Arc::clone(&seat.count);
                self.pictures.watch(alias, Timed { codec, count });
            }
            Err(error) => self.screen.meter.fail(&error),
        }
    }

    /// Watch everyone the plan has a picture of, each at the size that suits how
    /// large it is drawn at `at`, and nobody the plan no longer has.
    fn watch_others(&mut self, at: Duration) {
        let lab = self.screen.bench.get();
        let tracks = self.pictures.tracks();
        // Only what is on the screen is watched: a picture nobody looks at costs its
        // sender and every link on the way.
        let mut others = others(&tracks);
        others.retain(|(who, _)| self.screen.wall.shows(who));
        let gone: Vec<ParticipantId> = self
            .watching
            .keys()
            .filter(|who| others.iter().all(|(other, _)| other != who))
            .cloned()
            .collect();
        for who in gone {
            if let Some(watched) = self.watching.remove(&who) {
                for alias in watched.showing.into_iter().chain(watched.coming) {
                    self.pictures.unwatch(alias);
                }
            }
        }
        for (who, sizes) in &others {
            let tall = self.screen.wall.tall_of(who);
            let picked = pick(sizes, tall, lab.stretch, lab.largest);
            let Some(choice) = picked.map(|track| track.alias) else {
                continue;
            };
            let offered = |alias: &u64| sizes.iter().any(|track| track.alias == *alias);
            self.settle(who, choice, offered, (at, lab.hold));
        }
        let who: Vec<&ParticipantId> = others.iter().map(|(who, _)| *who).collect();
        self.screen.wall.keep(&who);
    }

    /// Bring what is watched of `who` towards `choice`, the size that suits now.
    fn settle(
        &mut self,
        who: &ParticipantId,
        choice: u64,
        offered: impl Fn(&u64) -> bool,
        (at, hold): (Duration, Duration),
    ) {
        let seat = self.screen.wall.of(who);
        let watched = self.watching.entry(who.clone()).or_insert_with(|| Watched {
            seat: Arc::clone(&seat),
            showing: None,
            coming: None,
            wish: None,
        });
        // A size that was withdrawn is watched no more.
        let mut dropped: Vec<u64> = Vec::new();
        for held in [&mut watched.showing, &mut watched.coming] {
            dropped.extend(held.take_if(|alias| !offered(alias)));
        }
        let heading = watched.coming.or(watched.showing);
        let change = if heading.is_none() {
            // Nothing is shown: there is nothing to keep steady.
            true
        } else if heading == Some(choice) {
            watched.wish = None;
            false
        } else {
            let since = match watched.wish {
                Some((wished, since)) if wished == choice => since,
                _ => at,
            };
            watched.wish = Some((choice, since));
            at.saturating_sub(since) >= hold
        };
        let mut begun = None;
        if change {
            watched.wish = None;
            dropped.extend(watched.coming.take());
            if watched.showing != Some(choice) {
                watched.coming = Some(choice);
                begun = Some(choice);
            }
        }
        for alias in dropped {
            self.pictures.unwatch(alias);
        }
        if let Some(alias) = begun {
            self.watch(alias, &seat);
        }
    }

    /// Show what has come. The first picture of a size that was asked for in place of
    /// another takes its place, and the other is watched no more.
    fn show(&mut self) {
        let watching = &mut self.watching;
        let mut replaced: Vec<u64> = Vec::new();
        self.pictures.turn(|alias, picture| {
            for watched in watching.values_mut() {
                if watched.coming == Some(alias) {
                    replaced.extend(watched.showing.replace(alias));
                    watched.coming = None;
                }
                if watched.showing == Some(alias) {
                    watched.seat.put(picture);
                    return;
                }
            }
        });
        for alias in replaced {
            self.pictures.unwatch(alias);
        }
        for alias in self.pictures.take_asked() {
            let asked = self
                .watching
                .values()
                .find(|watched| [watched.showing, watched.coming].contains(&Some(alias)));
            if let Some(watched) = asked {
                watched.seat.keys.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// The track of each participant whose pictures are shown now.
    #[must_use]
    pub fn showing(&self) -> BTreeMap<ParticipantId, u64> {
        self.watching
            .iter()
            .filter_map(|(who, watched)| Some((who.clone(), watched.showing?)))
            .collect()
    }

    /// One turn: watch whoever is to be watched, show what has come, and send this
    /// machine's newest picture if there is a new one and somebody watches. `at` is
    /// the time since some beginning.
    pub fn turn(&mut self, at: Duration) {
        self.watch_others(at);
        self.show();
        let Some((seen, picture)) = self
            .screen
            .camera
            .as_ref()
            .and_then(|slot| slot.newer_than(self.seen))
        else {
            return;
        };
        self.seen = seen;
        // An encoder is made for a rate and for how often it makes key frames; where
        // either has been changed, it is made again.
        let lab = self.screen.bench.get();
        let key_every = lab.key_every_frames(PER_SECOND);
        self.pictures.set_key_gap(lab.key_gap);
        let wanted = |track: &VideoTrack| {
            let bitrate = track.shape.map_or(BITRATE, |shape| shape.bitrate);
            let large = track.shape.map(|shape| (shape.width, shape.height));
            (bitrate, key_every, lab.encoder, large)
        };
        if self.waits_for_the_plan(&picture, at) {
            return;
        }
        let meter = &self.screen.meter;
        for track in self.pictures.tracks().iter().filter(|track| track.own) {
            let stale = self.made.get(&track.rendition);
            if stale.is_some_and(|made| *made != wanted(track)) {
                self.pictures.renew_camera(&track.rendition);
            }
        }
        let made = &mut self.made;
        let filmed = self.pictures.film_all(&picture, |track, size| {
            let (bitrate, key_every, prefer, large) = wanted(track);
            let settings = Settings {
                key_every: Some(key_every),
                ..Settings::new(size, bitrate)
            };
            let small = size.height() < HARDWARE_FROM;
            let asked = if small { Prefer::Software } else { prefer };
            let codec = CameraEncoder::new(settings, asked)?;
            made.insert(track.rendition.clone(), (bitrate, key_every, prefer, large));
            let count = meter.sent_of(&track.rendition);
            Ok(Timed { codec, count })
        });
        if let Err(error) = filmed {
            meter.fail(&error);
            self.screen.camera = None;
        }
    }
}

impl Projector {
    /// Whether `picture` is to be let go because the plan's sizes of this camera
    /// are not yet for pictures as large as it: another camera was chosen, and the
    /// meeting has been told, but its plan has not come. Longer than
    /// [`MISFIT_FOR`], and the picture is tried all the same, to fail and say why.
    fn waits_for_the_plan(&mut self, picture: &Picture, at: Duration) -> bool {
        let full = picture.size();
        let fits = |track: &VideoTrack| {
            track.shape.is_none_or(|shape| {
                shape.width > 0
                    && full.width().is_multiple_of(shape.width)
                    && u64::from(full.height()) * u64::from(shape.width)
                        == u64::from(shape.height) * u64::from(full.width())
            })
        };
        let all_fit = self
            .pictures
            .tracks()
            .iter()
            .filter(|track| track.own)
            .all(fits);
        if all_fit {
            self.misfit = None;
            return false;
        }
        let since = *self.misfit.get_or_insert(at);
        at.saturating_sub(since) < MISFIT_FOR
    }
}

/// How long the camera's pictures may be of other sizes than the plan has for them
/// before that is taken for a fault.
const MISFIT_FOR: Duration = Duration::from_secs(5);

/// A [`Projector`] turning on a thread of its own, until dropped.
pub struct Show {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Show {
    #[must_use]
    pub fn start(port: VideoPort, status: watch::Receiver<Status>, screen: Screen) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            // A picture is what cannot wait: one from the camera to code, or one
            // from the network to show. Either wakes this thread at once.
            let me = std::thread::current();
            if let Some(camera) = &screen.camera {
                let me = me.clone();
                camera.on_new_for_work(move || me.unpark());
            }
            port.on_event(move || me.unpark());
            // The codecs are made on the thread that uses them.
            let mut projector = Projector::new(port, status, screen);
            let began = std::time::Instant::now();
            while !stopping.load(Ordering::Relaxed) {
                projector.turn(began.elapsed());
                // Woken sooner by a picture either way; the rest is looked at when
                // the time is up. (How late that is does not matter: on Windows a
                // wait ends on the system's coarse clock, some fifteen milliseconds on.)
                std::thread::park_timeout(REST);
            }
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Show {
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
    use palaver_media::picture::{Pattern, Size};
    use palaver_media::video::SoftwareEncoder;

    fn counted(frames: u64, bytes: u64, millis: u64) -> Counted {
        Counted {
            frames,
            keys: 0,
            bytes,
            spent: Duration::from_millis(millis),
        }
    }

    fn track(alias: u64, who: u8, tall: Option<u32>, own: bool) -> VideoTrack {
        VideoTrack {
            alias,
            participant: ParticipantId::from_key_hash([who; 16]),
            source: palaver_proto::Source::Main,
            rendition: alias.to_string().into_bytes(),
            shape: tall.map(|height| palaver_sdk::Shape {
                width: height * 16 / 9,
                height,
                per_second: 30,
                bitrate: 100_000,
            }),
            own,
            watchers: 0,
        }
    }

    #[test]
    fn the_size_watched_is_the_smallest_that_covers_the_picture_as_drawn() {
        let offered = [
            track(1, 1, Some(720), false),
            track(2, 1, Some(180), false),
            track(3, 1, Some(360), false),
        ];
        let sizes: Vec<&VideoTrack> = offered.iter().collect();
        let picked = |tall| pick(&sizes, tall, 25, None).map(|track| track.alias);
        assert_eq!(picked(0), Some(2));
        assert_eq!(picked(180), Some(2));
        // A little larger than a size is still that size, stretched: up to a quarter.
        assert_eq!(picked(225), Some(2));
        assert_eq!(picked(226), Some(3));
        assert_eq!(picked(450), Some(3));
        assert_eq!(picked(451), Some(1));
        // Drawn larger than anything on offer: the largest there is.
        assert_eq!(picked(2000), Some(1));
        // A track that does not say what it is is taken only when none does.
        let (unsaid, small) = (track(7, 1, None, false), track(8, 1, Some(90), false));
        let only = |sizes: &[&VideoTrack]| pick(sizes, 500, 25, None).map(|t| t.alias);
        assert_eq!(only(&[&unsaid, &small]), Some(8));
        assert_eq!(only(&[&unsaid]), Some(7));
        assert_eq!(only(&[]), None);
        // With no stretching allowed, a pixel over a size is the next size up.
        assert_eq!(pick(&sizes, 181, 0, None).map(|t| t.alias), Some(3));
        // Nothing above the largest that may be asked for, however large it is drawn;
        // and if all of them are above it, the smallest of those.
        assert_eq!(pick(&sizes, 2000, 25, Some(360)).map(|t| t.alias), Some(3));
        assert_eq!(pick(&sizes, 100, 25, Some(360)).map(|t| t.alias), Some(2));
        assert_eq!(pick(&sizes, 2000, 25, Some(90)).map(|t| t.alias), Some(1));
    }

    #[test]
    fn the_others_are_each_listed_once_with_every_size_they_offer() {
        let tracks = [
            track(1, 1, Some(720), false),
            track(2, 9, Some(720), true),
            track(3, 2, Some(360), false),
            track(4, 1, Some(180), false),
        ];
        let listed: Vec<(u8, Vec<u64>)> = others(&tracks)
            .into_iter()
            .map(|(who, sizes)| {
                let aliases = sizes.iter().map(|track| track.alias).collect();
                (who.as_bytes()[0], aliases)
            })
            .collect();
        assert_eq!(listed, [(1, vec![1, 4]), (2, vec![3])]);
    }

    #[test]
    fn a_count_is_read_as_it_stands() {
        let count = Count::default();
        count.add(100, Duration::from_millis(2), true);
        count.add(50, Duration::from_millis(1), false);
        let one_key = Counted {
            keys: 1,
            ..counted(2, 150, 3)
        };
        assert_eq!(count.read(), one_key);
    }

    #[test]
    fn a_key_frame_is_known_by_the_kind_of_its_slices() {
        // Parameter sets (kinds 7 and 8) and then a slice of kind 5: a key frame.
        let key = [
            0, 0, 0, 1, 0x67, 9, 0, 0, 0, 1, 0x68, 9, 0, 0, 1, 0x65, 1, 2,
        ];
        assert!(holds_key_frame(&key));
        // A slice of kind 1 is one of the frames between.
        assert!(!holds_key_frame(&[0, 0, 0, 1, 0x41, 5, 5, 5]));
        assert!(!holds_key_frame(&[]));
        // And what a real encoder makes is told apart the same way.
        let size = Size::new(320, 180).unwrap();
        let mut encoder = SoftwareEncoder::new(Settings::new(size, 300_000)).unwrap();
        let mut pattern = Pattern::new(size, 3);
        let mut coded = Vec::new();
        let kinds: Vec<(Option<Kind>, bool)> = (0..3)
            .map(|_| {
                let kind = encoder.encode(&pattern.next_picture(), &mut coded).unwrap();
                (kind, holds_key_frame(&coded))
            })
            .collect();
        assert_eq!(
            kinds,
            [
                (Some(Kind::Key), true),
                (Some(Kind::Delta), false),
                (Some(Kind::Delta), false)
            ]
        );
    }
}
