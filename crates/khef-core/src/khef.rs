//! The khef: the `MoQ` relay inside every node.
//!
//! One [`Khef`] holds a [`Session`] and a [`LinkWatch`] for each neighbour and does four
//! things across them:
//!
//! - **Control tracks flood.** A report or plan that the node's control logic has accepted is
//!   passed to every neighbour except the one it came from, and a neighbour that connects is
//!   given the latest of each (see [`Flood`]). The khef does not judge control objects: it
//!   hands each arrival up ([`Output::Control`]) and floods only what is handed back down
//!   ([`Khef::accept_control`]), so nothing unverified spreads.
//! - **Audio follows the plan's tree.** On each link of the tree every audio track is
//!   announced, and a packet that arrives on one link (or from the node's own microphone) is
//!   offered to the top-N selector of every other tree link, and of the node's own client.
//!   Where it is selected it goes out **exactly as it arrived**: every khef uses the alias
//!   the plan assigns, so there is nothing to rewrite, and the khef only says which links to
//!   send the caller's buffer to.
//! - **Video goes where it is watched.** A track is asked for by name, hop by hop along the
//!   way the plan gives, and its groups are passed back as they arrive (see [`video`]).
//! - **Links are watched.** A link that falls silent is reported dead; a link with nothing
//!   to carry is given a filler.
//!
//! Sans-IO: the caller owns the connections, feeds in what arrives with the time, and
//! carries out what comes back. `N` names a neighbour.

mod parts;
mod video;

pub use video::{VideoConfig, VideoFrom, VideoPlan, VideoRoute, VideoWay};

use crate::session::NOT_SUPPORTED;
use crate::{
    Action, Dedupe, Event, Flood, LinkWatch, LinkWatchConfig, Offer, Role, Session, StreamId,
    StreamKind, TopN, TopNConfig,
};
use core::ops::Range;
use palaver_moq_wire::{
    Datagram, FullTrackName, Kvp, Namespace, ObjectBody, PROPERTY_AUDIO_LEVEL, Setup, Value,
    encode_kvps, int_property,
};
use palaver_proto::{
    MEDIA_ALIAS_END, MeetingTag, PLAN_ALIAS, ParticipantId, Room, Source, Timestamp, Track,
    TrackName, Way, Word,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

/// How often every link is looked over: what it should have asked for and has not is
/// asked for, and what it asked for and has not been given is asked for again.
const LOOK_OVER: Duration = Duration::from_millis(500);
/// How long a neighbour is given to offer what it was asked for before it is asked
/// afresh; twice as long each time after, up to [`ASK_PATIENCE_MOST`]. The same for
/// asking again after it said no.
const ASK_PATIENCE: Duration = Duration::from_secs(2);
const ASK_PATIENCE_MOST: Duration = Duration::from_secs(30);

/// How often a khef has given up something it asked a neighbour for and asked for it
/// afresh, because it did not come in the time given.
///
/// Asking afresh is what keeps a link from carrying nothing for good, whatever went
/// wrong. It is not how anything is meant to work: where every message arrives, a
/// neighbour answers long before the time given. (One known to follow another plan
/// is not waited for: see [`Khef::set_elsewhere`].) So each of these is a fault to
/// look into, and the tests that run whole meetings hold control and sound to nought.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Afresh {
    pub control: u64,
    pub audio: u64,
    pub video: u64,
}

/// The wait for what a neighbour was asked for.
#[derive(Debug, Clone, Copy)]
struct Waiting {
    /// When it will have had long enough, once the wait has begun.
    until: Option<Timestamp>,
    /// How long it is given.
    given: Duration,
}

impl Default for Waiting {
    fn default() -> Self {
        Self {
            until: None,
            given: ASK_PATIENCE,
        }
    }
}

impl Waiting {
    /// Whether the neighbour has had long enough at `now`; the wait begins the first
    /// time this is asked.
    fn over(&mut self, now: Timestamp) -> bool {
        let given = self.given;
        let until = *self.until.get_or_insert_with(|| now.saturating_add(given));
        until <= now
    }

    /// It is asked afresh, and given twice as long.
    fn again(&mut self) {
        self.until = None;
        self.given = self.given.saturating_mul(2).min(ASK_PATIENCE_MOST);
    }
}

/// The loudest audio level a packet can carry.
const MAX_LEVEL: u64 = 127;
/// How many recent groups of an audio track are remembered to drop a repeat.
const AUDIO_DEDUPE_WINDOW: usize = 64;

#[derive(Debug, Clone)]
pub struct KhefConfig {
    pub meeting: MeetingTag,
    /// Who this khef is, as it is named in the way a track has come: see [`Way`].
    pub me: ParticipantId,
    /// What this khef announces about itself when a session opens.
    pub setup: Setup,
    pub link_watch: LinkWatchConfig,
    /// How long the latest object of a control track is kept (`None`: until replaced).
    pub control_lifetime: fn(&Track) -> Option<Duration>,
    /// How many control tracks are remembered.
    pub max_control_tracks: usize,
    pub video: VideoConfig,
}

