//! A whole meeting in the simulator.
//!
//! Every node is a real [`palaver_node::Node`], which is the real khef and the real control
//! logic driven together, and what crosses the simulated links is what would cross real
//! ones: `MoQ` sessions on streams, and datagrams.
//!
//! The simulator supplies only what the network and the operating system would:
//!
//! - connections: a dial succeeds after a delay, or fails after a timeout if the two nodes
//!   cannot reach each other or the other is not running;
//! - streams that deliver their bytes in order after a delay, and datagrams that may
//!   overtake one another;
//! - a clock.
//!
//! Everything else is the nodes' own doing, including noticing that a neighbour has crashed
//! (its links fall silent).
//!
//! Signatures are the stand-in kind (`fake-crypto`): the simulator tests behaviour, not
//! cryptography.

use crate::{NodeId, Rng, World};
use palaver_khef_core::{
    Action, AudioOut, GroupReader, GroupWriter, LinkWatchConfig, Role, Sent, StreamId, StreamKind,
    Twice,
};
use palaver_moq_wire::{PalaverExtensions, Setup};
use palaver_node::{Config, Counters, LinkLoad, Node, Output, Phase};
use palaver_proto::sign::fake::{FakeIdentity, FakeVerifier};
use palaver_proto::{
    MediaTrack, MeetingTag, ParticipantId, Plan, Redacted, Signer, Source, Timestamp, Verifier,
};
use palaver_topology::{Rule, graph};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// Most nodes a simulated meeting can hold: the stand-in identities have one seed byte.
pub const MAX_NODES: NodeId = 256;
/// The length of a filler datagram.
const FILLER_BYTES: usize = 5;

/// What can reach a node. A link is named by the node at its other end and by which
/// connection between the two it is, so that bytes still on their way when a connection is
/// replaced are not taken for the new one's.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Event {
    /// The node asked to be called.
    Wake,
    /// A connection to `peer` is established. `dialled` if this end dialled it.
    LinkUp {
        peer: NodeId,
        connection: u64,
        dialled: bool,
    },
    /// The other end closed the connection.
    LinkDown { peer: NodeId, connection: u64 },
    /// A dial to `peer` gave up.
    DialFailed { peer: NodeId },
    Data {
        from: NodeId,
        connection: u64,
        stream: StreamId,
        unidirectional: bool,
        bytes: Vec<u8>,
        fin: bool,
    },
    Reset {
        from: NodeId,
        connection: u64,
        stream: StreamId,
    },
    Datagram {
        from: NodeId,
        connection: u64,
        bytes: Vec<u8>,
    },
}

struct Member {
    node: Node<FakeIdentity, FakeVerifier>,
    /// The connections this node holds, by the node at the other end.
    links: BTreeMap<NodeId, u64>,
    /// The kind of each stream this node opened and has not finished, by connection and
    /// number.
    kinds: BTreeMap<(u64, u64), StreamKind>,
    /// The connections on which this node has opened its control stream.
    control_streams: BTreeSet<u64>,
    /// Audio frames this node's client was given to play: (alias, frame).
    heard: Vec<(u64, u64)>,
    /// What video did at this node.
    video: Video,
    /// What the node had counted when last looked at.
    counted: Counters,
    /// The earliest wake already scheduled, so each call does not schedule another.
    wake_at: Option<Timestamp>,
}

/// What video did at one node.
#[derive(Default)]
struct Video {
    /// Whether the node has been told that its camera is watched.
    filming: bool,
    /// How many key frames have been asked of its camera.
    keys: u64,
    /// The groups its camera is part way through.
    writers: BTreeMap<u64, GroupWriter>,
    /// The groups it is being given, by alias and number.
    readers: BTreeMap<(u64, u64), GroupReader>,
    /// Frames its client was given to show: (alias, group, frame).
    seen: Vec<(u64, u64, Vec<u8>)>,
    /// Groups it was told were given up part way: (alias, group).
    given_up: Vec<(u64, u64)>,
}

impl Video {
    /// Do what the node said about video.
    fn carry_out(&mut self, output: Output) {
        match output {
            Output::Produce { wanted, .. } => self.filming = wanted,
            Output::KeyFrame { .. } => self.keys = self.keys.saturating_add(1),
            Output::Video {
                alias,
                group,
                start,
                bytes,
                fin,
            } => {
                if start {
                    self.readers.insert((alias, group), GroupReader::new());
                }
                let mut whole = Vec::new();
                if let Some(reader) = self.readers.get_mut(&(alias, group))
                    && reader.feed(&bytes, &mut whole).is_ok()
                {
                    for object in whole {
                        self.seen.push((alias, group, object.payload));
                    }
                }
                if fin {
                    self.readers.remove(&(alias, group));
                }
            }
            Output::VideoReset { alias, group } => {
                self.readers.remove(&(alias, group));
                self.given_up.push((alias, group));
            }
            _ => {}
        }
    }
}

/// Counters over a run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    /// Reports published by nodes.
    pub reports_published: u64,
    /// Control objects sent over links, each on a stream of its own.
    pub objects_sent: u64,
    /// Bytes sent on streams: control objects and the `MoQ` messages around them.
    pub bytes_sent: u64,
    /// Audio datagrams sent over links.
    pub audio_sent: u64,
    /// Fillers sent on links with nothing else to carry.
    pub fillers_sent: u64,
    /// Control objects the receiver already had or would not take.
    pub objects_dropped: u64,
    /// Plans issued by conductors.
    pub plans_issued: u64,
    /// Connections established.
    pub links_made: u64,
    /// Dials that failed.
    pub dials_failed: u64,
    /// `MoQ` sessions closed for a protocol error. Always a bug somewhere.
    pub sessions_closed: u64,
}

