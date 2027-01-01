use crate::uplink::{LinkLoad, Uplink};
use palaver_control::{
    LocalView, Output as ControlOutput, PlanVerdict, REPORT_TIMEOUT, ReportVerdict,
};
use palaver_khef_core::{
    Action, AudioOut, AudioPlan, Khef, KhefConfig, LinkWatchConfig, Output as KhefOutput, Role,
    StreamId, StreamKind, TopNConfig, VideoConfig, VideoFrom, VideoPlan, VideoRoute,
};
use palaver_moq_wire::Setup;
use palaver_proto::{
    Edge, Link, MediaTrack, MeetingTag, ParticipantId, Plan, Redacted, Report, Room, Shape, Signer,
    Source, Timestamp, Track, TrackName, Verifier,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::SocketAddr;
use std::time::Duration;

mod leave;
mod seek;
mod shed;
mod state;
pub use leave::{LEAVE_GRACE, LEAVE_MOST, LEAVE_WORD};
pub use seek::{SEEK_FIRST, SEEK_FOR, SEEK_MOST, SEEK_ONCE_AFTER, SEEK_ONCE_STEP};
pub use shed::MOVE_EVERY;
pub use state::Phase;
use state::{Dialler, Seen, State};

/// How many control tracks a khef remembers.
const MAX_CONTROL_TRACKS: usize = 1024;
/// How many a node with no link dials at a time, looking for the meeting.
pub const LOOK_AT_ONCE: usize = 16;

/// What a node is told once, at start.
#[derive(Debug, Clone)]
pub struct Config {
    pub meeting: MeetingTag,
    /// The name the user chose.
    pub name: Redacted<String>,
    /// The sequence number of the node's first report; see
    /// [`palaver_control::Config::first_sequence`].
    pub first_sequence: u64,
    /// What the node's khef announces about itself when a session opens.
    pub setup: Setup,
    pub link_watch: LinkWatchConfig,
    /// Every media track the node can send.
    pub tracks: Vec<MediaTrack>,
    /// Where the node can be reached.
    pub addresses: Vec<Redacted<SocketAddr>>,
}

/// Something for the caller to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    /// Do this to the connection to `peer`.
    Stream { peer: ParticipantId, action: Action },
    /// Send this datagram to `peer`.
    Datagram { peer: ParticipantId, bytes: Vec<u8> },
    /// Connect to `peer`. Answer with [`Node::link_up`] or [`Node::dial_failed`].
    Dial { peer: ParticipantId },
    /// Close the connection to `peer`: the plan no longer names it, or it has fallen
    /// silent. The node has already forgotten the link.
    Hangup { peer: ParticipantId },
    /// Somebody watches this node's own video track `alias` (`wanted`), or nobody does any
    /// more. Make it only while it is wanted, beginning with a key frame, and give it to
    /// [`Node::local_video`].
    Produce { alias: u64, wanted: bool },
    /// Begin a new group, with a key frame, on this node's own video track `alias`, as
    /// soon as the encoder allows.
    KeyFrame { alias: u64 },
    /// Bytes of one group of a video track this node watches, in order. The first
    /// (`start`) begin with the stream's header: read them with
    /// [`palaver_khef_core::GroupReader`]. `fin` when the group is whole.
    Video {
        alias: u64,
        group: u64,
        start: bool,
        bytes: Vec<u8>,
        fin: bool,
    },
    /// A group this node was being given was given up part way.
    VideoReset { alias: u64, group: u64 },
}

/// A video track of the meeting, as the plan this node follows lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoTrack {
    /// What the track's groups carry, and what to [`Node::watch`].
    pub alias: u64,
    pub participant: ParticipantId,
    pub source: Source,
    /// What its participant calls it: a label, with no meaning.
    pub rendition: Vec<u8>,
    /// What its pictures are, if whoever offers it has said.
    pub shape: Option<Shape>,
    /// This node's own: made here, not watched.
    pub own: bool,
    /// How many nodes watch it for themselves, by what each last reported (this node
    /// among them, if it does). It follows the truth by a report's delay.
    pub watchers: u32,
}

#[derive(Debug, Clone, Copy)]
struct LinkInfo {
    rtt: Duration,
    observed: Option<SocketAddr>,
    /// Whether this node is behind a router towards the peer, once that is known.
    hidden: Option<bool>,
    /// When the link came up.
    since: Timestamp,
}

/// The room a node has that may send `upload` bit/s in all (nothing for no limit)
/// and sends `sending`, when it last said `was`.
///
/// None from nine tenths of what it may send and some from six; and less is said
/// again only a tenth below where more was, so that a rate that wavers about a mark
/// does not have the word change with every second.
#[must_use]
pub const fn room(upload: u64, sending: u64, was: Room) -> Room {
    if upload == 0 {
        return Room::Ample;
    }
    let share = sending.saturating_mul(100) / upload;
    let (full, tight) = match was {
        Room::Ample => (90, 60),
        Room::Tight => (90, 50),
        Room::Full => (80, 50),
    };
    if share >= full {
        Room::Full
    } else if share >= tight {
        Room::Tight
    } else {
        Room::Ample
    }
}

/// How long a neighbour that would not send someone's pictures is not asked for
/// them again, while there is another to ask.
pub const REFUSED_FOR: Duration = Duration::from_secs(10);

/// How long the khef keeps the latest object of a control track.
const fn control_lifetime(track: &Track) -> Option<Duration> {
    match track {
        Track::Report { .. } => Some(REPORT_TIMEOUT),
        _ => None,
    }
}

/// Counts of what a node has done, for diagnostics and tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counters {
    /// Reports this node has published.
    pub reports_published: u64,
    /// Plans this node has issued as conductor.
    pub plans_issued: u64,
    /// Control objects from neighbours that the control logic took.
    pub control_accepted: u64,
    /// Control objects from neighbours that it turned away: copies, old ones, bad ones.
    pub control_refused: u64,
    /// How often a neighbour would not send pictures asked of it, for want of room
    /// or because they would have come round to themselves.
    pub video_refused: u64,
    /// Of those, how often nobody else was left to ask: every neighbour had said
    /// no, and the one that said so last is asked again in a while.
    pub video_nowhere: u64,
    /// How often a node's pictures were taken by another neighbour because the one
    /// they came by said it was to be sent less.
    pub video_moved: u64,
}