/// What came to a khef more than once, or after it was wanted: see [`Khef::twice`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Twice {
    pub audio_packets: u64,
    pub audio_bytes: u64,
    /// All the bytes of audio that came by a link, those included.
    pub audio_arrived: u64,
    pub video_bytes: u64,
}

/// How much of one kind of media a khef has sent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Amount {
    /// Packets of sound, and the bytes of them.
    pub audio_packets: u64,
    pub audio_bytes: u64,
    /// Bytes of pictures.
    pub video_bytes: u64,
}

/// What a khef has sent to one neighbour since the link came up: of its own client's
/// sound and pictures, and of other people's, which it passed on. See [`Khef::sent`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sent {
    pub own: Amount,
    pub others: Amount,
    /// Bytes of sound and pictures that came from this neighbour and were passed on
    /// to another: counted once however many they went to.
    pub taken_on: u64,
}

impl Sent {
    const fn of(&mut self, own: bool) -> &mut Amount {
        if own { &mut self.own } else { &mut self.others }
    }

    const fn audio(&mut self, own: bool, bytes: usize) {
        let amount = self.of(own);
        amount.audio_packets = amount.audio_packets.saturating_add(1);
        amount.audio_bytes = amount.audio_bytes.saturating_add(bytes as u64);
    }

    pub(crate) const fn video(&mut self, own: bool, bytes: usize) {
        let amount = self.of(own);
        amount.video_bytes = amount.video_bytes.saturating_add(bytes as u64);
    }

    /// So many bytes that came from the neighbour went on to someone else.
    pub(crate) const fn took_on(&mut self, bytes: usize) {
        self.taken_on = self.taken_on.saturating_add(bytes as u64);
    }
}

/// What the plan says about audio, as far as this khef is concerned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioPlan<N> {
    /// The neighbours joined to this node by a link of the audio tree.
    pub links: BTreeSet<N>,
    /// Every audio track of the meeting, by the alias the plan gives it.
    pub tracks: BTreeMap<u64, FullTrackName>,
    /// The aliases of this node's own audio tracks: never played back to its own client.
    pub own: BTreeSet<u64>,
    /// Selection on each link and for the client.
    pub top_n: TopNConfig,
}

impl<N> Default for AudioPlan<N> {
    fn default() -> Self {
        Self {
            links: BTreeSet::new(),
            tracks: BTreeMap::new(),
            own: BTreeSet::new(),
            top_n: TopNConfig::default(),
        }
    }
}

/// Something for the caller to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output<N> {
    /// Do this to the connection to `peer`.
    Stream { peer: N, action: Action },
    /// Send this datagram to `peer`: a filler.
    Datagram { peer: N, bytes: Vec<u8> },
    /// A control object arrived from `from`. Check it; if it is genuine and news, hand it
    /// back with [`Khef::accept_control`].
    Control {
        from: N,
        track: Track,
        group: u64,
        payload: Vec<u8>,
    },
    /// The link to `peer` has fallen silent and has been dropped. Close the connection.
    LinkDead { peer: N },
    /// `by` will not send the video track `alias`: it has no room, or the track
    /// would come round to itself. Ask another neighbour for it, if there is one:
    /// [`Khef::set_video_plan`]. Left as it is, `by` is asked again in a while.
    VideoRefused { alias: u64, by: N },
    /// `from` has said anew how it stands: what it can send more of, or is to be
    /// sent less of. See [`Khef::spares`].
    Said { from: N },
    /// Somebody watches this node's own video track `alias` (`wanted`), or nobody does any
    /// more. Make it only while it is wanted, beginning with a key frame, and give it to
    /// [`Khef::local_video`].
    Produce { alias: u64, wanted: bool },
    /// Begin a new group, with a key frame, on this node's own video track `alias`, as
    /// soon as the encoder allows: how often it makes key frames is its own to limit. The
    /// khef asks once for each new group that is needed, and not again until it has begun.
    KeyFrame { alias: u64 },
    /// Bytes of one group of a video track the client watches, in order. The first
    /// (`start`) begin with the stream's header: read them with [`crate::GroupReader`].
    /// `fin` when the group is whole.
    Video {
        alias: u64,
        group: u64,
        start: bool,
        bytes: Vec<u8>,
        fin: bool,
    },
    /// A group the client was being given was given up part way.
    VideoReset { alias: u64, group: u64 },
}

/// Where an audio packet goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioOut<N> {
    /// Send the datagram, unchanged, to each of these neighbours.
    pub forward_to: Vec<N>,
    /// Play it: the node's own client has this track among its loudest.
    pub for_client: bool,
    pub alias: u64,
    /// The frame counter.
    pub group: u64,
    /// The `audio_level` the packet carries.
    pub level: u8,
    /// Where the encoded frame lies in the datagram, for a client that is to play it.
    pub payload: Range<usize>,
}