/// A simulated meeting.
pub struct Meeting {
    world: World<Event>,
    jitter: Rng,
    tag: MeetingTag,
    nodes: BTreeMap<NodeId, Member>,
    /// Every node that ever joined, by participant id.
    by_id: BTreeMap<ParticipantId, NodeId>,
    /// Pairs that cannot connect, lower node first.
    blocked: BTreeSet<(NodeId, NodeId)>,
    connections: u64,
    /// Every session closed for a protocol error: when, by whom, and why.
    closed: Vec<String>,
    /// Whatever a node asked for that its phase gives it no business asking.
    faults: Vec<String>,
    /// When the last bytes sent on each stream will arrive, so that later ones do not
    /// arrive first: by sender, connection and the sender's name for the stream.
    stream_clock: BTreeMap<(NodeId, u64, StreamId), Timestamp>,
    stats: Stats,
    /// One-way delay of every link.
    pub link_delay: Duration,
    /// Extra random delay, up to this much. Lets datagrams, and bytes on different streams,
    /// overtake each other.
    pub link_jitter: Duration,
    /// How long a successful dial takes.
    pub dial_time: Duration,
    /// How long a dial to an unreachable node takes to give up.
    pub dial_timeout: Duration,
    /// How each node watches its links: how often an idle link carries a filler, and how
    /// long a silence means the neighbour is gone.
    pub link_watch: LinkWatchConfig,
    /// How a node wires the meeting when it conducts.
    rule: Rule,
}

fn ordered(a: NodeId, b: NodeId) -> (NodeId, NodeId) {
    (a.min(b), a.max(b))
}

/// A stream as the other end of the connection names it.
const fn flipped(stream: StreamId) -> StreamId {
    match stream {
        StreamId::Ours(n) => StreamId::Theirs(n),
        StreamId::Theirs(n) => StreamId::Ours(n),
    }
}

impl Meeting {
    #[must_use]
    pub fn new(seed: u64) -> Option<Self> {
        let world = World::new(seed);
        let jitter = world.rng().derive(u64::MAX);
        Some(Self {
            world,
            jitter,
            tag: MeetingTag::new(b"sim-meeting")?,
            nodes: BTreeMap::new(),
            by_id: BTreeMap::new(),
            blocked: BTreeSet::new(),
            closed: Vec::new(),
            faults: Vec::new(),
            connections: 0,
            stream_clock: BTreeMap::new(),
            stats: Stats::default(),
            link_delay: Duration::from_millis(5),
            link_jitter: Duration::from_millis(2),
            dial_time: Duration::from_millis(30),
            dial_timeout: Duration::from_millis(500),
            link_watch: LinkWatchConfig::default(),
            rule: graph,
        })
    }

    #[must_use]
    pub const fn now(&self) -> Timestamp {
        self.world.now()
    }

    /// Fingerprint of everything that has happened; equal for equal seeds and inputs.
    #[must_use]
    pub const fn trace(&self) -> u64 {
        self.world.trace()
    }

    #[must_use]
    pub const fn stats(&self) -> Stats {
        self.stats
    }

    /// The participant id node `node` has, or would have.
    #[must_use]
    pub fn id_of(node: NodeId) -> ParticipantId {
        FakeVerifier.participant_id(&Self::identity(node).public_key())
    }

