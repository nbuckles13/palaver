//! The meeting behind the window.
//!
//! The window draws and takes clicks; it must never wait. So the node, its network and
//! its sound live on a thread of their own, which takes [`Order`]s and keeps a [`View`]
//! up to date for the window to draw.
//!
//! What a session stands on is behind two traits: a [`World`] makes the node and starts
//! its sound, and a [`Sound`] is the sound once started. The window's session uses the
//! real ones (QUIC, the system's devices); the tests give it an in-memory network and
//! sound that only says it is there, so that everything the session decides is tested
//! without a network or a sound card.

use crate::history::{Filmed, Heard, History, Linked, Past, Shown};
pub use crate::history::{Flowed, LinkLine, Path, PictureLine, SentLine, SpokenLine, VoiceLine};
use crate::lab::Bench;
use crate::live::{Devices, Live, Reading};
use crate::show::{Meter, Screen, Show, Wall, others};
use palaver_media::Channels;
use palaver_net::quic::QuicOptions;
use palaver_net::reach::{DEFAULT_STUN_SERVERS, Network};
use palaver_proto::SECRET_BYTES;
use palaver_proto::{LinkRates, ParticipantId, Secret, Ticket};
use palaver_sdk::{
    Call, LEAVE_MOST, LinkGauge, Offer, Options, Participant, Passing, Phase, Room, SEEK_FOR,
    Status, Told, Twice, VideoWay, entry_points,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// How often the network thread checks how late it is running.
const PULSE: Duration = Duration::from_millis(20);
/// The worst of each gauge over this many refreshes is what is shown: five seconds.
const REMEMBERED: usize = 25;

/// How often the view is brought up to date.
const REFRESH: Duration = Duration::from_millis(200);

/// What the window asks for.
#[derive(Debug, Clone)]
pub enum Order {
    /// Start a meeting, or join the one `ticket` is for.
    Start {
        name: String,
        ticket: Option<String>,
        /// Whether a STUN server may be asked for this node's public address.
        ask_outside: bool,
        /// Whether the microphone is muted from the first: nothing is sent before
        /// it is unmuted.
        muted: bool,
    },
    /// Someone sent this ticket back because they could not get in: dial them.
    Reach(String),
    Mute(bool),
    /// Another microphone or speaker was chosen: start the sound again on it.
    Devices,
    /// As conductor: put another link in the place of one, to see that nothing is lost.
    Rewire,
    /// And to wire the meeting afresh.
    WireAfresh,
    /// As conductor: ask whoever is next to conduct in this machine's place.
    HandOver,
    /// As conductor: give everyone so many links at most.
    LinkCeiling(u64),
    /// Say how much this machine can upload, in bit/s.
    Upload(u64),
    /// Say no to whoever asks this machine for pictures, or stop saying so.
    Refuse(bool),
    /// Take someone's pictures by another neighbour.
    AnotherWay(ParticipantId),
    Leave,
}

/// Where things stand.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Stage {
    #[default]
    Out,
    /// A meeting was asked for, and its node is not yet told to create or join.
    Starting,
    /// The node is told to join and has no link yet: the sound runs, and nobody
    /// is there to hear it or be heard.
    Joining,
    In,
    /// Told to leave: the camera and the microphone are let go and nothing of this
    /// machine is sent, but its node passes along what crosses it for a moment
    /// more, while the meeting is wired round it.
    Leaving,
}

impl Stage {
    /// The stage of a session that has a node, which is where the node stands
    /// with its meeting: the session keeps no account of its own beside it.
    #[must_use]
    pub const fn of(phase: Phase) -> Self {
        match phase {
            Phase::Idle => Self::Starting,
            Phase::Joining => Self::Joining,
            Phase::In => Self::In,
            // Gone, the session ends, and with it the stage.
            Phase::Leaving | Phase::Left => Self::Leaving,
        }
    }

    /// Whether the meeting's own screen is shown: the node is on its way in, or in.
    #[must_use]
    pub const fn in_meeting(self) -> bool {
        matches!(self, Self::Joining | Self::In)
    }
}

/// One of the people in the meeting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub id: ParticipantId,
    pub name: String,
    pub me: bool,
    /// Whether this node has a connection of its own to them.
    pub linked: bool,
    /// Whether their voice has been heard since the view was last brought up to date.
    pub speaking: bool,
}

/// The least level a frame of a voice arrives with for its owner to count as
/// speaking: 40 dB below full scale.
const SPEAKING: u8 = 87;

/// The largest of the last few values given: a gauge that is read for its worst.
#[derive(Debug, Clone)]
pub struct Worst<T> {
    recent: VecDeque<T>,
    kept: usize,
}

impl<T: Ord + Copy + Default> Worst<T> {
    #[must_use]
    pub const fn of_last(kept: usize) -> Self {
        Self {
            recent: VecDeque::new(),
            kept,
        }
    }

    /// Take the newest value and give the largest of those remembered.
    pub fn after(&mut self, value: T) -> T {
        self.recent.push_back(value);
        while self.recent.len() > self.kept.max(1) {
            self.recent.pop_front();
        }
        self.recent.iter().copied().max().unwrap_or_default()
    }
}

/// The numbers behind how the meeting sounds, each the worst of the last five seconds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Details {
    /// The longest the sound thread went between two turns.
    pub sound_gap: Duration,
    /// The most frames the microphone had waiting at one turn.
    pub sound_burst: usize,
    /// How late the network thread's timers have run.
    pub network_late: Duration,
    /// The most sound that waited for the speaker.
    pub speaker_lead: Duration,
    /// The sound thread's longest wait in each of the last seconds, in milliseconds;
    /// the latest the network thread's timers ran, the same; and what coding this
    /// machine's picture and the others' took, in microseconds.
    pub sound_gap_past: Past,
    pub network_late_past: Past,
    pub encode_past: Past,
    pub decode_past: Past,
    /// How often the microphone held frames back in each of the last seconds.
    pub stalls_past: Past,
    /// This machine's own voice as it is sent.
    pub spoken: SpokenLine,
    /// Every voice played in the last two minutes.
    pub voices: Vec<VoiceLine>,
    /// The connections this node has, as they are now.
    pub links: Vec<LinkLine>,
    /// Each size of this machine's camera, as it is sent; and everyone else's picture,
    /// as it is shown.
    pub sent: Vec<SentLine>,
    pub shown: Vec<PictureLine>,
    /// Who conducts, and how the meeting is wired.
    pub map: Map,
    /// The ways pictures take through this machine: its own, those it watches and
    /// those it passes on.
    pub ways: Vec<WayLine>,
    /// Every link of the meeting as the machine at one end of it measures it, this
    /// machine's own first; and what this machine says it can upload, in bit/s.
    pub meeting_links: Vec<MeetingLink>,
    pub upload: u64,
    /// How much room this machine tells those linked to it that it has.
    pub room: Room,
    /// The sound that comes to this machine by a second way: in bit/s, in hundredths
    /// of the sound that arrives, and in hundredths of all that arrives.
    pub twice_sound: (u32, u32, u32),
    /// The bytes of pictures that have come to this machine twice since it got in.
    /// None while the wiring stands still.
    pub twice_pictures: u64,
    /// How often this machine gave up what it had asked of a neighbour and asked for
    /// it afresh: control, sound, pictures.
    pub afresh: (u64, u64, u64),
    /// How often a machine linked to this one would not send pictures asked of it,
    /// and how often of those there was no other to ask.
    pub refused: (u64, u64),
    /// How often pictures were taken by another machine because the one they came
    /// by said it was to be sent less.
    pub asked_less: u64,
    /// What this machine was found to send in all when the network could carry no
    /// more, in bit/s, while that is held to.
    pub found: Option<u64>,
    /// Every change of conductor since this machine came in, oldest first.
    pub changes: Vec<Changed>,
    /// Who dropped out and is looked for, if anyone is.
    pub looking: Option<Looking>,
    /// Why the pictures stopped, if they did.
    pub picture_trouble: Option<String>,
    /// Of the sizes of the camera being coded, how many are coded on the graphics
    /// hardware, and how many there are.
    pub on_hardware: (usize, usize),
}

