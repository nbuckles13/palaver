use palaver_control::{
    LocalView, Output as ControlOutput, PlanVerdict, REPORT_TIMEOUT, ReportVerdict,
};
use palaver_khef_core::{
    Action, AudioOut, AudioPlan, Khef, KhefConfig, LinkWatchConfig, Output as KhefOutput, Role,
    StreamId, StreamKind, TopNConfig, VideoConfig, VideoFrom, VideoPlan, VideoRoute,
};
use palaver_moq_wire::Setup;
use palaver_proto::{
    Edge, Link, MediaTrack, MeetingTag, ParticipantId, Plan, Redacted, Report, Shape, Signer,
    Source, Timestamp, Track, TrackName, Verifier,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::SocketAddr;
use std::time::Duration;

mod leave;
mod seek;
use leave::Leaving;
pub use leave::{LEAVE_GRACE, LEAVE_MOST, LEAVE_WORD};
use seek::{Alone, Sought};
pub use seek::{SEEK_FIRST, SEEK_FOR, SEEK_MOST, SEEK_ONCE_AFTER, SEEK_ONCE_STEP};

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
    dialing: BTreeSet<ParticipantId>,
    unreachable: BTreeSet<ParticipantId>,
    /// Entry points given at join, not yet tried.
    entry_points: VecDeque<ParticipantId>,
    /// The roster of the plan this node last carried out; and whoever dropped out of
    /// it lately, who is looked for.
    roster_was: BTreeSet<ParticipantId>,
    sought: BTreeMap<ParticipantId, Sought>,
    /// With no link and everyone tried: since when, and when they are all tried again.
    alone: Option<Alone>,
    /// This node is leaving the meeting.
    leaving: Option<Leaving>,
    /// The control logic runs: this node created the meeting, or has had a link.
    started: bool,
    /// The node holds a link the plan does not name, kept until the other end is wired.
    surplus_links: bool,
    /// The alias the plan gives this node's microphone.
    mic_alias: Option<u64>,
    /// What the khef was last told about audio, so it is told again only on a change.
    audio: AudioPlan<ParticipantId>,
    /// The neighbours the khef last said audio is carried to and from: told in the
    /// report, and so told again only on a change.
    carried: BTreeSet<ParticipantId>,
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
            dialing: BTreeSet::new(),
            unreachable: BTreeSet::new(),
            entry_points: VecDeque::new(),
            roster_was: BTreeSet::new(),
            sought: BTreeMap::new(),
            alone: None,
            leaving: None,
            started: false,
            surplus_links: false,
            mic_alias: None,
            audio: AudioPlan::default(),
            carried: BTreeSet::new(),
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
        let control = self.started.then(|| self.control.next_wake(now));
        [
            control,
            self.khef.next_wake(),
            self.seek_wake(),
            self.leave_wake(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    // --- Starting ---

    /// As conductor: move someone in the audio tree, for the sake of moving one. See
    /// [`palaver_control::Node::move_someone`].
    pub fn move_someone(&mut self, now: Timestamp) -> Option<[ParticipantId; 3]> {
        let moved = self.control.move_someone(now);
        self.service(now);
        moved
    }

    /// As conductor: rebalance the audio tree. See
    /// [`palaver_control::Node::rebalance`].
    pub fn rebalance(&mut self, now: Timestamp) -> Option<Vec<ParticipantId>> {
        let who = self.control.rebalance(now);
        self.service(now);
        who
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
        let heir = self.control.hand_over(now);
        self.service(now);
        heir
    }

    /// Wire meetings by `rule` when this node conducts, in place of the usual one.
    pub fn set_rule(&mut self, rule: palaver_control::Rule, now: Timestamp) {
        self.control.set_rule(rule);
        self.service(now);
    }

    /// Create a meeting: this node is its conductor.
    pub fn create_meeting(&mut self, now: Timestamp) {
        if self.control.create_meeting() {
            self.started = true;
            self.service(now);
        }
    }

    /// Join a meeting through one of `entry_points`, tried in order.
    pub fn join(&mut self, entry_points: Vec<ParticipantId>, now: Timestamp) {
        self.entry_points = entry_points.into();
        self.look_for_the_meeting();
        self.service(now);
    }

    /// Where this node can be reached has changed. Its next report says so.
    pub fn set_addresses(&mut self, addresses: Vec<Redacted<SocketAddr>>, now: Timestamp) {
        if self.addresses != addresses {
            self.addresses = addresses;
            self.refresh_view();
            self.service(now);
        }
    }

    /// The tracks this node can send have changed. Its next report says so.
    pub fn set_tracks(&mut self, tracks: Vec<MediaTrack>, now: Timestamp) {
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
        self.dialing.remove(&peer);
        if peer == *self.me() || self.links.contains_key(&peer) {
            return;
        }
        // It answered, whatever was thought before.
        self.unreachable.remove(&peer);
        let info = LinkInfo {
            rtt,
            observed,
            hidden: None,
            since: now,
        };
        self.links.insert(peer.clone(), info);
        self.khef.link_up(peer, role, now);
        self.started = true;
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
        // If the plan still names the peer, try to get it back.
        self.apply_plan(now);
        self.look_for_the_meeting();
        self.service(now);
    }

    /// A dial the node asked for gave up.
    pub fn dial_failed(&mut self, peer: &ParticipantId, now: Timestamp) {
        if !self.dialing.remove(peer) {
            return;
        }
        if !self.was_sought(peer) {
            self.unreachable.insert(peer.clone());
            self.refresh_view();
        }
        self.look_for_the_meeting();
        self.service(now);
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
        self.khef.on_data(peer, stream, kind, bytes, fin, now);
        self.service(now);
    }

    /// `peer` reset a stream.
    pub fn on_reset(&mut self, peer: &ParticipantId, stream: StreamId, now: Timestamp) {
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
        self.khef.unwatch(alias, now);
        if self.watching.remove(&alias) {
            self.refresh_view();
        }
        self.service(now);
    }

    /// The decoder has lost its place in group `lost` of a track this node watches, and
    /// needs a key frame: a group after that one.
    pub fn ask_key_frame(&mut self, alias: u64, lost: u64, now: Timestamp) {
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
        self.khef.local_video(alias, group, start, bytes, fin, now);
        self.service(now);
    }

    /// Give up a group of this node's own part way.
    pub fn local_video_reset(&mut self, alias: u64, group: u64, now: Timestamp) {
        self.khef.local_video_reset(alias, group, now);
        self.service(now);
    }

    /// Time has passed: watch the links, and let the control logic send what is due.
    pub fn poll(&mut self, now: Timestamp) {
        self.khef.set_elsewhere(self.elsewhere());
        self.khef.poll(now);
        self.seek(now);
        self.service(now);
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
                })
                .collect(),
            unreachable: self.unreachable.iter().cloned().collect(),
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
            if carried != self.carried {
                self.carried = carried;
                self.refresh_view();
                busy = true;
            }
            while self.started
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
            KhefOutput::LinkDead { peer } => {
                self.links.remove(&peer);
                self.outputs.push_back(Output::Hangup { peer });
                self.refresh_view();
                self.apply_plan(now);
                self.look_for_the_meeting();
            }
        }
    }

    fn dial(&mut self, peer: ParticipantId) {
        // Whoever is leaving makes no new link.
        if self.leaving.is_none()
            && peer != *self.me()
            && !self.links.contains_key(&peer)
            && self.dialing.insert(peer.clone())
        {
            self.outputs.push_back(Output::Dial { peer });
        }
    }

    /// With no link, find a way in: dial the entry points given at join, then the
    /// members of the last plan seen, up to [`LOOK_AT_ONCE`] of them at a time.
    ///
    /// Not one at a time: a dial that nobody answers takes seconds to give up, and a
    /// node cut off with some of the meeting may have known a dozen others before it
    /// comes to one that is on its own side. The first to answer is a way in; a link
    /// that comes of another is kept or let go as the plan says, as any is.
    fn look_for_the_meeting(&mut self) {
        // Whoever is leaving looks for nobody.
        if !self.links.is_empty() || self.leaving.is_some() {
            return;
        }
        while self.dialing.len() < LOOK_AT_ONCE {
            let next = self.entry_points.pop_front().or_else(|| {
                let roster = &self.control.plan()?.roster;
                let mut members = roster
                    .iter()
                    .map(|member| self.verifier.participant_id(&member.key));
                members.find(|peer| {
                    peer != self.control.me()
                        && !self.unreachable.contains(peer)
                        && !self.dialing.contains(peer)
                })
            });
            let Some(peer) = next else {
                return;
            };
            // An entry point that is this node itself, or being dialled already.
            if peer == *self.me() || self.dialing.contains(&peer) {
                continue;
            }
            let before = self.dialing.len();
            self.dial(peer);
            // Whatever keeps a dial from being made, it is not asked for for ever.
            if self.dialing.len() == before {
                return;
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

    /// For each node the overlay reaches from `me`, the neighbour of `me` on the way to it.
    fn first_hops(overlay: &[Edge], me: &ParticipantId) -> BTreeMap<ParticipantId, ParticipantId> {
        let beside = |at: &ParticipantId| -> Vec<ParticipantId> {
            overlay
                .iter()
                .filter_map(|edge| {
                    if edge.0 == *at {
                        Some(edge.1.clone())
                    } else if edge.1 == *at {
                        Some(edge.0.clone())
                    } else {
                        None
                    }
                })
                .collect()
        };
        let mut hops = BTreeMap::new();
        let mut edge: VecDeque<(ParticipantId, ParticipantId)> = beside(me)
            .into_iter()
            .map(|first| (first.clone(), first))
            .collect();
        while let Some((at, first)) = edge.pop_front() {
            if at == *me || hops.contains_key(&at) {
                continue;
            }
            hops.insert(at.clone(), first.clone());
            for further in beside(&at) {
                edge.push_back((further, first.clone()));
            }
        }
        hops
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
    ) -> (VideoPlan<ParticipantId>, Vec<VideoTrack>) {
        // A node that is leaving is not of the tree: what crossed it goes on crossing
        // it by the links on their way out, until the plan names none.
        let hops = if plan.member(me, &self.verifier).is_some() {
            Self::first_hops(&plan.audio_overlay, me)
        } else {
            let mut ways = plan.audio_overlay.clone();
            ways.extend(plan.audio_retiring.iter().cloned());
            Self::first_hops(&ways, me)
        };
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
        (video, listed)
    }

    /// Bring this node's connections and its khef into line with the plan it holds.
    fn apply_plan(&mut self, now: Timestamp) {
        let Some(plan) = self.control.plan() else {
            return;
        };
        let me = self.control.me().clone();
        let planned = Self::planned_peers(plan, &me);
        let roster: BTreeSet<ParticipantId> = plan
            .roster
            .iter()
            .map(|member| self.verifier.participant_id(&member.key))
            .collect();
        self.note_roster(&roster, now);
        let Some(plan) = self.control.plan() else {
            return;
        };

        // The lower participant id dials.
        let to_dial: Vec<ParticipantId> = planned
            .iter()
            .filter(|peer| {
                me < **peer && !self.links.contains_key(*peer) && !self.unreachable.contains(*peer)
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

        let (audio, mic_alias) = self.audio_plan(plan, &me);
        let (video, video_tracks) = self.video_plan(plan, &me);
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
        for peer in to_dial {
            self.dial(peer);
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
}