struct Link {
    session: Session,
    watch: LinkWatch,
    /// Our requests to the peer, and whether the peer has asked us for the same.
    control_request: Option<StreamId>,
    audio_request: Option<StreamId>,
    their_control_request: Option<StreamId>,
    their_audio_request: Option<StreamId>,
    /// Tracks the peer has announced to us, by alias.
    their_tracks: BTreeMap<u64, Track>,
    /// Aliases of the tracks we have announced to the peer.
    announced: BTreeSet<u64>,
    /// Selection for this link, while it is part of the audio tree.
    selector: Option<TopN<u64>>,
    /// Whether audio has been found to be carried both ways: see
    /// [`Khef::audio_carried`].
    carried: bool,
    /// The waits for what was asked of the peer: control tracks, and audio.
    control_wait: Waiting,
    audio_wait: Waiting,
    sent: Sent,
    /// What the peer last said of how it stands, if it has said, and the number
    /// that word came under: an older one that comes after it is passed over.
    their_word: Option<(u64, Word)>,
    /// What the peer was last told.
    said: Option<Word>,
    /// How much more can be sent to the peer, for its word: see [`Khef::set_spares`].
    spare: Option<i64>,
}

/// A neighbour that asks for control tracks afresh is told how this khef stands
/// whatever it was told before.
fn link_said_nothing(link: Option<&mut Link>) {
    if let Some(link) = link {
        link.said = None;
    }
}

/// End every track announced to the peer whose alias `ours` says is of the kind.
fn end_announced(link: &mut Link, ours: impl Fn(u64) -> bool) {
    let ended: Vec<u64> = link
        .announced
        .iter()
        .copied()
        .filter(|a| ours(*a))
        .collect();
    for alias in ended {
        link.announced.remove(&alias);
        link.session.end_track(alias);
    }
}

/// One node's khef.
pub struct Khef<N> {
    config: KhefConfig,
    control_prefix: Option<Namespace>,
    audio_prefix: Option<Namespace>,
    links: BTreeMap<N, Link>,
    flood: Flood<Track, N>,
    audio: AudioPlan<N>,
    client: TopN<u64>,
    dedupe: Dedupe<u64>,
    video: VideoPlan<N>,
    /// Bytes of video that arrived and were not passed on: see [`Khef::twice`].
    video_unused: u64,
    /// Bytes of audio that had come already by another link.
    audio_again: u64,
    /// Bytes of audio that came by a link at all.
    audio_arrived: u64,
    watching: BTreeMap<u64, video::Watched<N>>,
    /// When every link was last looked over.
    looked_over: Option<Timestamp>,
    /// How often anything has been asked for afresh.
    afresh: Afresh,
    /// The neighbours known to follow another plan than this khef was given.
    elsewhere: BTreeSet<N>,
    /// The room this khef tells its neighbours it has, and how often it has told
    /// any of them anything.
    room: Room,
    words_said: u64,
    /// Whether every new request for pictures is refused: see [`Khef::set_refusing`].
    refusing: bool,
    outputs: VecDeque<Output<N>>,
}

impl<N: Ord + Clone> Khef<N> {
    #[must_use]
    pub fn new(config: KhefConfig) -> Self {
        let control_prefix = config.meeting.control_prefix();
        let audio_prefix = config.meeting.audio_prefix(Source::Main);
        let flood = Flood::new(config.control_lifetime, config.max_control_tracks);
        Self {
            config,
            control_prefix,
            audio_prefix,
            links: BTreeMap::new(),
            flood,
            audio: AudioPlan::default(),
            client: TopN::new(TopNConfig::default()),
            dedupe: Dedupe::new(AUDIO_DEDUPE_WINDOW),
            video: VideoPlan::default(),
            video_unused: 0,
            audio_again: 0,
            audio_arrived: 0,
            watching: BTreeMap::new(),
            looked_over: None,
            afresh: Afresh::default(),
            elsewhere: BTreeSet::new(),
            room: Room::default(),
            words_said: 0,
            refusing: false,
            outputs: VecDeque::new(),
        }
    }

    /// The next thing to do, if any. Drain after every call into the khef.
    pub fn poll_output(&mut self) -> Option<Output<N>> {
        self.outputs.pop_front()
    }

    /// The neighbours this khef holds a link to.
    pub fn neighbours(&self) -> impl Iterator<Item = &N> {
        self.links.keys()
    }

    /// The latest object held for a control track.
    #[must_use]
    pub fn latest_control(&self, track: &Track, now: Timestamp) -> Option<(u64, &[u8])> {
        self.flood.latest(track, now)
    }

    // --- Links ---