/// Someone else whose picture there is to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pictured {
    pub id: ParticipantId,
    pub name: String,
}

/// A change of conductor, as this machine followed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changed {
    /// How long after this machine came into the meeting.
    pub at: Duration,
    /// Who conducted before, and who after: each by name, or `None` for this machine.
    pub from: Option<String>,
    pub to: Option<String>,
    pub how: Passing,
}

/// One of the people on the map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub name: String,
    pub me: bool,
    /// Whether they issued the plan in force.
    pub conducts: bool,
}

/// Those who dropped out of the meeting and are looked for, in case it came apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Looking {
    /// Their names, whoever dropped out first first.
    pub names: Vec<String>,
    /// Whether this machine goes on dialling them, where most try once.
    pub dials: bool,
    /// How long the last of them is still looked for.
    pub left: Duration,
}

/// How the meeting is wired, by the plan in force.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Map {
    /// Everyone in the plan, in its order.
    pub places: Vec<Place>,
    /// The connections the plan asks for, each between two of the places by their
    /// number, and whether sound travels along it.
    pub links: Vec<(usize, usize, bool)>,
    /// Those of them sound still travels along beside its tree, on their way out of
    /// it: there only while the wiring is being changed under the meeting.
    pub retiring: Vec<(usize, usize)>,
    /// Those of them sound has only just begun to travel along: drawn apart for a
    /// few seconds, so that a change to the wiring can be seen for what it is.
    pub fresh: Vec<(usize, usize)>,
    /// Who would conduct next, first whoever is first: each by name, or `None` for
    /// this machine.
    pub successors: Vec<Option<String>>,
    /// How many links each is given at most, by the plan. Nought where it does not say.
    pub link_ceiling: u64,
}

impl Map {
    fn of(
        status: &Status,
        me: &ParticipantId,
        name_of: impl Fn(&ParticipantId) -> String,
        rewired: &Rewired,
    ) -> Self {
        let places = status
            .roster
            .iter()
            .map(|id| Place {
                name: name_of(id),
                me: id == me,
                conducts: status.conducts.as_ref() == Some(id),
            })
            .collect();
        let place = |id: &ParticipantId| status.roster.iter().position(|member| member == id);
        let same = |one: &(ParticipantId, ParticipantId),
                    other: &(ParticipantId, ParticipantId)| {
            (one.0 == other.0 && one.1 == other.1) || (one.0 == other.1 && one.1 == other.0)
        };
        let mut links: Vec<(usize, usize, bool)> = status
            .peerings
            .iter()
            .filter_map(|link| {
                let sound = status.audio_tree.iter().any(|tree| same(tree, link));
                Some((place(&link.0)?, place(&link.1)?, sound))
            })
            .collect();
        let by_number = |pairs: &[(ParticipantId, ParticipantId)]| -> Vec<(usize, usize)> {
            let both = pairs.iter();
            both.filter_map(|link| Some((place(&link.0)?, place(&link.1)?)))
                .collect()
        };
        // What sound has just ceased to travel along is drawn a moment longer as on
        // its way out, though the plan may have let it go already: a link given up
        // where nothing crossed it is gone before it could be seen.
        let mut retiring = by_number(&status.audio_retiring);
        for gone in by_number(&rewired.gone) {
            let known =
                |link: &(usize, usize, bool)| (link.0, link.1) == gone || (link.1, link.0) == gone;
            if !links.iter().any(known) {
                links.push((gone.0, gone.1, false));
            }
            retiring.push(gone);
        }
        let fresh = by_number(&rewired.fresh);
        let successors = status
            .successors
            .iter()
            .map(|id| (id != me).then(|| name_of(id)))
            .collect();
        Self {
            places,
            links,
            retiring,
            fresh,
            successors,
            link_ceiling: status.link_ceiling,
        }
    }

    /// Whether sound has only just begun to travel between these two.
    #[must_use]
    pub fn is_fresh(&self, one: usize, other: usize) -> bool {
        self.fresh.contains(&(one, other)) || self.fresh.contains(&(other, one))
    }

    /// Whether sound still travels between these two beside its tree.
    #[must_use]
    pub fn is_retiring(&self, one: usize, other: usize) -> bool {
        self.retiring.contains(&(one, other)) || self.retiring.contains(&(other, one))
    }

    /// The name of whoever conducts, if the plan is known.
    #[must_use]
    pub fn conductor(&self) -> Option<&str> {
        let place = self.places.iter().find(|place| place.conducts)?;
        Some(place.name.as_str())
    }

    /// Whoever conducts, as this machine says it: by name, unless it is this machine.
    #[must_use]
    pub fn conductor_said(&self) -> Option<&str> {
        let place = self.places.iter().find(|place| place.conducts)?;
        Some(if place.me {
            crate::words::YOUR_CLIENT
        } else {
            place.name.as_str()
        })
    }
}

/// Everyone else whose picture there is to show, on a machine that shows pictures.
fn pictured(
    shows: bool,
    status: &Status,
    name_of: impl Fn(&ParticipantId) -> String,
) -> Vec<Pictured> {
    if !shows {
        return Vec::new();
    }
    others(&status.videos)
        .into_iter()
        .map(|(who, _)| Pictured {
            id: who.clone(),
            name: name_of(who),
        })
        .collect()
}

/// The gauges as they are remembered between refreshes.
struct Gauges {
    sound_gap: Worst<Duration>,
    sound_burst: Worst<usize>,
    network_late: Worst<Duration>,
    speaker_lead: Worst<Duration>,
    /// The latest the pulse has been since the last refresh.
    late_now: Duration,
    history: History,
    /// When the meeting's sound began, by the session's clock.
    began: tokio::time::Instant,
    /// What the meeting's pictures cost, if it has any.
    meter: Option<Arc<Meter>>,
    wall: Option<Arc<Wall>>,
    /// What has come to this node twice, when last asked.
    twice: Twice,
    /// The links sound travels along, and which of them are new or just gone.
    wiring: Wiring,
    /// What every node says of its links and its upload, when last asked.
    told: Vec<Told>,
    /// How every video track this node has to do with stands, when last asked.
    ways: Vec<VideoWay<ParticipantId>>,
    /// Whose pictures could be taken another way, as the node says.
    could_turn: BTreeSet<ParticipantId>,
    /// Every name the meeting has had for anyone: whoever is gone is still named.
    names: BTreeMap<ParticipantId, String>,
    /// How many changes of conductor have been noted, and what they were.
    succeeded: u64,
    changes: Vec<Changed>,
    /// Who is looked for, and when each was first seen to be.
    sought: Vec<(ParticipantId, Duration)>,
}