/// One node.
pub struct Node<S, V> {
    control: palaver_control::Node<S, V>,
    khef: Khef<ParticipantId>,
    verifier: V,
    meeting: MeetingTag,
    tracks: Vec<MediaTrack>,
    addresses: Vec<Redacted<SocketAddr>>,
    links: BTreeMap<ParticipantId, LinkInfo>,
    /// Where this node stands with its meeting, and what it holds only there.
    state: State,
    /// The node holds a link the plan does not name, kept until the other end is wired.
    surplus_links: bool,
    /// The alias the plan gives this node's microphone.
    mic_alias: Option<u64>,
    /// The neighbour on the way to each node of the meeting, as last worked out: a
    /// way is kept while it is still among the shortest.
    ways: BTreeMap<ParticipantId, ParticipantId>,
    /// The nodes whose pictures are taken by a neighbour that is no nearer to them,
    /// every nearer one having said no; and who said no to whose pictures, until when.
    detours: BTreeSet<ParticipantId>,
    refused: BTreeMap<(ParticipantId, ParticipantId), Timestamp>,
    /// For a node of the meeting, a neighbour the way to it is not to go by while
    /// there is another as short: asked for from the Lab, to see a way turn.
    avoided: BTreeMap<ParticipantId, ParticipantId>,
    /// What this node sends against what it can: what its word to its neighbours
    /// is made of.
    uplink: Uplink,
    /// The neighbours that say they are to be sent less, and when pictures are next
    /// moved away from each.
    moving: BTreeMap<ParticipantId, Timestamp>,
    /// The plan and the links from which the khef was last told where sound and
    /// pictures go.
    routed: Option<(palaver_proto::PlanStamp, Vec<ParticipantId>)>,
    /// What the khef was last told about audio, so it is told again only on a change.
    audio: AudioPlan<ParticipantId>,
    /// The neighbours the khef last said audio is carried to and from: told in the
    /// report, and so told again only on a change.
    carried: BTreeSet<ParticipantId>,
    /// The neighbours the khef last said pictures are taken from: told likewise.
    pictured: BTreeSet<ParticipantId>,
    /// The same for video, and the tracks it was made from.
    video: VideoPlan<ParticipantId>,
    video_tracks: Vec<VideoTrack>,
    /// The video tracks this node's own client watches, by alias.
    watching: BTreeSet<u64>,
    counters: Counters,
    outputs: VecDeque<Output>,
}

impl<S: Signer, V: Verifier + Clone> Node<S, V> {
    pub fn new(config: Config, signer: S, verifier: V) -> Self {
        let control = palaver_control::Node::new(
            palaver_control::Config {
                meeting: config.meeting.clone(),
                name: config.name,
                first_sequence: config.first_sequence,
            },
            signer,
            verifier.clone(),
        );
        let khef = Khef::new(KhefConfig {
            meeting: config.meeting.clone(),
            me: control.me().clone(),
            setup: config.setup,
            link_watch: config.link_watch,
            control_lifetime,
            max_control_tracks: MAX_CONTROL_TRACKS,
            video: VideoConfig::default(),
        });
        let mut node = Self {
            control,
            khef,
            verifier,
            meeting: config.meeting,
            tracks: config.tracks,
            addresses: config.addresses,
            links: BTreeMap::new(),
            state: State::Idle,
            surplus_links: false,
            mic_alias: None,
            audio: AudioPlan::default(),
            carried: BTreeSet::new(),
            pictured: BTreeSet::new(),
            ways: BTreeMap::new(),
            detours: BTreeSet::new(),
            refused: BTreeMap::new(),
            avoided: BTreeMap::new(),
            uplink: Uplink::default(),
            moving: BTreeMap::new(),
            routed: None,
            video: VideoPlan::default(),
            video_tracks: Vec::new(),
            watching: BTreeSet::new(),
            counters: Counters::default(),
            outputs: VecDeque::new(),
        };
        node.refresh_view();
        node
    }

    // --- What the caller can ask ---

    /// This node's participant id.
    pub const fn me(&self) -> &ParticipantId {
        self.control.me()
    }

    /// Where this node stands with its meeting.
    pub const fn phase(&self) -> Phase {
        self.state.phase()
    }

    /// The plan this node follows, once it has one.
    pub const fn plan(&self) -> Option<&Plan> {
        self.control.plan()
    }

    pub const fn is_conductor(&self) -> bool {
        self.control.is_conductor()
    }

    /// The latest report heard from another node.
    pub fn report_of(&self, participant: &ParticipantId) -> Option<&Report> {
        self.control.report_of(participant)
    }

    /// The addresses other nodes say they see `participant` at.
    pub fn observed_addresses_of(&self, participant: &ParticipantId) -> Vec<SocketAddr> {
        self.control.observed_addresses_of(participant)
    }

    /// The nodes the plan pairs this one with.
    pub fn planned_peers_now(&self) -> BTreeSet<ParticipantId> {
        self.control
            .plan()
            .map_or_else(BTreeSet::new, |plan| Self::planned_peers(plan, self.me()))
    }

    pub const fn counters(&self) -> Counters {
        self.counters
    }

    /// What has come to this node's khef that it already had, or had no more use for:
    /// see [`Khef::twice`].
    #[must_use]
    pub const fn twice(&self) -> palaver_khef_core::Twice {
        self.khef.twice()
    }

    /// What this node's khef has sent to each neighbour, its own client's apart from
    /// what it passed on of others': see [`Khef::sent`].
    pub fn sent(&self) -> impl Iterator<Item = (&ParticipantId, palaver_khef_core::Sent)> {
        self.khef.sent()
    }

    /// The neighbours this node holds a link to, in order.
    pub fn links(&self) -> impl Iterator<Item = &ParticipantId> {
        self.links.keys()
    }

    /// The next thing to do, if any. Drain after every call into the node.
    pub fn poll_output(&mut self) -> Option<Output> {
        self.outputs.pop_front()
    }