    /// A connection to `peer` is up. `role` says which side dialled.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the khef keeps `peer` as the link's key, and callers in other crates pass it by value"
    )]
    pub fn link_up(&mut self, peer: N, role: Role, now: Timestamp) {
        if self.links.contains_key(&peer) {
            return;
        }
        let mut session = Session::new(role, self.config.setup.clone());
        session.start();
        // Everyone exchanges control tracks with every neighbour.
        let control_request = self
            .control_prefix
            .clone()
            .and_then(|prefix| session.subscribe_tracks(prefix));
        let mut link = Link {
            session,
            watch: LinkWatch::new(self.config.link_watch, now),
            control_request,
            audio_request: None,
            their_control_request: None,
            their_audio_request: None,
            their_tracks: BTreeMap::new(),
            announced: BTreeSet::new(),
            selector: None,
            carried: false,
            control_wait: Waiting::default(),
            audio_wait: Waiting::default(),
            sent: Sent::default(),
            their_word: None,
            said: None,
            spare: None,
        };
        self.wire_audio(&peer, &mut link);
        self.links.insert(peer.clone(), link);
        self.pump(&peer, now);
        self.video_link_up(now);
    }

    /// The connection to `peer` is gone.
    pub fn link_down(&mut self, peer: &N, now: Timestamp) {
        if self.links.remove(peer).is_some() {
            self.flood.disconnect(peer);
            self.video_link_down(peer, now);
            self.tell(now);
        }
    }

    /// Bytes arrived on a stream of the connection to `peer`.
    pub fn on_data(
        &mut self,
        peer: &N,
        stream: StreamId,
        kind: StreamKind,
        bytes: &[u8],
        fin: bool,
        now: Timestamp,
    ) {
        let Some(link) = self.links.get_mut(peer) else {
            return;
        };
        link.watch.heard(now);
        link.session.on_data(stream, kind, bytes, fin);
        self.pump(peer, now);
    }

    /// `peer` reset a stream.
    pub fn on_reset(&mut self, peer: &N, stream: StreamId, now: Timestamp) {
        let Some(link) = self.links.get_mut(peer) else {
            return;
        };
        link.watch.heard(now);
        link.session.on_reset(stream);
        self.pump(peer, now);
    }

    /// Look at every link: report the ones that have fallen silent, and give a filler to
    /// the ones with nothing else to carry. Call when [`Khef::next_wake`] says, at least.
    pub fn poll(&mut self, now: Timestamp) {
        let dead: Vec<N> = self
            .links
            .iter()
            .filter(|(_, link)| link.watch.is_dead(now))
            .map(|(peer, _)| peer.clone())
            .collect();
        for peer in dead {
            self.link_down(&peer, now);
            self.outputs.push_back(Output::LinkDead { peer });
        }
        for (peer, link) in &mut self.links {
            if link.watch.filler_due(now) {
                link.watch.sent(now);
                let mut bytes = Vec::new();
                Session::encode_filler(&mut bytes);
                self.outputs.push_back(Output::Datagram {
                    peer: peer.clone(),
                    bytes,
                });
            }
        }
        self.video_poll(now);
        self.look_over(now);
    }

    /// Bring every link into line with what it should be, whatever went astray.
    ///
    /// Asking and announcing happen as things change: a link comes up, a plan is
    /// taken, a neighbour asks. That is all there is to it while every message
    /// arrives and is answered as expected. This is for when one was not: a request
    /// refused by a neighbour that was a moment behind, or lost to a mistake at
    /// either end. Whatever a link should have asked for and has not, is asked for;
    /// and what was asked for and has not come in the time given is given up and
    /// asked for afresh, with twice as long next time. Video does the same for each
    /// track it watches.
    fn look_over(&mut self, now: Timestamp) {
        let due = self
            .looked_over
            .is_none_or(|last| now.saturating_since(last) >= LOOK_OVER);
        if !due {
            return;
        }
        self.looked_over = Some(now);
        let peers: Vec<N> = self.links.keys().cloned().collect();
        for peer in peers {
            let Some(mut link) = self.links.remove(&peer) else {
                continue;
            };
            self.look_over_control(&mut link, now);
            self.look_over_audio(&peer, &mut link, now);
            self.links.insert(peer.clone(), link);
            self.pump(&peer, now);
        }
    }

    /// Control tracks are asked of every neighbour, and every neighbour has some: its
    /// own report at the least.
    fn look_over_control(&mut self, link: &mut Link, now: Timestamp) {
        let has = link
            .their_tracks
            .values()
            .any(|track| matches!(track, Track::Plan | Track::Report { .. }));
        if has {
            link.control_wait = Waiting::default();
            return;
        }
        if !link.control_wait.over(now) {
            return;
        }
        if let Some(request) = link.control_request.take() {
            link.session.unsubscribe_tracks(request);
        }
        link.control_wait.again();
        self.afresh.control = self.afresh.control.saturating_add(1);
        link.control_request = self
            .control_prefix
            .clone()
            .and_then(|prefix| link.session.subscribe_tracks(prefix));
    }

    /// Audio is asked of a neighbour on the tree, which offers every track of the plan
    /// once it holds that plan itself: one known to follow another is asked, and not
    /// held to have answered.
    fn look_over_audio(&mut self, peer: &N, link: &mut Link, now: Timestamp) {
        if !self.audio.links.contains(peer) {
            link.audio_wait = Waiting::default();
            return;
        }
        let offered = self.elsewhere.contains(peer)
            || self
                .audio
                .tracks
                .keys()
                .all(|alias| matches!(link.their_tracks.get(alias), Some(Track::Audio { .. })));
        if offered {
            link.audio_wait = Waiting::default();
        } else if link.audio_wait.over(now) {
            if let Some(request) = link.audio_request.take() {
                link.session.unsubscribe_tracks(request);
            }
            link.audio_wait.again();
            self.afresh.audio = self.afresh.audio.saturating_add(1);
        }
        // Asks if it is not asking, and announces whatever the peer asked for and has
        // not been told of.
        self.wire_audio(peer, link);
    }

    /// How often anything has been given up and asked for afresh. See [`Afresh`].
    #[must_use]
    pub const fn asked_afresh(&self) -> Afresh {
        self.afresh
    }

    /// When to call [`Khef::poll`] next if nothing else happens. `None` with no links.
    #[must_use]
    pub fn next_wake(&self) -> Option<Timestamp> {
        self.links
            .values()
            .map(|link| link.watch.next_wake())
            .chain(self.video_wake())
            .min()
    }

    // --- Control tracks ---

    /// A control object that the node's control logic has checked and found to be news:
    /// keep it and pass it on. `from` is the neighbour it came from, or `None` if this
    /// node made it. Returns whether the khef, too, found it newer than what it held.
    pub fn accept_control(
        &mut self,
        from: Option<&N>,
        track: &Track,
        group: u64,
        payload: &[u8],
        now: Timestamp,
    ) -> bool {
        let Offer::Fresh { forward_to } = self.flood.offer(from, track, group, payload, now) else {
            return false;
        };
        for peer in forward_to {
            self.send_control(&peer, track, group, payload);
            self.pump(&peer, now);
        }
        true
    }

    // --- The word between neighbours ---

    /// How much room this khef has, for its neighbours to know and nobody farther.
    /// See [`Word`].
    pub fn set_room(&mut self, room: Room, now: Timestamp) {
        if room != self.room {
            self.room = room;
            self.tell(now);
        }
    }

    /// How much more this khef can send to each neighbour, in bit/s, for that
    /// neighbour to know: see [`Word::spare`]. One not named is told of no limit.
    /// A neighbour with nothing spare is refused what it is not sent already.
    pub fn set_spares(&mut self, spares: &BTreeMap<N, Option<i64>>, now: Timestamp) {
        for (peer, link) in &mut self.links {
            link.spare = spares.get(peer).copied().flatten();
        }
        self.tell(now);
    }

    /// What each neighbour last said it can send more of to this khef, or is to be
    /// sent less of: those that have said anything, `None` where one knows no limit.
    pub fn spares(&self) -> impl Iterator<Item = (&N, Option<i64>)> {
        self.links.iter().filter_map(|(peer, link)| {
            let (_, word) = link.their_word.as_ref()?;
            Some((peer, word.spare))
        })
    }

    /// What this khef tells each neighbour of the same.
    pub fn spares_said(&self) -> impl Iterator<Item = (&N, Option<i64>)> {
        self.links.iter().map(|(peer, link)| (peer, link.spare))
    }

    /// Say no to whoever asks for a track it does not have from here already,
    /// whatever room there is: for the sake of seeing them go elsewhere.
    pub const fn set_refusing(&mut self, refusing: bool) {
        self.refusing = refusing;
    }

    /// Who is at the other end of the link to `peer`, once it has said.
    pub(crate) fn named(&self, peer: &N) -> Option<&ParticipantId> {
        let (_, word) = self.links.get(peer)?.their_word.as_ref()?;
        word.from.as_ref()
    }

    /// The room this khef says it has.
    #[must_use]
    pub const fn room(&self) -> Room {
        self.room
    }

    /// The room each neighbour last said it has: those that have said.
    pub fn rooms(&self) -> impl Iterator<Item = (&N, Room)> {
        self.links.iter().filter_map(|(peer, link)| {
            let (_, word) = link.their_word.as_ref()?;
            Some((peer, word.room))
        })
    }

    /// The way the track with `alias` comes to this khef, this khef last: from its
    /// own camera, or as the neighbour it is taken from says, or the one it was
    /// taken from while that changes. `None` while that neighbour has not said.
    #[must_use]
    pub fn way_of(&self, alias: u64) -> Option<Vec<ParticipantId>> {
        let me = self.config.me.clone();
        if self
            .video
            .tracks
            .get(&alias)
            .is_some_and(|route| route.from == VideoFrom::Here)
        {
            return Some(vec![me]);
        }
        let (is, was) = self.watching.get(&alias)?.taken_from();
        let told = |peer: &N| {
            let (_, word) = self.links.get(peer)?.their_word.as_ref()?;
            let way = word.ways.iter().find(|way| way.alias == alias)?;
            Some(way.through.clone())
        };
        let mut through = is.and_then(told).or_else(|| was.and_then(told))?;
        through.push(me);
        Some(through)
    }

    /// What `peer` is to be told: the room, and the way of each track sent to it.
    fn word_for(&self, peer: &N) -> Word {
        let sent = self.watching.iter();
        let sent = sent.filter(|(_, watched)| watched.sent_to(peer));
        let ways = sent.filter_map(|(alias, _)| {
            let through = self.way_of(*alias)?;
            Some(Way {
                alias: *alias,
                through,
            })
        });
        Word {
            from: Some(self.config.me.clone()),
            room: self.room,
            spare: self.links.get(peer).and_then(|link| link.spare),
            ways: ways.collect(),
        }
    }

    /// Tell every neighbour that asks for control tracks how this khef stands, where
    /// that is not what it was last told.
    pub(crate) fn tell(&mut self, now: Timestamp) {
        let asking = self.links.iter();
        let asking = asking.filter(|(_, link)| link.their_control_request.is_some());
        let news: Vec<(N, Word)> = asking
            .filter_map(|(peer, link)| {
                let word = self.word_for(peer);
                (link.said.as_ref() != Some(&word)).then(|| (peer.clone(), word))
            })
            .collect();
        for (peer, word) in news {
            self.words_said = self.words_said.saturating_add(1);
            self.send_control(&peer, &Track::Word, self.words_said, &word.encode());
            if let Some(link) = self.links.get_mut(&peer) {
                link.said = Some(word);
            }
            self.pump(&peer, now);
        }
    }

    /// Send a control object to `peer`, announcing its track first if need be.
    #[expect(
        clippy::set_contains_or_insert,
        reason = "the alias is recorded only after the announcement is sent; the early returns between must leave it out"
    )]
    fn send_control(&mut self, peer: &N, track: &Track, group: u64, payload: &[u8]) {
        let Some(link) = self.links.get_mut(peer) else {
            return;
        };
        let Some(alias) = track.control_alias() else {
            return;
        };
        if !link.announced.contains(&alias) {
            let name = TrackName {
                meeting: self.config.meeting.clone(),
                track: track.clone(),
            };
            let Some(name) = name.to_full_name() else {
                return;
            };
            if !link.session.publish(name, alias) {
                return;
            }
            link.announced.insert(alias);
        }
        link.session.send_object(alias, group, payload);
    }

    // --- Audio ---

    /// The neighbours known to follow another plan than the one this khef was last
    /// given: by what each has said of itself. Such a neighbour rightly offers nothing
    /// of this plan, and is not asked afresh for want of it. Nobody, until told.
    pub fn set_elsewhere(&mut self, elsewhere: BTreeSet<N>) {
        self.elsewhere = elsewhere;
    }

    /// The plan changed what this khef does with audio.
    pub fn set_audio_plan(&mut self, plan: AudioPlan<N>, now: Timestamp) {
        if plan.top_n != self.audio.top_n {
            self.client = TopN::new(plan.top_n);
            for link in self.links.values_mut() {
                link.selector = None;
            }
        }
        // Tracks that are gone are forgotten everywhere.
        let gone: Vec<u64> = self
            .audio
            .tracks
            .keys()
            .filter(|alias| !plan.tracks.contains_key(alias))
            .copied()
            .collect();
        self.audio = plan;
        for alias in &gone {
            self.client.remove(alias);
            self.dedupe.remove(alias);
        }
        let peers: Vec<N> = self.links.keys().cloned().collect();
        for peer in peers {
            if let Some(mut link) = self.links.remove(&peer) {
                for alias in &gone {
                    if link.announced.remove(alias) {
                        link.session.end_track(*alias);
                    }
                    if let Some(selector) = &mut link.selector {
                        selector.remove(alias);
                    }
                }
                self.wire_audio(&peer, &mut link);
                self.links.insert(peer.clone(), link);
            }
            self.pump(&peer, now);
        }
    }

    /// What this khef has sent to each neighbour it holds a link to, since that link
    /// came up: its own client's sound and pictures apart from other people's, which
    /// it passed on.
    pub fn sent(&self) -> impl Iterator<Item = (&N, Sent)> {
        self.links.iter().map(|(peer, link)| (peer, link.sent))
    }

    /// What has come to this khef that it already had, or had no more use for: packets
    /// of audio that had come by another link, and bytes of video that came by a way
    /// the track is no longer taken from, or again by a second.
    ///
    /// None of either while the wiring stands still. While it changes, the old way
    /// and the new both carry for a moment, and this is what that costs.
    #[must_use]
    pub const fn twice(&self) -> Twice {
        Twice {
            audio_packets: self.dedupe.duplicates(),
            audio_bytes: self.audio_again,
            audio_arrived: self.audio_arrived,
            video_bytes: self.video_unused,
        }
    }

    /// The neighbours audio is carried to and from, as far as this end can tell: the
    /// link is of the tree, this khef has asked for the peer's audio and been offered
    /// every track of the plan, and the peer has asked for audio and been offered them.
    ///
    /// Once that has been so it stays so while the link is of the tree and both have
    /// asked: a track the plan gains later is offered at once over a link that is
    /// carrying, and is no news of the link.
    pub fn audio_carried(&mut self) -> BTreeSet<N> {
        let tracks = &self.audio.tracks;
        let mut carried = BTreeSet::new();
        for (peer, link) in &mut self.links {
            let asked = link.selector.is_some()
                && link.audio_request.is_some()
                && link.their_audio_request.is_some();
            let offered = |link: &Link| {
                tracks.keys().all(|alias| {
                    link.announced.contains(alias)
                        && matches!(link.their_tracks.get(alias), Some(Track::Audio { .. }))
                })
            };
            link.carried = asked && (link.carried || offered(link));
            if link.carried {
                carried.insert(peer.clone());
            }
        }
        carried
    }

    /// Bring one link into line with the audio plan: ask for the peer's audio and select
    /// for it if the link is part of the tree; announce the tracks the peer has asked for.
    fn wire_audio(&self, peer: &N, link: &mut Link) {
        if self.audio.links.contains(peer) {
            if link.selector.is_none() {
                link.selector = Some(TopN::new(self.audio.top_n));
            }
            if link.audio_request.is_none() {
                link.audio_request = self
                    .audio_prefix
                    .clone()
                    .and_then(|prefix| link.session.subscribe_tracks(prefix));
            }
        } else {
            link.selector = None;
            if let Some(request) = link.audio_request.take() {
                link.session.unsubscribe_tracks(request);
            }
        }
        if link.their_audio_request.is_some() {
            for (alias, name) in &self.audio.tracks {
                if !link.announced.contains(alias) && link.session.publish(name.clone(), *alias) {
                    link.announced.insert(*alias);
                }
            }
        }
    }

    /// A datagram arrived from `peer`. If it is an audio packet to pass on or to play, says
    /// where it goes; the caller sends the same bytes on. `None` for anything else.
    pub fn on_datagram(
        &mut self,
        peer: &N,
        datagram: &[u8],
        now: Timestamp,
    ) -> Option<AudioOut<N>> {
        let link = self.links.get_mut(peer)?;
        link.watch.heard(now);
        let crate::session::DatagramIn::Object {
            alias,
            group,
            properties,
            payload,
            ..
        } = link.session.on_datagram(datagram)
        else {
            // A malformed datagram closes the session; let the caller hear of it.
            self.pump(peer, now);
            return None;
        };
        // Audio is taken only over the tree, and only for tracks the plan knows.
        let wanted = link.selector.is_some()
            && self.audio.tracks.contains_key(&alias)
            && matches!(link.their_tracks.get(&alias), Some(Track::Audio { .. }));
        if !wanted {
            return None;
        }
        let level = int_property(properties, PROPERTY_AUDIO_LEVEL)
            .ok()
            .flatten()
            .unwrap_or(0);
        // The payload is the last thing in a datagram.
        let payload = datagram.len().saturating_sub(payload.len())..datagram.len();
        self.route(Some(peer), alias, group, level, payload, now)
    }

    /// The node's own client produced an audio frame. Appends the datagram to `out` and says
    /// which neighbours to send it to. `None`, appending nothing, if `alias` is not one of
    /// this node's audio tracks in the plan.
    pub fn local_audio(
        &mut self,
        alias: u64,
        group: u64,
        level: u8,
        payload: &[u8],
        out: &mut Vec<u8>,
        now: Timestamp,
    ) -> Option<AudioOut<N>> {
        if !self.audio.own.contains(&alias) || !self.audio.tracks.contains_key(&alias) {
            return None;
        }
        let level = u64::from(level).min(MAX_LEVEL);
        let mut properties = Vec::new();
        let pair = Kvp {
            ty: PROPERTY_AUDIO_LEVEL,
            value: Value::Int(level),
        };
        encode_kvps(&[pair], &mut properties).ok()?;
        let datagram = Datagram {
            track_alias: alias,
            group,
            object: 0,
            priority: None,
            end_of_group: true,
            properties: &properties,
            body: ObjectBody::Payload(payload),
        };
        let start = out.len();
        if datagram.encode(out).is_err() {
            out.truncate(start);
            return None;
        }
        let payload = out.len().saturating_sub(payload.len())..out.len();
        self.route(None, alias, group, level, payload, now)
    }

    /// Decide where a packet of `alias` goes: every tree link but the one it came in on,
    /// and the client, each by its own selection.
    fn route(
        &mut self,
        from: Option<&N>,
        alias: u64,
        group: u64,
        level: u64,
        payload: Range<usize>,
        now: Timestamp,
    ) -> Option<AudioOut<N>> {
        let bytes = u64::try_from(payload.len()).unwrap_or(u64::MAX);
        if from.is_some() {
            self.audio_arrived = self.audio_arrived.saturating_add(bytes);
        }
        if !self.dedupe.accept(&alias, group, 0) {
            self.audio_again = self.audio_again.saturating_add(bytes);
            return None;
        }
        let level = u8::try_from(level.min(MAX_LEVEL)).unwrap_or(0);
        let mut forward_to = Vec::new();
        for (peer, link) in &mut self.links {
            if Some(peer) == from || !link.announced.contains(&alias) {
                continue;
            }
            let Some(selector) = &mut link.selector else {
                continue;
            };
            if selector.on_packet(alias, level, now) {
                link.watch.sent(now);
                link.sent.audio(from.is_none(), payload.end);
                forward_to.push(peer.clone());
            }
        }
        if let Some(link) = from.and_then(|from| self.links.get_mut(from))
            && !forward_to.is_empty()
        {
            link.sent.took_on(payload.end);
        }
        let for_client =
            !self.audio.own.contains(&alias) && self.client.on_packet(alias, level, now);
        Some(AudioOut {
            forward_to,
            for_client,
            alias,
            group,
            level,
            payload,
        })
    }

    // --- Inside ---

    /// Carry out what `peer`'s session has to say.
    fn pump(&mut self, peer: &N, now: Timestamp) {
        loop {
            let Some(link) = self.links.get_mut(peer) else {
                return;
            };
            if let Some(action) = link.session.poll_action() {
                if matches!(action, Action::Send { .. }) {
                    link.watch.sent(now);
                }
                self.outputs.push_back(Output::Stream {
                    peer: peer.clone(),
                    action,
                });
                continue;
            }
            let Some(event) = link.session.poll_event() else {
                return;
            };
            self.on_event(peer, event, now);
        }
    }

    /// An object of a control track came from `peer`.
    fn on_object(&mut self, peer: &N, alias: u64, group: u64, payload: Vec<u8>, now: Timestamp) {
        let Some(link) = self.links.get_mut(peer) else {
            return;
        };
        match link.their_tracks.get(&alias) {
            Some(track @ (Track::Report { .. } | Track::Plan)) => {
                self.outputs.push_back(Output::Control {
                    from: peer.clone(),
                    track: track.clone(),
                    group,
                    payload,
                });
            }
            // Said to this khef and no farther; one that cannot be read
            // leaves what was said before standing.
            Some(Track::Word) => {
                let newer = link.their_word.as_ref().is_none_or(|(had, _)| group > *had);
                if let (true, Ok(word)) = (newer, Word::decode(&payload)) {
                    link.their_word = Some((group, word));
                    // A way that comes through this khef is not taken; one
                    // that changed there has changed for whoever takes the
                    // track from here.
                    self.shun_loops(peer, now);
                    self.tell(now);
                    self.outputs.push_back(Output::Said { from: peer.clone() });
                }
            }
            _ => {}
        }
    }

    fn on_event(&mut self, peer: &N, event: Event, now: Timestamp) {
        let Some(link) = self.links.get_mut(peer) else {
            return;
        };
        match event {
            Event::TracksWanted { request, prefix } => {
                if Some(&prefix) == self.control_prefix.as_ref() {
                    link.session.accept_tracks(request);
                    link.their_control_request = Some(request);
                    // The peer gets the latest of every control track, then what follows.
                    for cached in self.flood.connect(peer.clone(), now) {
                        self.send_control(peer, &cached.track, cached.group, &cached.payload);
                    }
                    link_said_nothing(self.links.get_mut(peer));
                    self.tell(now);
                } else if Some(&prefix) == self.audio_prefix.as_ref() {
                    link.session.accept_tracks(request);
                    link.their_audio_request = Some(request);
                    if let Some(mut link) = self.links.remove(peer) {
                        self.wire_audio(peer, &mut link);
                        self.links.insert(peer.clone(), link);
                    }
                } else {
                    link.session
                        .refuse(request, NOT_SUPPORTED, "not a prefix this khef serves");
                }
            }
            // What was announced because the peer asked is over when the asking is: if
            // it asks again it is told afresh, and need not be assumed to remember.
            Event::TracksUnwanted { request } => {
                if link.their_control_request == Some(request) {
                    link.their_control_request = None;
                    self.flood.disconnect(peer);
                    end_announced(link, |alias| alias >= PLAN_ALIAS);
                } else if link.their_audio_request == Some(request) {
                    link.their_audio_request = None;
                    end_announced(link, |alias| alias < MEDIA_ALIAS_END);
                }
            }
            Event::TrackOffered { track, alias } => {
                // Only tracks of this meeting, named as this meeting names them.
                if let Some(name) = TrackName::parse(&track)
                    && name.meeting == self.config.meeting
                {
                    link.their_tracks.insert(alias, name.track);
                }
            }
            Event::TrackEnded { alias } => {
                link.their_tracks.remove(&alias);
            }
            Event::TrackRefused { alias, .. } => {
                link.announced.remove(&alias);
                // It was refused by a peer that had stopped asking. If it has asked
                // again since (the refusal and the asking crossed), the track is
                // announced again: nothing else would, and the peer would wait for
                // ever for a track the plan says this link carries.
                if let Some(mut link) = self.links.remove(peer) {
                    self.wire_audio(peer, &mut link);
                    self.links.insert(peer.clone(), link);
                }
            }
            Event::Object {
                alias,
                group,
                payload,
                ..
            } => {
                self.on_object(peer, alias, group, payload, now);
            }
            Event::TracksRefused { request, .. } => {
                if link.control_request == Some(request) {
                    link.control_request = None;
                } else if link.audio_request == Some(request) {
                    link.audio_request = None;
                }
            }
            // Single tracks by name: how video travels.
            event @ (Event::Wanted { .. }
            | Event::Unwanted { .. }
            | Event::GroupWanted { .. }
            | Event::Subscribed { .. }
            | Event::SubscribeRefused { .. }
            | Event::SubscriptionEnded { .. }
            | Event::Group { .. }
            | Event::GroupReset { .. }) => {
                // Who is sent what, and by whom it comes, changes with these and
                // not with the pictures themselves.
                let pictures = matches!(event, Event::Group { .. } | Event::GroupReset { .. });
                self.video_event(peer, event, now);
                if !pictures {
                    self.tell(now);
                }
            }
            Event::Ready { .. } | Event::TracksAccepted { .. } | Event::TrackAccepted { .. } => {}
        }
    }
}