impl Gauges {
    /// Tell the history how late the network's timers have run since it was last
    /// told, and of the microphone's `stalls` in all. Returns how late.
    fn note_machine(&mut self, stalls: u64) -> Duration {
        let late = std::mem::take(&mut self.late_now);
        self.history.note_machine(late, stalls);
        late
    }

    /// Ask the node what is asked for and not watched: it changes all the time.
    async fn ask(&mut self, participant: &Participant) {
        self.twice = participant.control().twice().await;
        self.told = participant.control().told().await;
        self.ways = participant.control().video_ways().await;
        self.could_turn = participant.control().could_turn().await;
    }

    /// Note the changes of conductor `status` has that have not been noted yet, as
    /// of `at`. Says the last of them in which the conductor was lost, if any was.
    fn note_successions(
        &mut self,
        status: &Status,
        me: &ParticipantId,
        at: Duration,
    ) -> Option<String> {
        for (id, name) in status.roster.iter().zip(&status.names) {
            self.names.insert(id.clone(), name.reveal().clone());
        }
        let fresh = status.succeeded.saturating_sub(self.succeeded);
        self.succeeded = status.succeeded;
        let fresh = usize::try_from(fresh).unwrap_or(usize::MAX);
        let skipped = status.successions.len().saturating_sub(fresh);
        let mut said = None;
        for succession in status.successions.iter().skip(skipped) {
            let named = |id: &ParticipantId| {
                let name = self.names.get(id).cloned();
                (id != me).then(|| name.unwrap_or_else(|| String::from("someone")))
            };
            let changed = Changed {
                at,
                from: named(&succession.from),
                to: named(&succession.to),
                how: succession.how,
            };
            if changed.how == Passing::Lost {
                said = Some(crate::words::took_over_said(
                    changed.from.as_deref(),
                    changed.to.as_deref(),
                ));
            }
            self.changes.push(changed);
        }
        said
    }

    /// Who `status` says is looked for, as of `at`: by name, and for how much longer.
    /// Call it after [`Gauges::note_successions`], which learns the names.
    fn note_sought(&mut self, status: &Status, at: Duration) -> Option<Looking> {
        self.sought.retain(|(id, _)| status.sought.contains(id));
        for id in &status.sought {
            if !self.sought.iter().any(|(known, _)| known == id) {
                self.sought.push((id.clone(), at));
            }
        }
        let (_, latest) = self.sought.last()?;
        let names = self
            .sought
            .iter()
            .map(|(id, _)| {
                let name = self.names.get(id).cloned();
                name.unwrap_or_else(|| String::from("someone"))
            })
            .collect();
        Some(Looking {
            names,
            dials: status.seeks,
            left: SEEK_FOR.saturating_sub(at.saturating_sub(*latest)),
        })
    }

    /// The pictures as they stand: each size of this machine's camera the plan lists,
    /// and everyone else's.
    fn pictures(
        &self,
        status: &Status,
        name_of: impl Fn(&ParticipantId) -> String,
    ) -> (Vec<Filmed>, Vec<Shown>) {
        let (Some(meter), Some(wall)) = (&self.meter, &self.wall) else {
            return (Vec::new(), Vec::new());
        };
        let coded = meter.sent_by_size();
        let filmed = status
            .videos
            .iter()
            .filter(|track| track.own)
            .map(|track| Filmed {
                name: String::from_utf8_lossy(&track.rendition).into_owned(),
                size: track.shape.map(|shape| (shape.width, shape.height)),
                watchers: track.watchers,
                counted: coded
                    .iter()
                    .find(|(name, _)| *name == track.rendition)
                    .map_or_else(Default::default, |(_, counted)| *counted),
            })
            .collect();
        let shown = others(&status.videos)
            .into_iter()
            .map(|(who, _)| {
                let seat = wall.get(who);
                Shown {
                    id: who.clone(),
                    name: name_of(who),
                    size: seat.as_ref().and_then(|seat| seat.size()),
                    counted: seat
                        .as_ref()
                        .map_or_else(Default::default, |seat| seat.count.read()),
                    keys: seat.as_ref().map_or(0, |seat| seat.keys()),
                }
            })
            .collect();
        (filmed, shown)
    }

    fn new(screen: Option<&Screen>) -> Self {
        Self {
            meter: screen.map(|screen| Arc::clone(&screen.meter)),
            wall: screen.map(|screen| Arc::clone(&screen.wall)),

            sound_gap: Worst::of_last(REMEMBERED),
            sound_burst: Worst::of_last(REMEMBERED),
            network_late: Worst::of_last(REMEMBERED),
            speaker_lead: Worst::of_last(REMEMBERED),
            late_now: Duration::ZERO,
            history: History::default(),
            began: tokio::time::Instant::now(),
            twice: Twice::default(),
            wiring: Wiring::default(),
            told: Vec::new(),
            ways: Vec::new(),
            could_turn: BTreeSet::new(),
            names: BTreeMap::new(),
            succeeded: 0,
            changes: Vec::new(),
            sought: Vec::new(),
        }
    }
}

/// What the window draws.
#[derive(Debug, Clone, Default)]
pub struct View {
    pub stage: Stage,
    /// Why the last thing asked for did not happen.
    pub error: Option<String>,
    /// Something worth saying that is not an error.
    pub notice: Option<String>,
    /// What came of the last move asked of the wiring, for the Lab to say.
    pub moved: Option<String>,
    /// Whoever conducted was lost and another took over: what to say of it, and when
    /// it happened. It may have been heard or seen, so it is said in the meeting.
    pub took_over: Option<(String, Instant)>,
    /// The invitation to hand to someone else. It holds the meeting's secret.
    pub ticket: Option<String>,
    /// The ticket to send back to whoever invited this node, when nobody answers it.
    pub reply: Option<String>,
    pub network: Option<&'static str>,
    /// Where this machine says it can be reached: on its own network, and from
    /// outside it once that has been found.
    pub addresses: Vec<std::net::SocketAddr>,
    pub people: Vec<Person>,
    pub links: usize,
    pub sound: Reading,
    pub microphone: String,
    pub speaker: String,
    pub muted: bool,
    /// Everyone else whose picture there is to show, in the plan's order.
    pub pictures: Vec<Pictured>,
    /// When this node got in.
    pub since: Option<Instant>,
    /// While leaving: when the node goes at the latest, whatever the meeting does.
    pub going_by: Option<Instant>,
    pub details: Details,
}

/// The sound of a meeting, once started.
pub trait Sound {
    /// The names of the microphone and the speaker.
    fn devices(&self) -> (String, String);
    fn set_muted(&self, muted: bool);
    /// Whether it is still carrying sound.
    fn running(&self) -> bool;
    fn reading(&self) -> Reading;
    /// Stop, and give the call back to be stopped; `None` if it was lost.
    fn stop(self) -> Option<Call>;
}

/// The sound could not be started.
pub struct NoSound {
    /// What to tell the user.
    pub why: String,
    /// The call, unused, to be stopped; `None` if it was lost.
    pub call: Option<Call>,
}

/// What a session stands on: where nodes come from, and how their sound is started.
pub trait World {
    type Sound: Sound;

    /// A node for the meeting with `secret`, and its call.
    ///
    /// # Errors
    ///
    /// With what to tell the user, when the node cannot be started.
    fn node(
        &mut self,
        secret: &Secret<[u8; SECRET_BYTES]>,
        options: Options,
    ) -> Result<(Participant, Call), String>;