    /// When to call [`Node::poll`] next if nothing else happens.
    pub fn next_wake(&self, now: Timestamp) -> Option<Timestamp> {
        if matches!(self.state, State::Left) {
            return None;
        }
        let control = self.state.speaks().then(|| self.control.next_wake(now));
        [
            control,
            self.khef.next_wake(),
            self.move_wake(),
            self.seek_wake(),
            self.leave_wake(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    // --- Starting ---

    /// As conductor: put another link in the place of one, for the sake of doing it.
    /// See [`palaver_control::Node::rewire`].
    pub fn rewire(&mut self, now: Timestamp) -> Option<[ParticipantId; 3]> {
        if !matches!(self.state, State::In(_)) {
            return None;
        }
        let rewired = self.control.rewire(now);
        self.service(now);
        rewired
    }

    /// As conductor: wire the meeting afresh, as the rule would from nothing. See
    /// [`palaver_control::Node::wire_afresh`].
    pub fn wire_afresh(&mut self, now: Timestamp) -> bool {
        if !matches!(self.state, State::In(_)) {
            return false;
        }
        let will = self.control.wire_afresh();
        self.service(now);
        will
    }

    /// Take the pictures of `whose` by another neighbour, for the sake of doing it:
    /// one from which they are as few links away. The old way carries until the new
    /// one does, and nothing is lost. Says by whom they came and by whom they come
    /// now; `None` if this node is not in a meeting, has no way to `whose`, or there
    /// is no other as short.
    pub fn take_another_way(
        &mut self,
        whose: &ParticipantId,
        now: Timestamp,
    ) -> Option<[ParticipantId; 2]> {
        if !matches!(self.state, State::In(_)) {
            return None;
        }
        let was = self.ways.get(whose)?.clone();
        let before = self.avoided.insert(whose.clone(), was.clone());
        self.routed = None;
        self.route(now);
        let is = self.ways.get(whose).cloned();
        if let Some(is) = is.filter(|is| *is != was) {
            self.service(now);
            return Some([was, is]);
        }
        // Nothing came of it: what was avoided before still is.
        match before {
            Some(before) => self.avoided.insert(whose.clone(), before),
            None => self.avoided.remove(whose),
        };
        None
    }

    /// How every video track this node has to do with stands. See
    /// [`Khef::video_ways`](palaver_khef_core::Khef::video_ways).
    #[must_use]
    pub fn video_ways(&self) -> Vec<palaver_khef_core::VideoWay<ParticipantId>> {
        self.khef.video_ways()
    }

    /// How often this node's khef has given up something asked of a neighbour and
    /// asked for it afresh. See [`palaver_khef_core::Afresh`].
    #[must_use]
    pub const fn asked_afresh(&self) -> palaver_khef_core::Afresh {
        self.khef.asked_afresh()
    }

    /// The neighbours on the audio tree that say, in a report made since the link to
    /// them came up, that they follow another conductor or hold another plan than
    /// this node does: they will offer no sound of this plan until they hold it.
    fn elsewhere(&self) -> BTreeSet<ParticipantId> {
        let Some(plan) = self.control.plan() else {
            return BTreeSet::new();
        };
        let other = |peer: &&ParticipantId| {
            let since = self.links.get(*peer).map(|info| info.since);
            let said = since.and_then(|since| self.control.report_since(peer, since));
            said.is_some_and(|report| {
                report.follows.as_ref() != Some(&plan.conductor)
                    || report.applied_plan != Some(plan.stamp)
            })
        };
        self.audio.links.iter().filter(other).cloned().collect()
    }

    /// The changes of conductor this node has followed. See
    /// [`palaver_control::Node::successions`].
    pub fn successions(&self) -> (u64, &[palaver_control::Succession]) {
        self.control.successions()
    }

    /// As conductor: hand over to the first successor. See
    /// [`palaver_control::Node::hand_over`].
    pub fn hand_over(&mut self, now: Timestamp) -> Option<ParticipantId> {
        if !matches!(self.state, State::In(_)) {
            return None;
        }
        let heir = self.control.hand_over(now);
        self.service(now);
        heir
    }

    /// As conductor: give each node `links` links at most from the next plan on. See
    /// [`palaver_control::Node::set_link_ceiling`].
    pub fn set_link_ceiling(&mut self, links: u64, now: Timestamp) -> Option<u64> {
        if !matches!(self.state, State::In(_)) {
            return None;
        }
        let set = self.control.set_link_ceiling(links);
        self.service(now);
        set
    }

    /// What this node's links have carried over the last minute, for its report. See
    /// [`palaver_control::Node::set_rates`].
    pub fn set_link_rates(&mut self, rates: BTreeMap<ParticipantId, palaver_proto::LinkRates>) {
        self.control.set_rates(rates);
    }

    /// How much this node can upload in all, in bit/s; nothing for not known.
    pub fn set_upload(&mut self, upload: u64, now: Timestamp) {
        self.control.set_upload(upload);
        self.uplink.set_upload(upload);
        self.uplink.set_sending(self.uplink.sending(), now);
        self.say_room(now);
    }

    /// How much this node is sending in all now, in bit/s. With what it can upload,
    /// it is what the node tells its neighbours of the room it has: see [`room`].
    pub fn set_sending(&mut self, sending: u64, now: Timestamp) {
        self.uplink.set_sending(sending, now);
        self.say_room(now);
    }

    /// The same, with what each link carries and whether it shows signs of carrying
    /// all it can: from which a limit nobody gave is found, and each neighbour told
    /// how much more it can be sent. See [`crate::uplink`].
    pub fn measured(
        &mut self,
        sending: u64,
        links: &BTreeMap<ParticipantId, LinkLoad>,
        now: Timestamp,
    ) {
        self.uplink.measured(sending, links, now);
        self.say_room(now);
    }

    fn say_room(&mut self, now: Timestamp) {
        self.khef.set_room(self.uplink.room(), now);
        self.khef.set_spares(&self.uplink.spares(), now);
        self.service(now);
    }

    /// What this node was found to carry in all, while that is held to: see
    /// [`crate::uplink`].
    #[must_use]
    pub fn found(&self) -> Option<u64> {
        self.uplink.found()
    }

    /// How much more each neighbour says it can send here, or below nought how much
    /// less it is to: those that have said, `None` where one knows no limit.
    #[must_use]
    pub fn spares(&self) -> BTreeMap<ParticipantId, Option<i64>> {
        let spares = self.khef.spares();
        spares.map(|(peer, spare)| (peer.clone(), spare)).collect()
    }

    /// What this node tells each neighbour of the same.
    #[must_use]
    pub fn spares_said(&self) -> BTreeMap<ParticipantId, Option<i64>> {
        let spares = self.khef.spares_said();
        spares.map(|(peer, spare)| (peer.clone(), spare)).collect()
    }

    /// Have this node say no to whoever asks it for pictures it does not send them
    /// already, whatever room it has: to see them go elsewhere.
    pub const fn set_refusing(&mut self, refusing: bool) {
        self.khef.set_refusing(refusing);
    }

    /// How much room this node tells its neighbours it has.
    #[must_use]
    pub const fn room(&self) -> Room {
        self.khef.room()
    }

    /// How much room each neighbour last said it has: those that have said.
    #[must_use]
    pub fn rooms(&self) -> BTreeMap<ParticipantId, Room> {
        let rooms = self.khef.rooms();
        rooms.map(|(peer, room)| (peer.clone(), room)).collect()
    }

    /// What every node says its links have carried and how much it can upload. See
    /// [`palaver_control::Node::told_rates`].
    pub fn told_rates(
        &self,
        now: Timestamp,
    ) -> Vec<(ParticipantId, u64, Vec<palaver_proto::Link>)> {
        self.control.told_rates(now)
    }

    /// Wire meetings by `rule` when this node conducts, in place of the usual one.
    pub fn set_rule(&mut self, rule: palaver_control::Rule, now: Timestamp) {
        self.control.set_rule(rule);
        self.service(now);
    }

    /// Create a meeting: this node is its conductor. Only a node told nothing yet can.
    pub fn create_meeting(&mut self, now: Timestamp) {
        if matches!(self.state, State::Idle) && self.control.create_meeting() {
            self.state = State::In(Dialler::default());
            self.service(now);
        }
    }

    /// Join a meeting through `entry_points`. A node that is joining or in already
    /// takes them as more ways in; one that is leaving or has left does nothing.
    pub fn join(&mut self, entry_points: Vec<ParticipantId>, now: Timestamp) {
        if matches!(self.state, State::Idle) {
            self.state = State::Joining(Dialler::default());
        }
        let Some(dialler) = self.state.dialler_mut() else {
            return;
        };
        dialler.entry_points = entry_points.into();
        self.look_for_the_meeting();
        self.service(now);
    }

    /// Where this node can be reached has changed. Its next report says so.
    pub fn set_addresses(&mut self, addresses: Vec<Redacted<SocketAddr>>, now: Timestamp) {
        if !matches!(self.state, State::Left) && self.addresses != addresses {
            self.addresses = addresses;
            self.refresh_view();
            self.service(now);
        }
    }

    /// The tracks this node can send have changed. Its next report says so. A node
    /// that is leaving, or has left, offers none whatever it is told.
    pub fn set_tracks(&mut self, tracks: Vec<MediaTrack>, now: Timestamp) {
        if !self.sends() {
            return;
        }
        if self.tracks != tracks {
            self.tracks = tracks;
            self.refresh_view();
            self.service(now);
        }
    }

    // --- What the connections report ---

    /// A connection to `peer` is up. `role` says which side dialled.
    pub fn link_up(
        &mut self,
        peer: ParticipantId,
        role: Role,
        rtt: Duration,
        observed: Option<SocketAddr>,
        now: Timestamp,
    ) {
        if let Some(dialler) = self.state.dialler_mut() {
            dialler.dialing.remove(&peer);
        }
        if peer == *self.me() || self.links.contains_key(&peer) {
            return;
        }
        match core::mem::replace(&mut self.state, State::Left) {
            // It has left: a link that comes of a dial made before is let go.
            State::Left => return self.outputs.push_back(Output::Hangup { peer }),
            // With a link, a node is of the meeting, whether it asked for the link
            // or was only asked.
            State::Idle => self.state = State::In(Dialler::default()),
            State::Joining(dialler) | State::In(dialler) => self.state = State::In(dialler),
            // Whoever dialled follows a plan that still pairs them: the link is
            // taken, and goes with the rest.
            leaving @ State::Leaving(_) => self.state = leaving,
        }
        // It answered, whatever was thought before.
        if let Some(dialler) = self.state.dialler_mut() {
            dialler.unreachable.remove(&peer);
        }
        let info = LinkInfo {
            rtt,
            observed,
            hidden: None,
            since: now,
        };
        self.links.insert(peer.clone(), info);
        self.khef.link_up(peer, role, now);
        self.refresh_view();
        self.apply_plan(now);
        self.service(now);
    }

    /// Whether this node is behind a router towards `peer` is now known, or has changed:
    /// the peer sees it at an address that is none of its own, or at one that is. Its
    /// next report says so.
    pub fn link_hidden(&mut self, peer: &ParticipantId, hidden: bool, now: Timestamp) {
        if let Some(info) = self.links.get_mut(peer)
            && info.hidden != Some(hidden)
        {
            info.hidden = Some(hidden);
            self.refresh_view();
            self.service(now);
        }
    }

    /// What is known about the path to `peer` changed.
    pub fn link_changed(&mut self, peer: &ParticipantId, rtt: Duration, now: Timestamp) {
        if let Some(info) = self.links.get_mut(peer) {
            info.rtt = rtt;
            self.refresh_view();
            self.service(now);
        }
    }

    /// The connection to `peer` is gone.
    pub fn link_down(&mut self, peer: &ParticipantId, now: Timestamp) {
        if self.links.remove(peer).is_none() {
            return;
        }
        self.khef.link_down(peer, now);
        self.refresh_view();
        self.lost_a_link(now);
        self.service(now);
    }

    /// A link is gone, whoever noticed. What is done about it is the phase's to say.
    fn lost_a_link(&mut self, now: Timestamp) {
        match self.state {
            // If the plan still names the peer, try to get it back; and with no
            // link left, find a way in again.
            State::Joining(_) | State::In(_) => {
                self.apply_plan(now);
                self.look_for_the_meeting();
            }
            // On its way out it makes no link in place of one that goes: what still
            // crosses it goes by the links it has left.
            State::Leaving(_) => self.route(now),
            State::Idle | State::Left => {}
        }
    }

    /// A dial the node asked for gave up.
    pub fn dial_failed(&mut self, peer: &ParticipantId, now: Timestamp) {
        // Only a node that may dial has dials to fail.
        let Some(dialler) = self.state.dialler_mut() else {
            return;
        };
        match dialler.failed(peer) {
            None => return,
            Some(true) => self.refresh_view(),
            Some(false) => {}
        }
        self.look_for_the_meeting();
        self.service(now);
    }

    /// Whether this node sends anything of its own, or watches anything: not once it
    /// is leaving.
    const fn sends(&self) -> bool {
        !matches!(self.state, State::Leaving(_) | State::Left)
    }

    /// Bytes arrived on a stream of the connection to `peer`.
    pub fn on_data(
        &mut self,
        peer: &ParticipantId,
        stream: StreamId,
        kind: StreamKind,
        bytes: &[u8],
        fin: bool,
        now: Timestamp,
    ) {
        if matches!(self.state, State::Left) {
            return;
        }
        self.khef.on_data(peer, stream, kind, bytes, fin, now);
        self.service(now);
    }

    /// `peer` reset a stream.
    pub fn on_reset(&mut self, peer: &ParticipantId, stream: StreamId, now: Timestamp) {
        if matches!(self.state, State::Left) {
            return;
        }
        self.khef.on_reset(peer, stream, now);
        self.service(now);
    }

    /// A datagram arrived from `peer`. If it is audio to pass on or to play, says where it
    /// goes; the caller sends the same bytes on.
    pub fn on_datagram(
        &mut self,
        peer: &ParticipantId,
        datagram: &[u8],
        now: Timestamp,
    ) -> Option<AudioOut<ParticipantId>> {
        if matches!(self.state, State::Left) {
            return None;
        }
        let out = self.khef.on_datagram(peer, datagram, now);
        self.service(now);
        out
    }

    /// The microphone produced a frame. Appends the datagram to `out` and says which
    /// neighbours to send it to. `None` until the plan lists this node's microphone.
    pub fn local_audio(
        &mut self,
        group: u64,
        level: u8,
        payload: &[u8],
        out: &mut Vec<u8>,
        now: Timestamp,
    ) -> Option<AudioOut<ParticipantId>> {
        if !self.sends() {
            return None;
        }
        self.khef
            .local_audio(self.mic_alias?, group, level, payload, out, now)
    }

    /// Every video track in the plan this node follows, each with how many nodes
    /// watch it now.
    #[must_use]
    pub fn video_tracks(&self) -> Vec<VideoTrack> {
        let watchers = self.control.watchers();
        self.video_tracks
            .iter()
            .map(|track| VideoTrack {
                watchers: watchers.get(&track.alias).copied().unwrap_or(0),
                ..track.clone()
            })
            .collect()
    }

    /// Begin to watch the video track with `alias`. It stays wanted, through changes of
    /// plan, until [`Node::unwatch`]; its groups come as [`Output::Video`].
    pub fn watch(&mut self, alias: u64, now: Timestamp) {
        if !self.sends() {
            return;
        }
        self.khef.watch(alias, now);
        // The meeting is told, in this node's next report: who watches what is how
        // anyone counts a track's watchers.
        if self.watching.insert(alias) {
            self.refresh_view();
        }
        self.service(now);
    }

    /// Stop watching a video track.
    pub fn unwatch(&mut self, alias: u64, now: Timestamp) {
        if !self.sends() {
            return;
        }
        self.khef.unwatch(alias, now);
        if self.watching.remove(&alias) {
            self.refresh_view();
        }
        self.service(now);
    }

    /// The decoder has lost its place in group `lost` of a track this node watches, and
    /// needs a key frame: a group after that one.
    pub fn ask_key_frame(&mut self, alias: u64, lost: u64, now: Timestamp) {
        if !self.sends() {
            return;
        }
        self.khef.ask_key_frame(alias, lost, now);
        self.service(now);
    }

    /// Bytes of a group of this node's own video track, in order: the first (`start`)
    /// begin with the stream's header, as [`palaver_khef_core::GroupWriter`] writes it,
    /// and `fin` ends the group. Nothing happens unless the track is wanted
    /// ([`Output::Produce`]).
    pub fn local_video(
        &mut self,
        alias: u64,
        group: u64,
        start: bool,
        bytes: &[u8],
        fin: bool,
        now: Timestamp,
    ) {
        if !self.sends() {
            return;
        }
        self.khef.local_video(alias, group, start, bytes, fin, now);
        self.service(now);
    }

    /// Give up a group of this node's own part way.
    pub fn local_video_reset(&mut self, alias: u64, group: u64, now: Timestamp) {
        if !self.sends() {
            return;
        }
        self.khef.local_video_reset(alias, group, now);
        self.service(now);
    }

    /// Time has passed: watch the links, and let the control logic send what is due.
    pub fn poll(&mut self, now: Timestamp) {
        if matches!(self.state, State::Left) {
            return;
        }
        self.khef.set_elsewhere(self.elsewhere());
        self.khef.poll(now);
        self.seek(now);
        self.move_due(now);
        self.service(now);
    }

    /// Whether this node is one of those that dial for its piece of the meeting; or
    /// has no link at all, and is all there is of its piece.
    #[must_use]
    pub fn seeks(&self) -> bool {
        self.state.dialler().is_some()
            && (self.links.is_empty()
                || self.control.is_conductor()
                || self
                    .control
                    .plan()
                    .is_some_and(|plan| plan.successors.contains(self.control.me())))
    }

    /// Who this node is looking for.
    pub fn sought(&self) -> Vec<ParticipantId> {
        let dialler = self.state.dialler();
        dialler.map_or_else(Vec::new, |dialler| dialler.sought.keys().cloned().collect())
    }

    /// Everyone in the roster of the plan held, in its order.
    fn roster(&self) -> Vec<ParticipantId> {
        let members = self
            .control
            .plan()
            .into_iter()
            .flat_map(|plan| &plan.roster);
        members
            .map(|member| self.verifier.participant_id(&member.key))
            .collect()
    }

    /// If this node may dial: look for those who dropped out, and for the meeting.
    fn seek(&mut self, now: Timestamp) {
        let turn = (self.seeks(), matches!(self.state, State::In(_)));
        let roster = self.roster();
        let Some(dialler) = self.state.dialler_mut() else {
            return;
        };
        let said = |peer: &ParticipantId| {
            let report = self.control.report_of(peer);
            report.is_some_and(|report| report.leaving)
        };
        let mut seen = Seen {
            me: self.control.me(),
            links: &self.links,
            outputs: &mut self.outputs,
        };
        if dialler.seek(now, turn, &roster, said, &mut seen) {
            self.refresh_view();
        }
    }

    /// When [`Node::seek`] next has something to do.
    fn seek_wake(&self) -> Option<Timestamp> {
        let dialler = self.state.dialler()?;
        let (keeps_on, mut none) = (self.seeks(), VecDeque::new());
        let seen = Seen {
            me: self.control.me(),
            links: &self.links,
            outputs: &mut none,
        };
        dialler.seek_wake(keeps_on, &seen)
    }

    /// With no link, find a way in, if this node may dial.
    fn look_for_the_meeting(&mut self) {
        let roster = self.roster();
        let Some(dialler) = self.state.dialler_mut() else {
            return;
        };
        let mut seen = Seen {
            me: self.control.me(),
            links: &self.links,
            outputs: &mut self.outputs,
        };
        dialler.look(&roster, &mut seen);
    }

    // --- Inside ---

    /// Tell the control logic what this node's links are now.
    fn refresh_view(&mut self) {
        let view = LocalView {
            links: self
                .links
                .iter()
                .map(|(peer, info)| Link {
                    peer: peer.clone(),
                    rtt: info.rtt,
                    observed: info.observed.map(Redacted::new),
                    hidden: info.hidden,
                    audio: self.carried.contains(peer),
                    pictures: self.pictured.contains(peer),
                    rates: None,
                })
                .collect(),
            unreachable: self.state.dialler().map_or_else(Vec::new, |dialler| {
                dialler.unreachable.iter().cloned().collect()
            }),
            addresses: self.addresses.clone(),
            tracks: self.tracks.clone(),
            watching: self.watching.iter().copied().collect(),
        };
        self.control.set_view(view);
    }

    /// Carry things between the khef and the control logic until both are quiet.
    fn service(&mut self, now: Timestamp) {
        self.note_leaving(now);
        loop {
            let mut busy = false;
            while let Some(output) = self.khef.poll_output() {
                busy = true;
                self.on_khef_output(output, now);
            }
            // That a link has begun to carry audio, or ceased to, is for the report:
            // the conductor waits for it before letting go of a link it replaces.
            let carried = self.khef.audio_carried();
            // And so is that pictures are taken over a link, or no more.
            let pictured = self.khef.pictures_taken_from();
            if carried != self.carried || pictured != self.pictured {
                self.carried = carried;
                self.pictured = pictured;
                self.refresh_view();
                busy = true;
            }
            while self.state.speaks()
                && let Some(output) = self.control.poll(now)
            {
                busy = true;
                match output {
                    ControlOutput::PublishReport { group_id, object } => {
                        self.counters.reports_published =
                            self.counters.reports_published.saturating_add(1);
                        let track = Track::Report {
                            participant: self.me().clone(),
                        };
                        self.khef
                            .accept_control(None, &track, group_id, &object, now);
                    }
                    ControlOutput::PublishPlan { group_id, object } => {
                        self.counters.plans_issued = self.counters.plans_issued.saturating_add(1);
                        self.khef
                            .accept_control(None, &Track::Plan, group_id, &object, now);
                        self.apply_plan(now);
                    }
                }
            }
            if !busy {
                return;
            }
        }
    }

    fn on_khef_output(&mut self, output: KhefOutput<ParticipantId>, now: Timestamp) {
        match output {
            KhefOutput::Stream { peer, action } => {
                self.outputs.push_back(Output::Stream { peer, action });
            }
            KhefOutput::Datagram { peer, bytes } => {
                self.outputs.push_back(Output::Datagram { peer, bytes });
            }
            // The control logic checks it; only what it takes is kept and flooded.
            KhefOutput::Control {
                from,
                track,
                group,
                payload,
            } => {
                let (accepted, new_plan) = match &track {
                    Track::Plan => {
                        let adopted = self.control.on_plan(group, &payload) == PlanVerdict::Adopted;
                        (adopted, adopted)
                    }
                    Track::Report { participant } => {
                        let verdict = self.control.on_report(participant, group, &payload, now);
                        (verdict == ReportVerdict::Accepted, false)
                    }
                    _ => (false, false),
                };
                if !accepted {
                    self.counters.control_refused = self.counters.control_refused.saturating_add(1);
                    return;
                }
                self.counters.control_accepted = self.counters.control_accepted.saturating_add(1);
                self.khef
                    .accept_control(Some(&from), &track, group, &payload, now);
                // A new plan changes what the node should be connected to; a report may
                // show that a neighbour is now wired and an unplanned link to it can go.
                if new_plan || self.surplus_links {
                    self.apply_plan(now);
                }
            }
            KhefOutput::Produce { alias, wanted } => {
                self.outputs.push_back(Output::Produce { alias, wanted });
            }
            KhefOutput::KeyFrame { alias } => self.outputs.push_back(Output::KeyFrame { alias }),
            KhefOutput::Video {
                alias,
                group,
                start,
                bytes,
                fin,
            } => self.outputs.push_back(Output::Video {
                alias,
                group,
                start,
                bytes,
                fin,
            }),
            KhefOutput::VideoReset { alias, group } => {
                self.outputs.push_back(Output::VideoReset { alias, group });
            }
            // Someone else is asked: whose pictures they are go by another way.
            KhefOutput::VideoRefused { alias, by } => {
                let track = self.video_tracks.iter().find(|track| track.alias == alias);
                if let Some(whose) = track.map(|track| track.participant.clone()) {
                    self.counters.video_refused = self.counters.video_refused.saturating_add(1);
                    let until = now.saturating_add(REFUSED_FOR);
                    self.refused.insert((whose.clone(), by), until);
                    self.routed = None;
                    self.route(now);
                    // Still by one that has said no: there was nobody else to ask.
                    let by = self.ways.get(&whose);
                    if by.is_none_or(|by| self.said_no(&whose, by)) {
                        self.counters.video_nowhere = self.counters.video_nowhere.saturating_add(1);
                    }
                }
            }
            KhefOutput::Said { from } => self.heard(from, now),
            KhefOutput::LinkDead { peer } => {
                self.links.remove(&peer);
                self.outputs.push_back(Output::Hangup { peer });
                self.refresh_view();
                self.lost_a_link(now);
            }
        }
    }

    /// The ids of the nodes the plan pairs `node` with.
    fn planned_peers(plan: &Plan, node: &ParticipantId) -> BTreeSet<ParticipantId> {
        plan.peerings
            .iter()
            .filter_map(|edge| {
                if edge.0 == *node {
                    Some(edge.1.clone())
                } else if edge.1 == *node {
                    Some(edge.0.clone())
                } else {
                    None
                }
            })
            .collect()
    }

    /// For each node the links of `overlay` reach from `me`, the neighbour of `me` on
    /// the way to it: one from which it is fewer links away than from here.
    ///
    /// Where several are, the one the way has gone by till now (`self.ways`) is kept,
    /// so that a way does not turn because the plan changed somewhere else; before
    /// any other, one the link to which is up. Which of the rest is by the node's id,
    /// so that the ways to different nodes go by different neighbours.
    ///
    /// A neighbour that has said no to a node's pictures of late is not asked while
    /// another nearer has not; when all have, whoever else is linked is, the way
    /// round, and that is then kept: see [`Node::way_round`]. Returns with the ways
    /// the nodes reached by a way round.
    fn first_hops(
        &self,
        overlay: &[Edge],
        me: &ParticipantId,
        avoided: &BTreeMap<ParticipantId, ParticipantId>,
    ) -> (
        BTreeMap<ParticipantId, ParticipantId>,
        BTreeSet<ParticipantId>,
    ) {
        let mut beside: BTreeMap<&ParticipantId, Vec<&ParticipantId>> = BTreeMap::new();
        for Edge(a, b) in overlay {
            beside.entry(a).or_default().push(b);
            beside.entry(b).or_default().push(a);
        }
        let far_from = |start: &ParticipantId| -> BTreeMap<&ParticipantId, usize> {
            let Some((start, _)) = beside.get_key_value(start) else {
                return BTreeMap::new();
            };
            let mut far = BTreeMap::from([(*start, 0_usize)]);
            let mut edge = VecDeque::from([(*start, 0_usize)]);
            while let Some((at, hops)) = edge.pop_front() {
                for next in beside.get(at).into_iter().flatten() {
                    if !far.contains_key(next) {
                        far.insert(*next, hops.saturating_add(1));
                        edge.push_back((*next, hops.saturating_add(1)));
                    }
                }
            }
            far
        };
        let from_here = far_from(me);
        let mut neighbours: Vec<&ParticipantId> = beside.get(me).cloned().unwrap_or_default();
        neighbours.sort();
        neighbours.dedup();
        let from_each: Vec<BTreeMap<&ParticipantId, usize>> =
            neighbours.iter().map(|near| far_from(near)).collect();
        let mut hops = BTreeMap::new();
        let mut round = BTreeSet::new();
        for (to, far) in from_here.iter().filter(|(to, _)| **to != me) {
            let nearer: Vec<&ParticipantId> = neighbours
                .iter()
                .zip(&from_each)
                .filter(|(_, theirs)| theirs.get(to).is_some_and(|f| f.saturating_add(1) == *far))
                .map(|(near, _)| *near)
                .collect();
            // Not by a neighbour that is to be avoided, where there is another.
            let others = |avoid: &ParticipantId| -> Vec<&ParticipantId> {
                let kept = nearer.iter().copied().filter(|near| *near != avoid);
                kept.collect()
            };
            let nearer = match avoided.get(*to).map(others) {
                Some(others) if !others.is_empty() => others,
                _ => nearer,
            };
            // Not by one that has said no, where another has not; by a way round
            // that is held, or when every nearer one has said no.
            let said_no = |near: &ParticipantId| self.said_no(to, near);
            let willing: Vec<&ParticipantId> =
                nearer.iter().copied().filter(|n| !said_no(n)).collect();
            let far_from_each = neighbours.iter().copied().zip(&from_each);
            let others = far_from_each.filter_map(|(near, theirs)| Some((near, *theirs.get(to)?)));
            if let Some(by) = self.way_round(to, willing.is_empty(), others) {
                hops.insert((*to).clone(), by);
                round.insert((*to).clone());
                continue;
            }
            let nearer = if willing.is_empty() { nearer } else { willing };
            let held = self.ways.get(*to).filter(|held| nearer.contains(held));
            let up: Vec<&ParticipantId> = nearer
                .iter()
                .copied()
                .filter(|near| self.links.contains_key(*near))
                .collect();
            let turn = to
                .as_bytes()
                .iter()
                .map(|byte| usize::from(*byte))
                .sum::<usize>();
            let pick = |among: &[&'_ ParticipantId]| -> Option<ParticipantId> {
                let at = turn.checked_rem(among.len())?;
                among.get(at).map(|chosen| (*chosen).clone())
            };
            let held_up = held.filter(|held| self.links.contains_key(*held)).cloned();
            let chosen = held_up
                .or_else(|| pick(&up))
                .or_else(|| held.cloned())
                .or_else(|| pick(&nearer));
            if let Some(chosen) = chosen {
                hops.insert((*to).clone(), chosen);
            }
        }
        (hops, round)
    }

    /// The links pictures may go by: the plan's; and for a node that is leaving,
    /// which is not of the plan's graph, those on their way out as well, so that
    /// what crossed it goes on crossing it until the plan names none.
    fn links_for_pictures(&self, plan: &Plan, me: &ParticipantId) -> Vec<Edge> {
        let mut links = plan.audio_overlay.clone();
        if plan.member(me, &self.verifier).is_none() {
            links.extend(plan.audio_retiring.iter().cloned());
        }
        links
    }

    /// The nodes whose pictures could be taken by another neighbour than now: for
    /// whom [`Node::take_another_way`] would find one. Worked out as that would,
    /// without doing it.
    #[must_use]
    pub fn could_turn(&self) -> BTreeSet<ParticipantId> {
        let Some(plan) = self.control.plan() else {
            return BTreeSet::new();
        };
        if !matches!(self.state, State::In(_)) {
            return BTreeSet::new();
        }
        let me = self.control.me();
        let links = self.links_for_pictures(plan, me);
        let other = |(to, was): (&ParticipantId, &ParticipantId)| {
            let mut avoided = self.avoided.clone();
            avoided.insert(to.clone(), was.clone());
            let (hops, _) = self.first_hops(&links, me, &avoided);
            hops.get(to).is_some_and(|is| is != was)
        };
        let ways = self.ways.iter().filter(|way| other(*way));
        ways.map(|(to, _)| to.clone()).collect()
    }

    /// Whether `near` has said no to `to`'s pictures of late.
    fn said_no(&self, to: &ParticipantId, near: &ParticipantId) -> bool {
        self.refused.contains_key(&(to.clone(), near.clone()))
    }

    /// The neighbour to take `to`'s pictures by that is no nearer to it, if they are
    /// to come by a way round: the one they come by so already, while the link to
    /// it is up and it has not said no; or, when `none_nearer` will send them, the
    /// one of `others` (each with how far it is from `to`) that is linked and has
    /// not said no, one with room before one without, then the nearest.
    ///
    /// A way round is kept once taken: a longer way that holds is better than a
    /// shorter one that is refused again. What makes a khef refuse a request that
    /// would bring a track round to itself is the khef's own doing.
    fn way_round<'a>(
        &self,
        to: &ParticipantId,
        none_nearer: bool,
        others: impl Iterator<Item = (&'a ParticipantId, usize)>,
    ) -> Option<ParticipantId> {
        let usable =
            |near: &ParticipantId| self.links.contains_key(near) && !self.said_no(to, near);
        let held = self.ways.get(to).filter(|_| self.detours.contains(to));
        if let Some(held) = held.filter(|held| usable(held)) {
            return Some(held.clone());
        }
        if !none_nearer {
            return None;
        }
        let (rooms, none_spare) = (self.rooms(), self.none_spare());
        let full = |near: &ParticipantId| {
            rooms.get(near) == Some(&Room::Full) || none_spare.contains(near)
        };
        let others = others.filter(|(near, _)| usable(near));
        let best = others.min_by_key(|(near, far)| (full(near), *far, (*near).clone()));
        best.map(|(near, _)| near.clone())
    }

    /// Where audio goes: every microphone in the plan, over this node's tree links. And
    /// the alias of this node's own microphone.
    fn audio_plan(
        &self,
        plan: &Plan,
        me: &ParticipantId,
    ) -> (AudioPlan<ParticipantId>, Option<u64>) {
        let mut audio = AudioPlan {
            // The tree's, and those on their way out of it, which carry audio until
            // what replaces them does.
            links: plan
                .audio_overlay
                .iter()
                .chain(&plan.audio_retiring)
                .filter_map(|edge| {
                    if edge.0 == *me {
                        Some(edge.1.clone())
                    } else if edge.1 == *me {
                        Some(edge.0.clone())
                    } else {
                        None
                    }
                })
                .collect(),
            tracks: BTreeMap::new(),
            own: BTreeSet::new(),
            top_n: TopNConfig {
                n: usize::try_from(plan.audio_top_n).unwrap_or(usize::MAX),
                ..TopNConfig::default()
            },
        };
        let mut mic_alias = None;
        for member in &plan.roster {
            let participant = self.verifier.participant_id(&member.key);
            for assigned in &member.tracks {
                if !assigned.track.audio || assigned.track.source != Source::Main {
                    continue;
                }
                let name = TrackName {
                    meeting: self.meeting.clone(),
                    track: assigned.track.of(participant.clone()),
                };
                let Some(name) = name.to_full_name() else {
                    continue;
                };
                audio.tracks.insert(assigned.alias, name);
                if participant == *me {
                    audio.own.insert(assigned.alias);
                    mic_alias.get_or_insert(assigned.alias);
                }
            }
        }
        (audio, mic_alias)
    }

    /// Where video goes: every video track in the plan, each from this node itself or
    /// from the neighbour on the way to whoever makes it. To begin with the way is the
    /// audio tree's.
    fn video_plan(
        &self,
        plan: &Plan,
        me: &ParticipantId,
    ) -> (
        VideoPlan<ParticipantId>,
        Vec<VideoTrack>,
        BTreeMap<ParticipantId, ParticipantId>,
        BTreeSet<ParticipantId>,
    ) {
        // A node that is leaving is not of the tree: what crossed it goes on crossing
        // it by the links on their way out, until the plan names none.
        let links = self.links_for_pictures(plan, me);
        let (hops, round) = self.first_hops(&links, me, &self.avoided);
        let mut video = VideoPlan::default();
        let mut listed = Vec::new();
        for member in &plan.roster {
            let participant = self.verifier.participant_id(&member.key);
            let own = participant == *me;
            for assigned in member
                .tracks
                .iter()
                .filter(|assigned| !assigned.track.audio)
            {
                let name = TrackName {
                    meeting: self.meeting.clone(),
                    track: assigned.track.of(participant.clone()),
                };
                let Some(name) = name.to_full_name() else {
                    continue;
                };
                listed.push(VideoTrack {
                    alias: assigned.alias,
                    participant: participant.clone(),
                    source: assigned.track.source,
                    rendition: assigned.track.rendition.clone(),
                    shape: assigned.track.shape,
                    own,
                    watchers: 0,
                });
                // A track of someone the tree does not reach yet is listed, and has no way.
                let from = if own {
                    VideoFrom::Here
                } else if let Some(hop) = hops.get(&participant) {
                    VideoFrom::Link(hop.clone())
                } else {
                    continue;
                };
                video
                    .tracks
                    .insert(assigned.alias, VideoRoute { name, from });
            }
        }
        (video, listed, hops, round)
    }

    /// Bring this node into line with the plan it holds, as far as its phase has it
    /// follow one: its connections and its khef while it is on its way in or in, its
    /// khef alone while it is leaving.
    fn apply_plan(&mut self, now: Timestamp) {
        match self.state {
            State::Joining(_) | State::In(_) => {
                let (to_dial, to_close) = self.wiring(now);
                self.route(now);
                self.connect(to_dial, to_close, now);
            }
            State::Leaving(_) => self.route(now),
            State::Idle | State::Left => {}
        }
    }

    /// Tell the khef where the plan held sends audio and video.
    fn route(&mut self, now: Timestamp) {
        let Some(plan) = self.control.plan() else {
            return;
        };
        // What the khef is told follows from the plan and from which links are up:
        // asked again of the same, there is nothing to work out. (A node is asked at
        // every report that comes while it holds a link the plan does not name.)
        let from = (plan.stamp, self.links.keys().cloned().collect::<Vec<_>>());
        if self.routed.as_ref() == Some(&from) {
            return;
        }
        // A no is forgotten in time: but whoever went round because of it stays.
        self.refused.retain(|_, until| *until > now);
        let me = self.control.me().clone();
        let (audio, mic_alias) = self.audio_plan(plan, &me);
        let (video, video_tracks, ways, detours) = self.video_plan(plan, &me);
        self.routed = Some(from);
        self.ways = ways;
        self.detours = detours;
        self.mic_alias = mic_alias;
        if audio != self.audio {
            self.audio = audio.clone();
            self.khef.set_audio_plan(audio, now);
        }
        self.video_tracks = video_tracks;
        if video != self.video {
            self.video = video.clone();
            self.khef.set_video_plan(video, now);
        }
    }

    /// Dial and hang up as [`Node::wiring`] said to.
    fn connect(
        &mut self,
        to_dial: Vec<ParticipantId>,
        to_close: Vec<ParticipantId>,
        now: Timestamp,
    ) {
        if let Some(dialler) = self.state.dialler_mut() {
            let mut seen = Seen {
                me: self.control.me(),
                links: &self.links,
                outputs: &mut self.outputs,
            };
            for peer in to_dial {
                dialler.dial(peer, &mut seen);
            }
        }
        if !to_close.is_empty() {
            for peer in to_close {
                self.links.remove(&peer);
                self.khef.link_down(&peer, now);
                self.outputs.push_back(Output::Hangup { peer });
            }
            self.refresh_view();
        }
    }

    /// What the plan held asks of this node's connections: whom to dial, and which
    /// links to let go. Whoever dropped out of the roster is looked for from now.
    fn wiring(&mut self, now: Timestamp) -> (Vec<ParticipantId>, Vec<ParticipantId>) {
        let roster: BTreeSet<ParticipantId> = self.roster().into_iter().collect();
        let me = self.control.me().clone();
        let said = |peer: &ParticipantId| {
            let report = self.control.report_of(peer);
            report.is_some_and(|report| report.leaving)
        };
        let noted = self.state.dialler_mut();
        let forgiven = noted.is_some_and(|dialler| dialler.note_roster(&roster, &me, said, now));
        if forgiven {
            self.refresh_view();
        }
        let (Some(plan), Some(dialler)) = (self.control.plan(), self.state.dialler()) else {
            return (Vec::new(), Vec::new());
        };
        let planned = Self::planned_peers(plan, &me);

        // The lower participant id dials.
        let to_dial: Vec<ParticipantId> = planned
            .iter()
            .filter(|peer| {
                me < **peer
                    && !self.links.contains_key(*peer)
                    && !dialler.unreachable.contains(*peer)
            })
            .cloned()
            .collect();

        // A link the plan does not name goes only once both ends are wired as the plan
        // says: until then it may be the other end's only way to receive the plan, or to be
        // heard of at all if the plan does not know it yet. How the other end stands is
        // read from its report. (Not "has applied this plan": a node the plan asks nothing
        // new of says so only in its next regular report, and a node holding all its
        // planned links receives plans over them. But a plan of this term: every node
        // says at once when it follows another conductor or another term.)
        let all_up = planned.iter().all(|peer| self.links.contains_key(peer));
        let surplus: Vec<(ParticipantId, LinkInfo)> = self
            .links
            .iter()
            .filter(|(peer, _)| !planned.contains(*peer))
            .map(|(peer, info)| (peer.clone(), *info))
            .collect();
        // And a node the plan gives no link at all keeps what it has: the plan may be
        // of a moment when no link of its own could be counted on, and a link the
        // plan does not name is then its only way to hear the next.
        let to_close: Vec<ParticipantId> = if roster.contains(&me) && all_up && !planned.is_empty()
        {
            surplus
                .iter()
                .filter(|(peer, info)| {
                    // What it says must have been said since this link came up, and
                    // of this conductor's term. A report from before it was cut off
                    // lists links it no longer has, and may be the only reason the
                    // plan lists it at all; and a link closed on its word is closed
                    // every time it comes up, before the plan has crossed it.
                    let said = self.control.report_since(peer, info.since);
                    roster.contains(peer)
                        && said.is_some_and(|report| {
                            report.follows.as_ref() == Some(&plan.conductor)
                                && report
                                    .applied_plan
                                    .is_some_and(|applied| applied.term == plan.stamp.term)
                                && Self::planned_peers(plan, peer).iter().all(|other| {
                                    report.links.iter().any(|link| link.peer == *other)
                                })
                        })
                })
                .map(|(peer, _)| peer.clone())
                .collect()
        } else {
            Vec::new()
        };
        self.surplus_links = surplus.len() > to_close.len();
        (to_dial, to_close)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_is_said_by_what_is_sent_of_what_may_be_and_does_not_waver_about_a_mark() {
        // No limit, plenty of room, whatever is sent.
        assert_eq!(room(0, 9_000, Room::Full), Room::Ample);
        assert_eq!(room(1_000, 590, Room::Ample), Room::Ample);
        assert_eq!(room(1_000, 600, Room::Ample), Room::Tight);
        assert_eq!(room(1_000, 900, Room::Ample), Room::Full);
        // Less is said again only a tenth under where more was.
        assert_eq!(room(1_000, 550, Room::Tight), Room::Tight);
        assert_eq!(room(1_000, 490, Room::Tight), Room::Ample);
        assert_eq!(room(1_000, 850, Room::Full), Room::Full);
        assert_eq!(room(1_000, 790, Room::Full), Room::Tight);
        assert_eq!(room(1_000, 400, Room::Full), Room::Ample);
    }
}