    /// The stand-in identity of node `node`.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "nodes that can join are below MAX_NODES (256); a higher number has no node, and wraps as it always has"
    )]
    const fn identity(node: NodeId) -> FakeIdentity {
        FakeIdentity(node as u8)
    }

    /// The microphone track every simulated node offers.
    #[must_use]
    pub fn microphone() -> MediaTrack {
        MediaTrack {
            audio: true,
            source: Source::Main,
            rendition: b"opus".to_vec(),
            shape: None,
        }
    }

    /// The camera track every simulated node offers.
    #[must_use]
    pub fn camera() -> MediaTrack {
        MediaTrack {
            audio: false,
            source: Source::Main,
            rendition: b"360p".to_vec(),
            shape: None,
        }
    }

    fn add(&mut self, node: NodeId) -> bool {
        if node >= MAX_NODES || self.by_id.values().any(|n| *n == node) {
            return false;
        }
        let config = Config {
            meeting: self.tag.clone(),
            name: Redacted::new(format!("node {node}")),
            first_sequence: 1,
            setup: Setup {
                palaver: Some(PalaverExtensions { version: 1 }),
                ..Setup::default()
            },
            link_watch: self.link_watch,
            tracks: vec![Self::microphone(), Self::camera()],
            addresses: Vec::new(),
        };
        self.by_id.insert(Self::id_of(node), node);
        let mut made = Node::new(config, Self::identity(node), FakeVerifier);
        made.set_rule(self.rule, self.world.now());
        self.nodes.insert(
            node,
            Member {
                node: made,
                links: BTreeMap::new(),
                kinds: BTreeMap::new(),
                control_streams: BTreeSet::new(),
                heard: Vec::new(),
                video: Video::default(),
                counted: Counters::default(),
                wake_at: None,
            },
        );
        true
    }

    /// Have every node, and those to come, wire the meeting by `rule` when it conducts:
    /// to try a rule, or to have a working meeting rewired at a moment a test chooses.
    pub fn rule(&mut self, rule: Rule) {
        self.rule = rule;
        let now = self.world.now();
        let nodes: Vec<NodeId> = self.nodes.keys().copied().collect();
        for node in nodes {
            if let Some(member) = self.nodes.get_mut(&node) {
                member.node.set_rule(rule, now);
            }
            self.carry_out(node);
        }
    }

    /// What `node`'s khef has sent to all its neighbours together, since each link
    /// came up: its own client's, and other people's that it passed on.
    #[must_use]
    pub fn sent(&self, node: NodeId) -> Sent {
        let mut all = Sent::default();
        let Some(member) = self.nodes.get(&node) else {
            return all;
        };
        for (_, sent) in member.node.sent() {
            for (sum, part) in [(&mut all.own, sent.own), (&mut all.others, sent.others)] {
                sum.audio_packets = sum.audio_packets.saturating_add(part.audio_packets);
                sum.audio_bytes = sum.audio_bytes.saturating_add(part.audio_bytes);
                sum.video_bytes = sum.video_bytes.saturating_add(part.video_bytes);
            }
            all.taken_on = all.taken_on.saturating_add(sent.taken_on);
        }
        all
    }

    /// What has come to `node`'s khef that it already had, or had no more use for.
    #[must_use]
    pub fn twice(&self, node: NodeId) -> Twice {
        self.nodes
            .get(&node)
            .map(|member| member.node.twice())
            .unwrap_or_default()
    }

    /// Ask `node`, as conductor, to give each node `links` links at most: what it is to
    /// be, or `None` if it does not conduct.
    pub fn link_ceiling(&mut self, node: NodeId, links: u64) -> Option<u64> {
        let now = self.world.now();
        let set = self.nodes.get_mut(&node)?.node.set_link_ceiling(links, now);
        self.carry_out(node);
        set
    }

    /// Tell `node` that it may send `upload` bit/s in all and is sending `sending`.
    pub fn sending(&mut self, node: NodeId, upload: u64, sending: u64) {
        let now = self.world.now();
        if let Some(member) = self.nodes.get_mut(&node) {
            member.node.set_upload(upload, now);
            member.node.set_sending(sending, now);
        }
        self.carry_out(node);
    }

    /// Tell `node` that it may send `upload` bit/s in all, and what each of its links
    /// to these nodes carries now: all it sends is the sum of them.
    pub fn loads(&mut self, node: NodeId, upload: u64, loads: &[(NodeId, LinkLoad)]) {
        let now = self.world.now();
        let sending = loads.iter().map(|(_, load)| load.sending).sum();
        let loads = loads.iter().map(|(peer, load)| (Self::id_of(*peer), *load));
        if let Some(member) = self.nodes.get_mut(&node) {
            member.node.set_upload(upload, now);
            member.node.measured(sending, &loads.collect(), now);
        }
        self.carry_out(node);
    }

    /// How much more each neighbour of `node` has told it they can send it, or below
    /// nought how much less they are to, in order of node number.
    #[must_use]
    pub fn spares(&self, node: NodeId) -> Vec<(NodeId, Option<i64>)> {
        let Some(member) = self.nodes.get(&node) else {
            return Vec::new();
        };
        let spares = member.node.spares().into_iter();
        let spares = spares.filter_map(|(peer, spare)| Some((self.node_of(&peer)?, spare)));
        let mut spares: Vec<(NodeId, Option<i64>)> = spares.collect();
        spares.sort_unstable();
        spares
    }

    /// How often `node` took pictures by another neighbour because the one they came
    /// by said it was to be sent less.
    #[must_use]
    pub fn moved(&self, node: NodeId) -> u64 {
        let counters = self.nodes.get(&node).map(|member| member.node.counters());
        counters.map_or(0, |counters| counters.video_moved)
    }

    /// Have `node` say no to whoever asks it for pictures it does not send them
    /// already, or stop saying so.
    pub fn refuse(&mut self, node: NodeId, refusing: bool) {
        if let Some(member) = self.nodes.get_mut(&node) {
            member.node.set_refusing(refusing);
        }
    }

    /// How often `node` was refused pictures it asked a neighbour for, and how
    /// often of those it had nobody else to ask.
    #[must_use]
    pub fn refusals(&self, node: NodeId) -> (u64, u64) {
        let counters = self.nodes.get(&node).map(|member| member.node.counters());
        counters.map_or((0, 0), |c| (c.video_refused, c.video_nowhere))
    }

    /// How much room each neighbour of `node` has told it they have, by node number.
    #[must_use]
    pub fn rooms(&self, node: NodeId) -> Vec<(NodeId, palaver_proto::Room)> {
        let Some(member) = self.nodes.get(&node) else {
            return Vec::new();
        };
        let rooms = member.node.rooms().into_iter();
        rooms
            .filter_map(|(peer, room)| Some((self.node_of(&peer)?, room)))
            .collect()
    }

    /// Have `node` take `whose` pictures by another neighbour: by whom they came and
    /// by whom they come now, or `None` if there is no other as near.
    pub fn another_way(&mut self, node: NodeId, whose: NodeId) -> Option<[NodeId; 2]> {
        let now = self.world.now();
        let whose = Self::id_of(whose);
        let turned = self
            .nodes
            .get_mut(&node)?
            .node
            .take_another_way(&whose, now);
        self.carry_out(node);
        let [was, is] = turned?;
        Some([self.node_of(&was)?, self.node_of(&is)?])
    }

    /// Whether `node` says `whose` pictures could be taken by another neighbour.
    #[must_use]
    pub fn could_turn(&self, node: NodeId, whose: NodeId) -> bool {
        let whose = Self::id_of(whose);
        let member = self.nodes.get(&node);
        member.is_some_and(|member| member.node.could_turn().contains(&whose))
    }

    /// How every video track `node` has to do with stands, by node number: the
    /// alias, whom it is asked of, and whom it is sent to.
    #[must_use]
    pub fn video_ways(&self, node: NodeId) -> Vec<(u64, Option<NodeId>, Vec<NodeId>)> {
        let Some(member) = self.nodes.get(&node) else {
            return Vec::new();
        };
        let ways = member.node.video_ways().into_iter();
        ways.map(|way| {
            let from = way.from.as_ref().and_then(|peer| self.node_of(peer));
            let to = way.to.iter().filter_map(|peer| self.node_of(peer));
            (way.alias, from, to.collect())
        })
        .collect()
    }

    /// The way the video track `alias` comes to `node`, as `node` knows it: every
    /// node it has passed through, from the camera's to `node` itself.
    #[must_use]
    pub fn way_of(&self, node: NodeId, alias: u64) -> Option<Vec<NodeId>> {
        let ways = self.nodes.get(&node)?.node.video_ways();
        let way = ways.into_iter().find(|way| way.alias == alias)?.way?;
        way.iter().map(|khef| self.node_of(khef)).collect()
    }

    /// Ask `node`, as conductor, to hand over: to whom, or `None` if it does not
    /// conduct or has no successor in reach.
    pub fn hand_over(&mut self, node: NodeId) -> Option<NodeId> {
        let now = self.world.now();
        let heir = self.nodes.get_mut(&node)?.node.hand_over(now);
        self.carry_out(node);
        self.node_of(&heir?)
    }

    /// Who conducts, as `node` has it.
    #[must_use]
    pub fn conductor_of(&self, node: NodeId) -> Option<NodeId> {
        self.node_of(&self.plan_of(node)?.conductor)
    }

    /// Ask `node`, as conductor, to wire the meeting afresh: whether it will.
    pub fn wire_afresh(&mut self, node: NodeId) -> bool {
        let now = self.world.now();
        let will = self
            .nodes
            .get_mut(&node)
            .is_some_and(|member| member.node.wire_afresh(now));
        self.carry_out(node);
        will
    }

    /// Ask `node`, as conductor, to put another link in the place of one: who gives up
    /// a link, to whom, and whom it is given one to, or `None` if it does not conduct
    /// or has no such change to make.
    pub fn rewire(&mut self, node: NodeId) -> Option<[NodeId; 3]> {
        let now = self.world.now();
        let moved = self.nodes.get_mut(&node)?.node.rewire(now);
        self.carry_out(node);
        let [who, from, to] = moved?;
        Some([
            self.node_of(&who)?,
            self.node_of(&from)?,
            self.node_of(&to)?,
        ])
    }

    /// Node `node` creates the meeting now and is its conductor. `false` if the node number
    /// was used before.
    pub fn create(&mut self, node: NodeId) -> bool {
        if !self.add(node) {
            return false;
        }
        let now = self.world.now();
        if let Some(member) = self.nodes.get_mut(&node) {
            member.node.create_meeting(now);
        }
        self.carry_out(node);
        true
    }

    /// Node `node` joins now by dialling `entry`. `false` if the node number was used before.
    pub fn join(&mut self, node: NodeId, entry: NodeId) -> bool {
        if !self.add(node) {
            return false;
        }
        let now = self.world.now();
        if let Some(member) = self.nodes.get_mut(&node) {
            member.node.join(vec![Self::id_of(entry)], now);
        }
        self.carry_out(node);
        true
    }

    /// From now on `a` and `b` cannot connect to each other. A link they already hold stays.
    pub fn block(&mut self, a: NodeId, b: NodeId) {
        self.blocked.insert(ordered(a, b));
    }

    /// From now on nothing passes between `a` and `b`: a link they hold carries
    /// nothing more, which each notices when it falls silent, and they cannot connect.
    pub fn cut(&mut self, a: NodeId, b: NodeId) {
        self.blocked.insert(ordered(a, b));
        for (end, other) in [(a, b), (b, a)] {
            if let Some(member) = self.nodes.get_mut(&end) {
                member.links.remove(&other);
            }
        }
    }

    /// `a` and `b` can connect again, whether [`Meeting::block`] or [`Meeting::cut`]
    /// kept them apart.
    pub fn mend(&mut self, a: NodeId, b: NodeId) {
        self.blocked.remove(&ordered(a, b));
    }

    /// Everyone in the roster of the plan `node` holds, in its order.
    #[must_use]
    pub fn roster_of(&self, node: NodeId) -> Vec<NodeId> {
        let Some(plan) = self.plan_of(node) else {
            return Vec::new();
        };
        let ids = plan
            .roster
            .iter()
            .map(|member| FakeVerifier.participant_id(&member.key));
        ids.filter_map(|id| self.node_of(&id)).collect()
    }

    /// Every session closed for a protocol error: when, by whom, and why.
    #[must_use]
    pub fn closed(&self) -> &[String] {
        &self.closed
    }

    /// Whatever a node asked for that its phase gives it no business asking: a dial
    /// by one that is not on its way into a meeting or in one. None, ever.
    #[must_use]
    pub fn faults(&self) -> &[String] {
        &self.faults
    }

    /// How often `node` has given up something asked of a neighbour and asked for it
    /// afresh: (control, audio, video).
    #[must_use]
    pub fn asked_afresh(&self, node: NodeId) -> (u64, u64, u64) {
        self.nodes.get(&node).map_or((0, 0, 0), |member| {
            let afresh = member.node.asked_afresh();
            (afresh.control, afresh.audio, afresh.video)
        })
    }

    /// Who `node` is looking for.
    #[must_use]
    pub fn sought_by(&self, node: NodeId) -> Vec<NodeId> {
        let Some(member) = self.nodes.get(&node) else {
            return Vec::new();
        };
        let sought = member.node.sought();
        sought.iter().filter_map(|id| self.node_of(id)).collect()
    }

    /// Node `node` vanishes now, without a word. Its neighbours notice when its links fall
    /// silent.
    pub fn crash(&mut self, node: NodeId) {
        self.nodes.remove(&node);
    }

    /// Node `node` leaves the meeting, as a client does that is told to: it says so,
    /// stays while the meeting is wired round it, and then closes its connections
    /// and is gone ([`Meeting::live`] no longer lists it).
    pub fn leave(&mut self, node: NodeId) {
        let now = self.world.now();
        if let Some(member) = self.nodes.get_mut(&node) {
            member.node.leave(now);
        }
        self.carry_out(node);
    }

    /// Whether `node` is leaving, and still here.
    #[must_use]
    pub fn leaving(&self, node: NodeId) -> bool {
        let member = self.nodes.get(&node);
        member.is_some_and(|member| member.node.phase() == Phase::Leaving)
    }

    /// Node `node`'s microphone produces frame `frame` at loudness `level`. `false` if the
    /// plan has not given its microphone an alias yet.
    pub fn speak(&mut self, node: NodeId, frame: u64, level: u8) -> bool {
        let now = self.world.now();
        let Some(member) = self.nodes.get_mut(&node) else {
            return false;
        };
        let mut datagram = Vec::new();
        let out = member
            .node
            .local_audio(frame, level, &[0x5a; 80], &mut datagram, now);
        let spoke = out.is_some();
        self.carry_audio(node, out, &datagram);
        self.carry_out(node);
        spoke
    }

    /// The alias the plan `node` follows gives `of`'s camera.
    #[must_use]
    pub fn camera_alias(&self, node: NodeId, of: NodeId) -> Option<u64> {
        self.plan_of(node)?
            .alias_of(&Self::camera().of(Self::id_of(of)), &FakeVerifier)
    }

    /// Node `node`'s client begins to watch `of`'s camera, or stops. `false` if the plan
    /// `node` follows does not list that camera.
    pub fn watch(&mut self, node: NodeId, of: NodeId, watch: bool) -> bool {
        let now = self.world.now();
        let Some(alias) = self.camera_alias(node, of) else {
            return false;
        };
        let Some(member) = self.nodes.get_mut(&node) else {
            return false;
        };
        if watch {
            member.node.watch(alias, now);
        } else {
            member.node.unwatch(alias, now);
        }
        self.carry_out(node);
        true
    }

    /// Node `node`'s camera makes these frames of `group`, beginning the group if it has
    /// not begun and, with `whole`, ending it. `false` if the plan has not given the
    /// camera an alias yet.
    pub fn film(&mut self, node: NodeId, group: u64, frames: &[&[u8]], whole: bool) -> bool {
        let now = self.world.now();
        let Some(alias) = self.camera_alias(node, node) else {
            return false;
        };
        let Some(member) = self.nodes.get_mut(&node) else {
            return false;
        };
        let mut bytes = Vec::new();
        let mut start = !member.video.writers.contains_key(&group);
        let writer = member
            .video
            .writers
            .entry(group)
            .or_insert_with(|| GroupWriter::begin(alias, group, &mut bytes));
        for (i, frame) in frames.iter().enumerate() {
            writer.object(frame, &mut bytes);
            let fin = whole && i.saturating_add(1) == frames.len();
            member
                .node
                .local_video(alias, group, start, &bytes, fin, now);
            start = false;
            bytes.clear();
        }
        if whole {
            member.video.writers.remove(&group);
        }
        self.carry_out(node);
        true
    }

    /// Whether `node` has been told that somebody watches its camera.
    #[must_use]
    pub fn filming(&self, node: NodeId) -> bool {
        self.nodes
            .get(&node)
            .is_some_and(|member| member.video.filming)
    }

    /// How many key frames have been asked of `node`'s camera, beyond the one every
    /// beginning begins with.
    #[must_use]
    pub fn key_frames_asked(&self, node: NodeId) -> u64 {
        self.nodes.get(&node).map_or(0, |member| member.video.keys)
    }

    /// The frames of video `node`'s client was given, in order: (alias, group, frame).
    #[must_use]
    pub fn seen_by(&self, node: NodeId) -> &[(u64, u64, Vec<u8>)] {
        self.nodes
            .get(&node)
            .map(|member| member.video.seen.as_slice())
            .unwrap_or_default()
    }

    /// Run until the clock reads `until`.
    pub fn run_until(&mut self, until: Timestamp) {
        while self.world.next_at().is_some_and(|at| at <= until) {
            if let Some((node, event)) = self.world.step() {
                self.handle(node, event);
            }
        }
        self.world.advance_to(until);
    }

    /// Run for `span` more.
    pub fn run_for(&mut self, span: Duration) {
        self.run_until(self.world.now().saturating_add(span));
    }

    // --- What the tests look at ---

    /// The nodes that are running, in order.
    #[must_use]
    pub fn live(&self) -> Vec<NodeId> {
        self.nodes.keys().copied().collect()
    }

    #[must_use]
    pub fn plan_of(&self, node: NodeId) -> Option<&Plan> {
        self.nodes.get(&node)?.node.plan()
    }

    /// The nodes `node` holds a connection to, in order.
    #[must_use]
    pub fn links_of(&self, node: NodeId) -> Vec<NodeId> {
        self.nodes
            .get(&node)
            .map(|member| member.links.keys().copied().collect())
            .unwrap_or_default()
    }

    /// The audio frames `node`'s client was given to play, in order: (alias, frame).
    #[must_use]
    pub fn heard_by(&self, node: NodeId) -> &[(u64, u64)] {
        self.nodes
            .get(&node)
            .map(|member| member.heard.as_slice())
            .unwrap_or_default()
    }

    /// The alias the plan `node` follows gives `speaker`'s microphone.
    #[must_use]
    pub fn microphone_alias(&self, node: NodeId, speaker: NodeId) -> Option<u64> {
        self.plan_of(node)?
            .alias_of(&Self::microphone().of(Self::id_of(speaker)), &FakeVerifier)
    }

    /// The node with this participant id, if it ever joined.
    #[must_use]
    pub fn node_of(&self, id: &ParticipantId) -> Option<NodeId> {
        self.by_id.get(id).copied()
    }

    /// Whether the meeting has settled: every running node follows the same plan, whose
    /// roster is exactly the running nodes; the connections held are exactly the plan's
    /// peerings; and the links that carry sound reach everyone.
    ///
    /// # Errors
    ///
    /// When the meeting has not settled. The message says what is not so.
    pub fn settled(&self) -> Result<&Plan, String> {
        let mut plans = self.nodes.iter().map(|(node, member)| {
            member
                .node
                .plan()
                .ok_or_else(|| format!("node {node} has no plan"))
        });
        let plan = plans.next().ok_or("nobody is running")??;
        for other in plans {
            let other = other?;
            if other != plan {
                return Err(format!(
                    "plans differ: {:?} and {:?}",
                    plan.stamp, other.stamp
                ));
            }
        }
        let node_of = |id: &ParticipantId| {
            self.node_of(id)
                .filter(|node| self.nodes.contains_key(node))
                .ok_or_else(|| format!("the plan names {id:?}, which is not running"))
        };
        let mut roster = BTreeSet::new();
        for member in &plan.roster {
            roster.insert(node_of(&FakeVerifier.participant_id(&member.key))?);
        }
        let live: BTreeSet<NodeId> = self.nodes.keys().copied().collect();
        if roster != live {
            return Err(format!("roster is {roster:?} but {live:?} are running"));
        }

        let mut planned: BTreeMap<NodeId, BTreeSet<NodeId>> = BTreeMap::new();
        for edge in &plan.peerings {
            let (a, b) = (node_of(&edge.0)?, node_of(&edge.1)?);
            planned.entry(a).or_default().insert(b);
            planned.entry(b).or_default().insert(a);
        }
        for (node, member) in &self.nodes {
            let want = planned.remove(node).unwrap_or_default();
            let have: BTreeSet<NodeId> = member.links.keys().copied().collect();
            if have != want {
                return Err(format!(
                    "node {node} holds links {have:?}, the plan says {want:?}"
                ));
            }
            // What the simulator connected and what the node believes must agree.
            let believed: BTreeSet<NodeId> = member
                .node
                .links()
                .filter_map(|id| self.node_of(id))
                .collect();
            if believed != have {
                return Err(format!(
                    "node {node} believes it holds {believed:?}, but holds {have:?}"
                ));
            }
        }

        let mut neighbours: BTreeMap<NodeId, Vec<NodeId>> = BTreeMap::new();
        for edge in &plan.audio_overlay {
            let (a, b) = (node_of(&edge.0)?, node_of(&edge.1)?);
            neighbours.entry(a).or_default().push(b);
            neighbours.entry(b).or_default().push(a);
        }
        let mut reached = BTreeSet::new();
        let mut todo: Vec<NodeId> = live.first().copied().into_iter().collect();
        while let Some(node) = todo.pop() {
            if reached.insert(node) {
                todo.extend(neighbours.get(&node).into_iter().flatten());
            }
        }
        if reached != live {
            return Err(format!("the audio overlay reaches only {reached:?}"));
        }
        Ok(plan)
    }

    // --- The network ---

    fn handle(&mut self, at_node: NodeId, event: Event) {
        let now = self.world.now();
        let rtt = self.link_delay.saturating_mul(2);
        let Some(member) = self.nodes.get_mut(&at_node) else {
            return; // it crashed while this was on its way
        };
        // Is this from the connection the node holds to that peer now?
        let current = |member: &Member, peer: NodeId, connection: u64| {
            member.links.get(&peer) == Some(&connection)
        };
        match event {
            Event::Wake => {
                member.wake_at = None;
                member.node.poll(now);
            }
            Event::LinkUp {
                peer,
                connection,
                dialled,
            } => {
                // If both ends dialled at once, the first connection stands.
                if let std::collections::btree_map::Entry::Vacant(link) = member.links.entry(peer) {
                    link.insert(connection);
                    // A node that has not yet noticed the last connection to this peer
                    // fall silent (it was cut) is told it is gone: a new connection
                    // from the same peer takes the old one's place.
                    let id = Self::id_of(peer);
                    if member.node.links().any(|linked| *linked == id) {
                        member.node.link_down(&id, now);
                    }
                    if dialled {
                        self.stats.links_made = self.stats.links_made.saturating_add(1);
                    }
                    let role = if dialled { Role::Client } else { Role::Server };
                    member.node.link_up(Self::id_of(peer), role, rtt, None, now);
                } else {
                    // This end has a connection to the peer already and closes the
                    // second, as a node does: the other end, which may have taken it
                    // (it had just hung the first up), is told it is gone. Left alone,
                    // each end would hold a connection the other does not, and hear
                    // nothing over it until it was given up for dead.
                    let delay = self.link_delay;
                    let event = Event::LinkDown {
                        peer: at_node,
                        connection,
                    };
                    self.world.schedule(delay, peer, event);
                }
            }
            Event::LinkDown { peer, connection } => {
                if current(member, peer, connection) {
                    member.links.remove(&peer);
                    member.node.link_down(&Self::id_of(peer), now);
                }
            }
            Event::DialFailed { peer } => {
                self.stats.dials_failed = self.stats.dials_failed.saturating_add(1);
                member.node.dial_failed(&Self::id_of(peer), now);
            }
            Event::Data {
                from,
                connection,
                stream,
                unidirectional,
                bytes,
                fin,
            } => {
                if current(member, from, connection) {
                    let kind = if unidirectional {
                        StreamKind::Uni
                    } else {
                        StreamKind::Bidi
                    };
                    member
                        .node
                        .on_data(&Self::id_of(from), stream, kind, &bytes, fin, now);
                }
            }
            Event::Reset {
                from,
                connection,
                stream,
            } => {
                if current(member, from, connection) {
                    member.node.on_reset(&Self::id_of(from), stream, now);
                }
            }
            Event::Datagram {
                from,
                connection,
                bytes,
            } => {
                if current(member, from, connection) {
                    let out = member.node.on_datagram(&Self::id_of(from), &bytes, now);
                    self.carry_audio(at_node, out, &bytes);
                }
            }
        }
        self.carry_out(at_node);
    }

    /// A delay for something sent now.
    fn delay(&mut self) -> Duration {
        let jitter = u64::try_from(self.link_jitter.as_micros()).unwrap_or(u64::MAX);
        self.link_delay
            .saturating_add(Duration::from_micros(self.jitter.below(jitter)))
    }

    /// Do what a node said to do with an audio datagram.
    fn carry_audio(&mut self, at_node: NodeId, out: Option<AudioOut<ParticipantId>>, bytes: &[u8]) {
        let Some(out) = out else {
            return;
        };
        if out.for_client
            && let Some(member) = self.nodes.get_mut(&at_node)
        {
            member.heard.push((out.alias, out.group));
        }
        for peer in out.forward_to {
            self.send_datagram(at_node, &peer, bytes.to_vec());
        }
    }

    fn send_datagram(&mut self, from: NodeId, to: &ParticipantId, bytes: Vec<u8>) {
        let Some(to) = self.node_of(to) else {
            return;
        };
        let Some(connection) = self
            .nodes
            .get(&from)
            .and_then(|m| m.links.get(&to))
            .copied()
        else {
            return;
        };
        if bytes.len() == FILLER_BYTES {
            self.stats.fillers_sent = self.stats.fillers_sent.saturating_add(1);
        } else {
            self.stats.audio_sent = self.stats.audio_sent.saturating_add(1);
        }
        let delay = self.delay();
        self.world.schedule(
            delay,
            to,
            Event::Datagram {
                from,
                connection,
                bytes,
            },
        );
    }

    /// Start connecting `node` to `peer`.
    fn dial(&mut self, node: NodeId, peer: NodeId) {
        let reachable =
            self.nodes.contains_key(&peer) && !self.blocked.contains(&ordered(node, peer));
        if !reachable {
            self.world
                .schedule(self.dial_timeout, node, Event::DialFailed { peer });
            return;
        }
        self.connections = self.connections.saturating_add(1);
        let connection = self.connections;
        for (end, other, dialled) in [(node, peer, true), (peer, node, false)] {
            self.world.schedule(
                self.dial_time,
                end,
                Event::LinkUp {
                    peer: other,
                    connection,
                    dialled,
                },
            );
        }
    }

    /// Carry out everything `node` has asked for, and book its next wake.
    fn carry_out(&mut self, node: NodeId) {
        let now = self.world.now();
        loop {
            let Some(member) = self.nodes.get_mut(&node) else {
                return;
            };
            let Some(output) = member.node.poll_output() else {
                break;
            };
            if matches!(output, Output::Dial { .. })
                && !matches!(member.node.phase(), Phase::Joining | Phase::In)
            {
                let phase = member.node.phase();
                self.faults.push(format!("{node} dials while {phase:?}"));
            }
            match output {
                Output::Dial { peer } => match self.by_id.get(&peer).copied() {
                    Some(peer) => self.dial(node, peer),
                    // A node the simulator has never heard of cannot be reached.
                    None => member.node.dial_failed(&peer, now),
                },
                Output::Hangup { peer } => {
                    let Some(peer) = self.by_id.get(&peer).copied() else {
                        continue;
                    };
                    if let Some(connection) = member.links.remove(&peer) {
                        let delay = self.link_delay;
                        let event = Event::LinkDown {
                            peer: node,
                            connection,
                        };
                        self.world.schedule(delay, peer, event);
                    }
                }
                Output::Datagram { peer, bytes } => self.send_datagram(node, &peer, bytes),
                Output::Stream { peer, action } => {
                    let Some(peer) = self.by_id.get(&peer).copied() else {
                        continue;
                    };
                    let Some(connection) = member.links.get(&peer).copied() else {
                        continue;
                    };
                    self.carry_stream(node, peer, connection, action);
                }
                video => member.video.carry_out(video),
            }
        }

        let Some(member) = self.nodes.get_mut(&node) else {
            return;
        };
        // A node that has left has hung up every link itself, and is gone.
        if member.node.phase() == Phase::Left {
            self.nodes.remove(&node);
            return;
        }
        let counted = member.node.counters();
        let before = core::mem::replace(&mut member.counted, counted);
        let add = |total: &mut u64, now: u64, before: u64| {
            *total = total.saturating_add(now.saturating_sub(before));
        };
        add(
            &mut self.stats.reports_published,
            counted.reports_published,
            before.reports_published,
        );
        add(
            &mut self.stats.plans_issued,
            counted.plans_issued,
            before.plans_issued,
        );
        add(
            &mut self.stats.objects_dropped,
            counted.control_refused,
            before.control_refused,
        );
        if counted.plans_issued != before.plans_issued {
            self.world.note(counted.plans_issued);
        }

        // Never book a wake for the present moment: that would spin without the clock moving.
        let Some(wake) = member.node.next_wake(now) else {
            return;
        };
        let wake = wake.max(now.saturating_add(Duration::from_millis(1)));
        if member.wake_at.is_none_or(|booked| wake < booked) {
            member.wake_at = Some(wake);
            self.world
                .schedule(wake.saturating_since(now), node, Event::Wake);
        }
    }

    /// Carry out one thing a node's khef wants done to a connection.
    fn carry_stream(&mut self, node: NodeId, peer: NodeId, connection: u64, action: Action) {
        let now = self.world.now();
        match action {
            Action::Open { stream, kind } => {
                if let (StreamId::Ours(n), Some(member)) = (stream, self.nodes.get_mut(&node)) {
                    // The first unidirectional stream of a connection is the control stream;
                    // each one after it carries one control object.
                    if kind == StreamKind::Uni && !member.control_streams.insert(connection) {
                        self.stats.objects_sent = self.stats.objects_sent.saturating_add(1);
                    }
                    member.kinds.insert((connection, n), kind);
                }
            }
            Action::Send { stream, bytes, fin } => {
                let unidirectional = match (stream, self.nodes.get_mut(&node)) {
                    (StreamId::Ours(n), Some(member)) => {
                        let kind = member.kinds.get(&(connection, n)).copied();
                        // A finished stream needs no more remembering.
                        if fin {
                            member.kinds.remove(&(connection, n));
                        }
                        kind == Some(StreamKind::Uni)
                    }
                    // A stream the peer opened that we can write on is bidirectional.
                    _ => false,
                };
                self.stats.bytes_sent = self.stats.bytes_sent.saturating_add(bytes.len() as u64);
                // Bytes on one stream arrive in the order they were sent.
                let key = (node, connection, stream);
                let earliest = self.stream_clock.get(&key).copied().unwrap_or(now);
                let arrival = now.saturating_add(self.delay()).max(earliest);
                if fin {
                    self.stream_clock.remove(&key);
                } else {
                    self.stream_clock.insert(key, arrival);
                }
                self.world.schedule(
                    arrival.saturating_since(now),
                    peer,
                    Event::Data {
                        from: node,
                        connection,
                        stream: flipped(stream),
                        unidirectional,
                        bytes,
                        fin,
                    },
                );
            }
            Action::Reset { stream } => {
                // After whatever was sent on the stream before it. (A transport may
                // bring the reset first, and then throws those bytes away: it never
                // hands over bytes of a stream after its reset, which a request then
                // taken for a new one would be.)
                let key = (node, connection, stream);
                let earliest = self.stream_clock.remove(&key).unwrap_or(now);
                let arrival = now.saturating_add(self.delay()).max(earliest);
                let delay = arrival.saturating_since(now);
                self.world.schedule(
                    delay,
                    peer,
                    Event::Reset {
                        from: node,
                        connection,
                        stream: flipped(stream),
                    },
                );
            }
            // A session that closes itself has met a protocol error. The connection goes
            // down at both ends; the tests check that this never happens.
            Action::Close { code, reason } => {
                self.stats.sessions_closed = self.stats.sessions_closed.saturating_add(1);
                let at = self.world.now().as_micros() / 1000;
                self.closed.push(format!(
                    "{at} ms: {node} closed its session with {peer}: {code:?}, {reason}"
                ));
                for (end, other) in [(node, peer), (peer, node)] {
                    self.world.schedule(
                        Duration::ZERO,
                        end,
                        Event::LinkDown {
                            peer: other,
                            connection,
                        },
                    );
                }
            }
        }
    }
}