    /// Start carrying `call` on a microphone and a speaker.
    ///
    /// # Errors
    ///
    /// When the sound cannot start.
    fn sound(&mut self, call: Call, playout: Channels) -> Result<Self::Sound, Box<NoSound>>;
}

impl Sound for Live {
    fn devices(&self) -> (String, String) {
        (self.microphone().name.clone(), self.speaker().name.clone())
    }

    fn set_muted(&self, muted: bool) {
        Self::set_muted(self, muted);
    }

    fn running(&self) -> bool {
        Self::running(self)
    }

    fn reading(&self) -> Reading {
        self.meter().read()
    }

    fn stop(self) -> Option<Call> {
        Self::stop(self)
    }
}

/// The real thing: nodes over QUIC, sound on the system's devices.
#[derive(Debug, Clone, Default)]
pub struct Real {
    /// Where the sound's settings are read from, each time a meeting is started.
    pub bench: Arc<Bench>,
}

impl World for Real {
    type Sound = Live;

    fn node(
        &mut self,
        secret: &Secret<[u8; SECRET_BYTES]>,
        options: Options,
    ) -> Result<(Participant, Call), String> {
        let options = Options {
            jitter: self.bench.get().tuning.applied(options.jitter),
            ..options
        };
        Participant::on_quic(QuicOptions::default(), Vec::new(), secret, options)
            .map_err(|error| format!("Could not start: {error:?}"))
    }

    fn sound(&mut self, call: Call, playout: Channels) -> Result<Live, Box<NoSound>> {
        let tuning = self.bench.get().tuning;
        let cleaning = Some(tuning.cleaning());
        let chosen = self.bench.devices();
        let mut failed = match Live::start(call, cleaning, playout, tuning, chosen.clone()) {
            Ok(live) => return Ok(live),
            Err(failed) => failed,
        };
        // A device chosen by name may be gone (unplugged since): the system's own
        // are used in its place, and the choice is forgotten.
        if chosen != Devices::default()
            && let Some(call) = failed.call.take()
        {
            self.bench.set_devices(Devices::default());
            failed = match Live::start(call, cleaning, playout, tuning, Devices::default()) {
                Ok(live) => return Ok(live),
                Err(failed) => failed,
            };
        }
        Err(Box::new(NoSound {
            why: format!("Sound: {}", failed.error),
            call: failed.call,
        }))
    }
}

/// The thread, and the two ways to it.
pub struct Session {
    orders: UnboundedSender<Order>,
    view: Arc<Mutex<View>>,
}

/// Where `participant` says it can be reached.
fn addresses_of(participant: &Participant) -> Vec<std::net::SocketAddr> {
    let known = &participant.address().addresses;
    known.iter().map(|address| *address.reveal()).collect()
}

const fn name_of(network: Network) -> &'static str {
    match network {
        Network::Open(_) => "open to the internet",
        Network::BehindRouter(_) => "behind a router",
        Network::PerDestination => "behind a router that cannot be punched",
        Network::Unknown => crate::words::NETWORK_UNKNOWN,
    }
}

impl Session {
    /// Start the thread. It ends when the session is dropped.
    #[must_use]
    pub fn start(bench: Arc<Bench>, screen: Option<Screen>) -> Self {
        let (orders, taken) = unbounded_channel();
        let view = Arc::new(Mutex::new(View::default()));
        let shown = Arc::clone(&view);
        std::thread::spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                set(&shown, |view| {
                    view.error = Some(String::from("could not start the network thread"));
                });
                return;
            };
            runtime.block_on(run(taken, &shown, Real { bench }, screen));
        });
        Self { orders, view }
    }

    /// A session over ways that already exist: whoever holds the other ends takes the
    /// orders and sets the view. For tests of the window.
    #[must_use]
    pub const fn over(orders: UnboundedSender<Order>, view: Arc<Mutex<View>>) -> Self {
        Self { orders, view }
    }

    pub fn order(&self, order: Order) {
        let _ = self.orders.send(order);
    }

    /// Where things stand now.
    #[must_use]
    pub fn view(&self) -> View {
        self.view
            .lock()
            .map(|view| view.clone())
            .unwrap_or_default()
    }
}

fn set(view: &Mutex<View>, change: impl FnOnce(&mut View)) {
    if let Ok(mut view) = view.lock() {
        change(&mut view);
    }
}

/// Take orders until there is nobody left to give them, keeping `view` up to date. With
/// a `screen`, each meeting's pictures go to it and come from it.
pub async fn run<W: World>(
    mut orders: UnboundedReceiver<Order>,
    view: &Mutex<View>,
    mut world: W,
    screen: Option<Screen>,
) {
    while let Some(order) = orders.recv().await {
        if let Order::Start {
            name,
            ticket,
            ask_outside,
            muted,
        } = order
        {
            set(view, |view| {
                *view = View {
                    stage: Stage::Starting,
                    ..View::default()
                };
            });
            let asked = Asked {
                name: &name,
                ticket: ticket.as_deref(),
                ask_outside,
                muted,
                screen: screen.as_ref(),
            };
            let ended = meeting(asked, &mut orders, view, &mut world).await;
            set(view, |view| {
                *view = View {
                    error: ended.err(),
                    ..View::default()
                };
            });
        }
    }
}

/// Everyone in the meeting, as the window shows them.
fn people(status: &Status, me: &ParticipantId, speaking: &[ParticipantId]) -> Vec<Person> {
    let named = status.roster.iter().zip(&status.names);
    named
        .map(|(id, name)| Person {
            id: id.clone(),
            name: name.reveal().clone(),
            me: id == me,
            linked: status.links.contains(id),
            speaking: speaking.contains(id),
        })
        .collect()
}

/// Whose voices are loud enough to be someone speaking.
fn speaking(sound: &Reading, status: &Status) -> Vec<ParticipantId> {
    sound
        .gauges
        .iter()
        .filter(|gauge| gauge.loudest >= SPEAKING)
        .filter_map(|gauge| {
            let found = status
                .microphones
                .iter()
                .find(|(alias, _)| *alias == gauge.alias);
            found.map(|(_, id)| id.clone())
        })
        .collect()
}

/// Each link as the history is told of it, with the name of whoever it is to.
fn linked(links: Vec<LinkGauge>, name_of: impl Fn(&ParticipantId) -> String) -> Vec<Linked> {
    links
        .into_iter()
        .map(|link| Linked {
            name: name_of(&link.peer),
            peer: link.peer,
            rtt: link.rtt,
            rtt_least: link.rtt_least,
            mtu: link.mtu,
            up: link.up,
            down: link.down,
            passed_on: link.passed_on,
            taken_on: link.taken_on,
            path: Path {
                reach: link.reach,
                ipv6: link.ipv6,
                opened_here: link.opened_here,
            },
            room: link.room,
            spare: link.spare,
            spare_said: link.spare_said,
        })
        .collect()
}

/// How often control, sound and pictures have been asked for afresh.
const fn afresh(status: &Status) -> (u64, u64, u64) {
    let afresh = status.asked_afresh;
    (afresh.control, afresh.audio, afresh.video)
}

/// Bring the view up to date with what the node and the sound report.
/// The way one video track takes through this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WayLine {
    /// Whose picture it is, and which size of it.
    pub id: ParticipantId,
    pub whose: String,
    pub size: String,
    /// This machine's own camera; and whether this machine watches it for itself.
    pub own: bool,
    pub watched: bool,
    /// The neighbours it comes by: one, or two while the way changes. And who the
    /// first of them is.
    pub by: Vec<String>,
    pub via: Option<ParticipantId>,
    /// The neighbours it goes to from here.
    pub to: Vec<String>,
    /// Every machine it has passed through, from the one whose camera it is to this
    /// one, as each said to the next: empty while that is not known. And the same
    /// in words.
    pub through: Vec<ParticipantId>,
    pub path: String,
    /// Whether another neighbour could be asked for it, as the node says.
    pub can_turn: bool,
}

fn way_lines(
    ways: &[VideoWay<ParticipantId>],
    could_turn: &BTreeSet<ParticipantId>,
    status: &Status,
    name_of: impl Fn(&ParticipantId) -> String,
) -> Vec<WayLine> {
    let lines = ways.iter().filter_map(|way| {
        let track = status
            .videos
            .iter()
            .find(|track| track.alias == way.alias)?;
        let by = way.from.iter().chain(&way.leaving);
        Some(WayLine {
            id: track.participant.clone(),
            whose: name_of(&track.participant),
            size: String::from_utf8_lossy(&track.rendition).into_owned(),
            own: way.own,
            watched: way.client,
            by: by.map(&name_of).collect(),
            via: way.from.clone(),
            to: way.to.iter().map(&name_of).collect(),
            can_turn: could_turn.contains(&track.participant),
            through: way.way.clone().unwrap_or_default(),
            path: {
                let names = way.way.as_ref().map(|way| {
                    let but_here = way.split_last().map_or(&[][..], |(_, rest)| rest);
                    but_here.iter().map(&name_of).collect::<Vec<String>>()
                });
                crate::words::whole_way(names.as_deref())
            },
        })
    });
    lines.collect()
}

/// How long a link is drawn as new, or as gone, after the wiring changed.
pub const CHANGE_SHOWN: Duration = Duration::from_secs(4);

/// The links sound has just begun to travel along, and those it has just ceased to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rewired {
    pub fresh: Vec<(ParticipantId, ParticipantId)>,
    pub gone: Vec<(ParticipantId, ParticipantId)>,
}

/// The links sound travels along as last seen, and what has changed of late.
#[derive(Debug, Clone, Default)]
pub struct Wiring {
    known: Option<Vec<(ParticipantId, ParticipantId)>>,
    /// Each change: the link, whether it is a new one, and when.
    changes: Vec<((ParticipantId, ParticipantId), bool, Duration)>,
}

impl Wiring {
    /// The links are now these, `at` this long into the meeting. Says which have
    /// come and gone within [`CHANGE_SHOWN`]. The first telling is no change, and a
    /// link that comes back is no longer gone.
    pub fn note(&mut self, links: &[(ParticipantId, ParticipantId)], at: Duration) -> Rewired {
        let ordered = |link: &(ParticipantId, ParticipantId)| {
            if link.0 <= link.1 {
                link.clone()
            } else {
                (link.1.clone(), link.0.clone())
            }
        };
        let now: Vec<(ParticipantId, ParticipantId)> = links.iter().map(ordered).collect();
        if let Some(was) = &self.known {
            let came = now.iter().filter(|link| !was.contains(link));
            let went = was.iter().filter(|link| !now.contains(link));
            let new: Vec<_> = came
                .map(|link| (link.clone(), true, at))
                .chain(went.map(|link| (link.clone(), false, at)))
                .collect();
            // A link said again is said afresh: what was said of it before is over.
            self.changes
                .retain(|(link, ..)| !new.iter().any(|(again, ..)| again == link));
            self.changes.extend(new);
        }
        self.known = Some(now);
        self.changes
            .retain(|(_, _, since)| at.saturating_sub(*since) < CHANGE_SHOWN);
        let of = |fresh: bool| {
            let changes = self.changes.iter().filter(move |(_, new, _)| *new == fresh);
            changes.map(|(link, ..)| link.clone()).collect()
        };
        Rewired {
            fresh: of(true),
            gone: of(false),
        }
    }
}

/// One link of the meeting as the machine `from` measures it over the last minute,
/// with what that machine says it can upload, in bit/s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeetingLink {
    pub from: String,
    pub to: String,
    pub rates: LinkRates,
    pub upload: u64,
}

impl MeetingLink {
    /// The three rates by the column of the table each is in, if `column` is one.
    #[must_use]
    pub const fn span(&self, column: usize) -> Option<palaver_proto::Span> {
        match column {
            2 => Some(self.rates.up),
            3 => Some(self.rates.others),
            4 => Some(self.rates.down),
            _ => None,
        }
    }
}

/// `links` in the order of one column of their table.
///
/// The names from A, the rates by their mean and what can be uploaded from the least;
/// or all of it the other way about with `down`. Rows alike in that column keep the
/// order they came in.
#[must_use]
pub fn meeting_sorted(links: &[MeetingLink], column: usize, down: bool) -> Vec<&MeetingLink> {
    let mut rows: Vec<&MeetingLink> = links.iter().collect();
    rows.sort_by(|a, b| {
        let order = match column {
            0 => a.from.to_lowercase().cmp(&b.from.to_lowercase()),
            1 => a.to.to_lowercase().cmp(&b.to.to_lowercase()),
            5 => a.upload.cmp(&b.upload),
            _ => {
                let mean = |link: &MeetingLink| link.span(column).map(|span| span.mean);
                mean(a).cmp(&mean(b))
            }
        };
        if down { order.reverse() } else { order }
    });
    rows
}

fn meeting_links(told: &[Told], name_of: impl Fn(&ParticipantId) -> String) -> Vec<MeetingLink> {
    let links = told.iter().flat_map(|node| {
        let from = name_of(&node.node);
        node.links
            .iter()
            .map(move |(peer, rates)| (from.clone(), peer, *rates, node.upload))
    });
    links
        .map(|(from, peer, rates, upload)| MeetingLink {
            from,
            to: name_of(peer),
            rates,
            upload,
        })
        .collect()
}

fn refresh(
    view: &Mutex<View>,
    participant: &Participant,
    invitation: Option<&Ticket>,
    sound: Reading,
    status: &Status,
    links: Vec<LinkGauge>,
    gauges: &mut Gauges,
) {
    let name_of = |id: &ParticipantId| {
        status
            .roster
            .iter()
            .position(|member| member == id)
            .and_then(|place| status.names.get(place))
            .map_or_else(|| String::from("someone"), |name| name.reveal().clone())
    };
    let linked = linked(links, name_of);
    let speaking = speaking(&sound, status);
    // Whose voice each alias is, by the plan.
    let heard = sound
        .gauges
        .iter()
        .map(|gauge| Heard {
            alias: gauge.alias,
            name: status
                .microphones
                .iter()
                .find(|(alias, _)| *alias == gauge.alias)
                .map_or_else(|| String::from("someone"), |(_, id)| name_of(id)),
            delay: gauge.delay,
            stats: gauge.stats,
            bytes: gauge.bytes,
        })
        .collect();
    let speaker_lead = gauges.speaker_lead.after(sound.lead);
    let at = gauges.began.elapsed();
    let rewired = gauges.wiring.note(&status.audio_tree, at);
    let took_over = gauges.note_successions(status, participant.control().me(), at);
    let looking = gauges.note_sought(status, at);
    let (filmed, shown) = gauges.pictures(status, name_of);
    gauges.history.note_pictures(filmed, shown);
    gauges.history.note_spoken(sound.sent, sound.sent_bytes);
    gauges
        .history
        .note_again(gauges.twice.audio_bytes, gauges.twice.audio_arrived);
    let late = gauges.note_machine(sound.stalls);
    gauges
        .history
        .note(at, sound.longest_gap, speaker_lead, heard, linked);
    let details = Details {
        sound_gap: gauges.sound_gap.after(sound.longest_gap),
        sound_burst: gauges.sound_burst.after(sound.largest_burst),
        network_late: gauges.network_late.after(late),
        speaker_lead,
        sound_gap_past: gauges.history.sound_gap(),
        network_late_past: gauges.history.network_late(),
        encode_past: gauges.history.coding().0,
        decode_past: gauges.history.coding().1,
        stalls_past: gauges.history.stalls(),
        spoken: gauges.history.spoken(),
        voices: gauges.history.voices(),
        links: gauges.history.links(),
        sent: gauges.history.sent(),
        shown: gauges.history.shown(),
        map: Map::of(status, participant.control().me(), name_of, &rewired),
        ways: way_lines(&gauges.ways, &gauges.could_turn, status, name_of),
        meeting_links: meeting_links(&gauges.told, name_of),
        upload: gauges.told.first().map_or(0, |own| own.upload),
        room: status.room,
        twice_sound: gauges.history.again(),
        twice_pictures: gauges.twice.video_bytes,
        afresh: afresh(status),
        refused: (status.video_refused, status.video_nowhere),
        asked_less: status.video_moved,
        found: status.found,
        changes: gauges.changes.clone(),
        looking,
        picture_trouble: gauges.meter.as_ref().and_then(|meter| meter.failed()),
        on_hardware: gauges
            .meter
            .as_ref()
            .map_or((0, 0), |meter| meter.on_hardware()),
    };
    let pictures = pictured(gauges.wall.is_some(), status, name_of);
    let people = people(status, participant.control().me(), &speaking);
    // Once in, anyone can bring someone else in: a ticket with this node first.
    let handing_on = match (invitation, people.is_empty()) {
        (Some(invitation), false) => {
            Some(participant.reply_to(invitation).to_text().expose().clone())
        }
        _ => None,
    };
    set(view, |view| {
        if !people.is_empty() {
            view.reply = None;
        }
        if handing_on.is_some() {
            view.ticket = handing_on;
        }
        view.stage = Stage::of(status.phase);
        view.people = people;
        view.pictures = pictures;
        view.addresses = addresses_of(participant);
        view.links = status.links.len();
        // The loudest level starts again at each reading; keep the last one heard.
        view.sound = sound;
        view.details = details;
        if let Some(said) = took_over {
            view.took_over = Some((said, Instant::now()));
        }
    });
}

/// The secret of the meeting an invitation is for, or a new one for a new meeting.
fn secret_for(invitation: Option<&Ticket>) -> Result<Secret<[u8; SECRET_BYTES]>, String> {
    match invitation {
        Some(ticket) => Ok(Secret::new(*ticket.secret.expose())),
        None => Ok(palaver_net::identity::Identity::generate()
            .map_err(|_| "The system gave no random bytes for a meeting secret.")?
            .secret()),
    }
}

/// Do what was asked of the meeting itself, and say in the view what came of it: someone
/// who could not get in is dialled, or someone is moved in the wiring.
async fn asked_of_the_meeting(participant: &Participant, order: Order, view: &Mutex<View>) {
    match order {
        Order::Reach(text) => {
            let said = reach(participant, &text).await;
            set(view, |view| view.notice = Some(said));
        }
        Order::Rewire => {
            let said = rewire(participant).await;
            set(view, |view| view.moved = Some(said));
        }
        Order::WireAfresh => {
            let will = participant.control().wire_afresh().await;
            let said = crate::words::wired_afresh_said(will);
            set(view, |view| view.moved = Some(String::from(said)));
        }
        Order::Upload(bits) => participant.control().set_upload(bits).await,
        Order::Refuse(refusing) => participant.control().set_refusing(refusing).await,
        Order::AnotherWay(whose) => {
            let turned = participant.control().take_another_way(whose.clone()).await;
            let name_of = name_in(&participant.control().status().borrow());
            let names = turned.as_ref().map(|[was, is]| (name_of(was), name_of(is)));
            let names = names.as_ref().map(|(was, is)| (was.as_str(), is.as_str()));
            let said = crate::words::another_way_said(&name_of(&whose), names);
            set(view, |view| view.moved = Some(said));
        }
        Order::LinkCeiling(links) => {
            let given = participant.control().set_link_ceiling(links).await;
            let said = crate::words::link_ceiling_said(given);
            set(view, |view| view.moved = Some(said));
        }
        Order::HandOver => {
            let heir = participant.control().hand_over().await;
            let name_of = name_in(&participant.control().status().borrow());
            let said = crate::words::handed_over_said(heir.as_ref().map(name_of).as_deref());
            set(view, |view| view.moved = Some(said));
        }
        _ => {}
    }
}

/// The name `status` has for each of the meeting, or "someone".
fn name_in(status: &Status) -> impl Fn(&ParticipantId) -> String + use<> {
    let names: Vec<(ParticipantId, String)> = status
        .roster
        .iter()
        .zip(&status.names)
        .map(|(id, name)| (id.clone(), name.reveal().clone()))
        .collect();
    move |id| {
        let name = names.iter().find(|(known, _)| known == id);
        name.map_or_else(|| String::from("someone"), |(_, name)| name.clone())
    }
}

/// As conductor, put another link in the place of one; what to say came of it.
async fn rewire(participant: &Participant) -> String {
    let rewired = participant.control().rewire().await;
    let name_of = name_in(&participant.control().status().borrow());
    rewired.map_or_else(
        || String::from(crate::words::NO_REWIRE),
        |[who, from, to]| {
            crate::words::rewired_said(&name_of(&who), &name_of(&from), &name_of(&to))
        },
    )
}

/// Dial whoever sent `text` back, if it is a ticket; what to say about it either way.
async fn reach(participant: &Participant, text: &str) -> String {
    match Ticket::parse(text.trim()) {
        Ok(back) => {
            participant.reach(&back).await;
            String::from("Reaching for whoever sent that back.")
        }
        Err(error) => format!("That is not a ticket: {error:?}"),
    }
}

/// What a meeting is started with.
#[derive(Debug, Clone, Copy)]
struct Asked<'a> {
    name: &'a str,
    ticket: Option<&'a str>,
    ask_outside: bool,
    muted: bool,
    screen: Option<&'a Screen>,
}

impl Asked<'_> {
    /// The public servers that may be asked for this node's address: none, unless
    /// that was allowed.
    fn servers(&self) -> Vec<String> {
        if self.ask_outside {
            DEFAULT_STUN_SERVERS.map(String::from).to_vec()
        } else {
            Vec::new()
        }
    }

    /// How the node shows itself to the meeting.
    fn options(&self, playout: Channels) -> Options {
        Options {
            playout,
            // A camera is offered only by a machine that has pictures to send.
            cameras: self
                .screen
                .filter(|screen| screen.camera.is_some())
                .map(Screen::offers)
                .unwrap_or_default(),
            ..Options::named(self.name)
        }
    }

    /// What the camera offers may be changed while the meeting lasts: if it is not
    /// what the meeting was last told (`offered`), tell it.
    async fn offer_again(
        &self,
        participant: &Participant,
        offered: &mut Vec<Offer>,
        playout: Channels,
    ) {
        let offers = self.options(playout).cameras;
        if offers != *offered {
            participant.offer_cameras(offers.clone()).await;
            *offered = offers;
        }
    }

    /// Start the meeting's pictures, on a machine that shows any.
    fn show(&self, participant: &mut Participant) -> Option<Show> {
        let (port, status) = participant.video()?;
        Some(Show::start(port, status, self.screen?.clone()))
    }
}

/// Start carrying `call` on the microphone and the speaker now chosen, `muted` or
/// not. Where that fails the call is stopped, and why is said.
async fn sound_on<W: World>(
    world: &mut W,
    call: Call,
    playout: Channels,
    muted: bool,
) -> Result<W::Sound, String> {
    match world.sound(call, playout) {
        Ok(live) => {
            live.set_muted(muted);
            Ok(live)
        }
        Err(failed) => {
            if let Some(call) = failed.call {
                call.stop().await;
            }
            Err(failed.why)
        }
    }
}

/// Stop `live` and start the sound again on what is now chosen.
async fn sound_again<W: World>(
    world: &mut W,
    live: W::Sound,
    playout: Channels,
    muted: bool,
) -> Result<W::Sound, String> {
    let Some(call) = live.stop() else {
        return Err(String::from("The sound stopped."));
    };
    sound_on(world, call, playout, muted).await
}

/// One meeting, from starting the node to leaving. `Err` says why it ended, if it was
/// not by leaving.
async fn meeting<W: World>(
    asked: Asked<'_>,
    orders: &mut UnboundedReceiver<Order>,
    view: &Mutex<View>,
    world: &mut W,
) -> Result<(), String> {
    let invitation = match asked.ticket {
        Some(text) => Some(
            Ticket::parse(text.trim())
                .map_err(|error| format!("That is not a ticket: {error:?}"))?,
        ),
        None => None,
    };
    let secret = secret_for(invitation.as_ref())?;
    let playout = Channels::Stereo;
    let (mut participant, call) = world.node(&secret, asked.options(playout))?;
    // Dropped when the meeting ends, which stops its thread.
    let show = asked.show(&mut participant);
    let mut muted = asked.muted;
    let mut live = sound_on(world, call, playout, muted).await?;
    let names = asked.servers();

    let mut network = None;
    let mut handing_on = None;
    if let Some(invitation) = &invitation {
        participant.join(entry_points(invitation)).await;
    } else {
        // An invitation is about to be made: now is when the public address matters.
        network = Some(name_of(participant.find_network_asking(&names).await));
        participant.create_meeting().await;
        handing_on = Some(participant.ticket(&secret).to_text().expose().clone());
    }
    let phase = participant.control().status().borrow().phase;
    set(view, |view| {
        view.stage = Stage::of(phase);
        view.muted = asked.muted;
        view.since = Some(Instant::now());
        (view.microphone, view.speaker) = live.devices();
        view.network = network;
        view.ticket = handing_on;
    });

    let mut beat = tokio::time::interval(REFRESH);
    let mut pulse = tokio::time::interval(PULSE);
    pulse.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut gauges = Gauges::new(asked.screen);
    let mut replied = false;
    // What this machine's camera offers, as the meeting was last told.
    let mut offered = asked.options(playout).cameras;
    let ended = loop {
        tokio::select! {
            _ = beat.tick() => {}
            due = pulse.tick() => {
                // How long after it was due this thread got to it.
                let late = tokio::time::Instant::now().saturating_duration_since(due);
                gauges.late_now = gauges.late_now.max(late);
                continue;
            }
            order = orders.recv() => match order {
                Some(Order::Mute(now)) => {
                    muted = now;
                    live.set_muted(muted);
                    set(view, |view| view.muted = muted);
                }
                Some(Order::Devices) => {
                    // The sound is stopped and started again on what is now chosen:
                    // the meeting goes on, with a moment of silence.
                    live = match sound_again(world, live, playout, muted).await {
                        Ok(live) => live,
                        Err(why) => {
                            participant.stop().await;
                            return Err(why);
                        }
                    };
                    set(view, |view| (view.microphone, view.speaker) = live.devices());
                }
                Some(Order::Start { .. }) => {}
                // Asked to leave, the node stays a moment for the others' sake; with
                // nobody left to ask anything, there is nobody to stay for it.
                Some(Order::Leave) => break Ok(true),
                None => break Ok(false),
                // Whatever else is asked is asked of the meeting.
                Some(order) => asked_of_the_meeting(&participant, order, view).await,
            },
        }
        if !live.running() {
            break Err(String::from("The sound stopped."));
        }
        asked.offer_again(&participant, &mut offered, playout).await;
        let status = participant.control().status().borrow().clone();
        if let (true, false, Some(invitation)) = (status.nobody_answers, replied, &invitation) {
            // It cannot get in on its own. Its public address is wanted now, for the
            // ticket that goes back to whoever invited it.
            replied = true;
            let found = name_of(participant.find_network_asking(&names).await);
            let reply = participant.reply_to(invitation).to_text().expose().clone();
            set(view, |view| {
                view.network = Some(found);
                view.reply = Some(reply);
            });
        }
        gauges.ask(&participant).await;
        refresh(
            view,
            &participant,
            invitation.as_ref(),
            live.reading(),
            &status,
            participant.control().links().await,
            &mut gauges,
        );
    };
    // The camera's pictures and the sound end here, whatever comes after.
    drop(show);
    let call = live.stop();
    part(call, &participant, ended == Ok(true), orders, view).await;
    ended.map(|_| ())
}

/// Stop the node, and the call on it if it was not lost; after staying a moment for
/// the others' sake, if it is to (`stay`).
async fn part(
    call: Option<Call>,
    participant: &Participant,
    stay: bool,
    orders: &mut UnboundedReceiver<Order>,
    view: &Mutex<View>,
) {
    if stay {
        linger(participant, orders, view).await;
    }
    if let Some(call) = call {
        call.stop().await;
    }
    participant.stop().await;
}

/// Leave the meeting `participant` is in, and wait until it may go: the meeting is
/// wired round it, it has waited as long as it will, or it is told to leave again,
/// which is to go now.
async fn linger(
    participant: &Participant,
    orders: &mut UnboundedReceiver<Order>,
    view: &Mutex<View>,
) {
    set(view, |view| {
        view.going_by = Some(Instant::now() + LEAVE_MOST);
    });
    let mut status = participant.control().status();
    let gone = participant.leave();
    tokio::pin!(gone);
    loop {
        tokio::select! {
            () = &mut gone => return,
            // The stage is the node's: leaving is shown once the node is.
            Ok(()) = status.changed() => {
                let phase = status.borrow().phase;
                set(view, |view| view.stage = Stage::of(phase));
            }
            order = orders.recv() => if matches!(order, Some(Order::Leave) | None) {
                return;
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use palaver_proto::Redacted;
    use palaver_sdk::Succession;

    #[test]
    fn each_change_of_conductor_is_noted_once_and_a_loss_is_said_by_name() {
        let id = |seed: u8| ParticipantId::from_key_hash([seed; 16]);
        let named = |names: &[(u8, &str)]| Status {
            roster: names.iter().map(|(seed, _)| id(*seed)).collect(),
            names: names
                .iter()
                .map(|(_, name)| Redacted::new(String::from(*name)))
                .collect(),
            ..Status::default()
        };
        let passed = |from: u8, to: u8, how| Succession {
            from: id(from),
            to: id(to),
            how,
            term: 2,
        };
        let mut gauges = Gauges::new(None);
        let me = id(1);
        let at = Duration::from_secs(7);
        let all = [(1, "Ana"), (2, "Bo"), (3, "Cy")];
        assert_eq!(gauges.note_successions(&named(&all), &me, at), None);
        assert!(gauges.changes.is_empty());
        // Bo hands over to Cy: noted, and nothing to say in the meeting.
        let mut status = named(&all);
        status.succeeded = 1;
        status.successions = vec![passed(2, 3, Passing::HandedOver)];
        assert_eq!(gauges.note_successions(&status, &me, at), None);
        assert_eq!(gauges.note_successions(&status, &me, at), None, "once");
        assert_eq!(gauges.changes.len(), 1);
        assert_eq!(gauges.changes[0].from.as_deref(), Some("Bo"));
        // Cy is lost, and gone from the roster, and this machine takes over: Cy is
        // still named.
        let mut status = named(&all[..2]);
        status.succeeded = 2;
        status.successions = vec![
            passed(2, 3, Passing::HandedOver),
            passed(3, 1, Passing::Lost),
        ];
        let said = gauges.note_successions(&status, &me, at).unwrap();
        assert_eq!(said, crate::words::took_over_said(Some("Cy"), None));
        assert_eq!(gauges.changes.len(), 2);
        assert_eq!(gauges.changes[1].to, None);
        assert_eq!(gauges.changes[1].at, at);
    }

    #[test]
    fn whoever_dropped_out_is_looked_for_by_name_for_two_minutes_from_when_they_did() {
        let id = |seed: u8| ParticipantId::from_key_hash([seed; 16]);
        let named = |names: &[(u8, &str)]| Status {
            roster: names.iter().map(|(seed, _)| id(*seed)).collect(),
            names: names
                .iter()
                .map(|(_, name)| Redacted::new(String::from(*name)))
                .collect(),
            ..Status::default()
        };
        let mut gauges = Gauges::new(None);
        let (me, all) = (id(1), [(1, "Ana"), (2, "Bo"), (3, "Cy")]);
        let at = Duration::from_secs;
        gauges.note_successions(&named(&all), &me, at(0));
        assert_eq!(gauges.note_sought(&named(&all), at(0)), None);
        // Cy drops out: looked for by name, though the roster no longer has it.
        let mut status = named(&all[..2]);
        status.sought = vec![id(3)];
        let looking = gauges.note_sought(&status, at(10)).unwrap();
        assert_eq!(looking.names, ["Cy"]);
        assert!(!looking.dials);
        assert_eq!(looking.left, SEEK_FOR);
        // Bo drops out later, and this machine is all there is: it dials, and the
        // time left is that of the last to drop out.
        let mut status = named(&all[..1]);
        status.sought = vec![id(2), id(3)];
        status.seeks = true;
        let looking = gauges.note_sought(&status, at(40)).unwrap();
        assert_eq!(looking.names, ["Cy", "Bo"]);
        assert!(looking.dials);
        assert_eq!(looking.left, SEEK_FOR);
        let looking = gauges.note_sought(&status, at(100)).unwrap();
        assert_eq!(looking.left, SEEK_FOR.saturating_sub(at(60)));
        // Cy is back, or given up: only Bo is looked for.
        status.sought = vec![id(2)];
        assert_eq!(gauges.note_sought(&status, at(101)).unwrap().names, ["Bo"]);
        status.sought.clear();
        assert_eq!(gauges.note_sought(&status, at(102)), None);
    }

    #[test]
    fn every_link_of_the_meeting_is_sorted_by_the_column_asked_for() {
        let link = |from: &str, to: &str, up: u64, upload: u64| MeetingLink {
            from: from.to_owned(),
            to: to.to_owned(),
            rates: LinkRates {
                up: palaver_proto::Span {
                    least: 0,
                    mean: up,
                    most: 9_000,
                },
                ..LinkRates::default()
            },
            upload,
        };
        let links = [
            link("bo", "Ana", 300, 8_000),
            link("Ana", "bo", 900, 0),
            link("Cy", "Ana", 300, 2_000),
        ];
        let order = |column, down| -> Vec<String> {
            let rows = meeting_sorted(&links, column, down);
            rows.iter().map(|link| link.from.clone()).collect()
        };
        // By name, whatever the case; by the mean of a rate, those alike as they came;
        // by what can be uploaded.
        assert_eq!(order(0, false), ["Ana", "bo", "Cy"]);
        assert_eq!(order(2, true), ["Ana", "bo", "Cy"]);
        assert_eq!(order(2, false), ["bo", "Cy", "Ana"]);
        assert_eq!(order(5, true), ["bo", "Cy", "Ana"]);
    }

    #[test]
    fn a_link_just_added_and_one_just_given_up_are_told_for_a_few_seconds() {
        let id = |seed: u8| ParticipantId::from_key_hash([seed; 16]);
        let link = |one: u8, other: u8| (id(one), id(other));
        let at = Duration::from_secs;
        let mut wiring = Wiring::default();
        // What is there when first looked at is not new.
        let first = wiring.note(&[link(1, 2), link(2, 3)], at(0));
        assert_eq!(first, Rewired::default());
        // A link rewired: one comes and one goes, whichever way round each is told.
        let after = [link(2, 1), link(1, 3)];
        let changed = wiring.note(&after, at(10));
        assert_eq!(changed.fresh, [link(1, 3)]);
        assert_eq!(changed.gone, [link(2, 3)]);
        assert_eq!(wiring.note(&after, at(13)), changed, "still shown");
        assert_eq!(wiring.note(&after, at(14)), Rewired::default());
        // One that comes back at once is new, and no longer gone.
        let gone = wiring.note(&[link(1, 2)], at(20));
        assert_eq!(gone.gone, [link(1, 3)]);
        let back = wiring.note(&after, at(21));
        assert_eq!((back.fresh, back.gone), (vec![link(1, 3)], vec![]));
    }

    #[test]
    fn the_map_draws_what_was_just_given_up_though_the_plan_has_let_it_go() {
        let id = |seed: u8| ParticipantId::from_key_hash([seed; 16]);
        let status = Status {
            roster: vec![id(1), id(2), id(3)],
            names: vec![Redacted::new(String::new()); 3],
            peerings: vec![(id(1), id(2)), (id(1), id(3))],
            audio_tree: vec![(id(1), id(2)), (id(1), id(3))],
            ..Status::default()
        };
        let rewired = Rewired {
            fresh: vec![(id(1), id(3))],
            gone: vec![(id(2), id(3))],
        };
        let map = Map::of(&status, &id(1), |_| String::new(), &rewired);
        assert!(map.is_fresh(0, 2) && !map.is_fresh(0, 1));
        // The link given up is among those drawn, as one on its way out.
        assert!(map.links.contains(&(1, 2, false)));
        assert!(map.is_retiring(2, 1));
    }
}
