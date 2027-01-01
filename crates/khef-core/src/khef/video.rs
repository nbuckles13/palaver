//! Video through the khef: one track at a time, asked for by name, hop by hop.
//!
//! Sound goes to everyone and the loudest are chosen on the way. Video goes only where
//! someone watches it. A khef that wants a track (for its own client, or for a neighbour
//! that asked) asks the neighbour the plan names as the way to it, and that neighbour
//! does the same, until the asking reaches the node whose camera it is. The pictures
//! then come back down the same line, each group on a stream of its own, and every khef
//! passes an object's bytes on as they arrive, looking only at where each object begins.
//!
//! **When the way to a track changes** under someone watching it, nothing is lost and no
//! key frame is made. The khef asks the new neighbour for the track from its next
//! object, and goes on taking it from the old one. The new neighbour begins a stream
//! part way through the group under way, at the next object to begin. When the group
//! stands between two objects and the new way has the next, it is taken from the new
//! way from there on, and the old way is let go. What the new way brings ahead of the
//! old is held until the old has reached it; what it brings behind is dropped.
//!
//! **The middle of a group** is of use only to whoever has what came before: a
//! neighbour that asked for the track from where it is. One that asked for a group to
//! begin (it has none of the track), and this node's own client, are given nothing
//! until a group begins.
//!
//! Nothing is sent, or even made, that nobody watches: the node with the camera is told
//! when the first watcher arrives and when the last has gone.
//!
//! **Key frames** are asked for as the draft has it (`NEW_GROUP_REQUEST`, section
//! 10.2.19): a request names the group it must be answered by, which is the largest
//! group the asker knows of plus one. A khef that has already seen that group, or has
//! already asked for it, has nothing to pass on, so any number of requests for the same
//! key frame become one, and nobody waits on a clock. How often key frames may be made
//! is the encoder's business alone.

use super::parts::{Part, Parts};
use super::{Khef, Link, Output};
use crate::session::{NO_ROOM, NOT_SUPPORTED, WOULD_LOOP};
use crate::{Event, StreamId};
use palaver_moq_wire::{
    FullTrackName, ObjectPrefix, PrefixBody, Reader, SubgroupHeader, SubgroupWriter,
};
use palaver_proto::{ParticipantId, Room, Timestamp};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

/// How the khef paces what it asks of others for video.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoConfig {
    /// How long after a neighbour refuses or ends a track before it is asked again. (It
    /// may only not have had the plan yet.)
    pub retry_after: Duration,
    /// When a neighbour is told to ask again that asked for a track this khef is
    /// still being sent by that neighbour, while the way to it changes: soon.
    pub not_yet: Duration,
    /// How long a neighbour that was asked for a track is given to begin a group of
    /// it before it is asked afresh; twice as long each time after, up to
    /// `patience_most`. Whatever went astray between here and the camera (a request
    /// forgotten, a key frame not asked for) is put right by asking again; a camera
    /// that has nothing to send costs little to go on asking.
    pub patience: Duration,
    pub patience_most: Duration,
}

impl Default for VideoConfig {
    fn default() -> Self {
        Self {
            retry_after: Duration::from_millis(500),
            not_yet: Duration::from_millis(100),
            patience: Duration::from_secs(3),
            patience_most: Duration::from_secs(30),
        }
    }
}

/// Where a video track comes from, as this khef sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VideoFrom<N> {
    /// This node's own camera or screen.
    Here,
    /// The neighbour on the way to the node that makes it.
    Link(N),
}

/// One video track of the meeting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoRoute<N> {
    pub name: FullTrackName,
    pub from: VideoFrom<N>,
}

/// What the plan says about video, as far as this khef is concerned: every video track
/// by the alias the plan gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoPlan<N> {
    pub tracks: BTreeMap<u64, VideoRoute<N>>,
}

impl<N> Default for VideoPlan<N> {
    fn default() -> Self {
        Self {
            tracks: BTreeMap::new(),
        }
    }
}

/// How one video track stands at a khef: where it comes from and who is sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoWay<N> {
    pub alias: u64,
    /// This node's own camera or screen.
    pub own: bool,
    /// The node's own client watches it.
    pub client: bool,
    /// The neighbour it is asked of; and the one it still comes from besides, while
    /// the way to it changes.
    pub from: Option<N>,
    pub leaving: Option<N>,
    /// The neighbours that asked for it here.
    pub to: Vec<N>,
    /// Every khef it has passed through, from the one whose camera it is to this
    /// one: `None` while the neighbour it is taken from has not said.
    pub way: Option<Vec<ParticipantId>>,
}

/// What a group being passed on is a copy of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Origin {
    /// A stream of the neighbour the track comes from.
    Stream(StreamId),
    /// A stream of the neighbour it came from before the way to it changed.
    Leaving(StreamId),
    /// A group of this node's own, by its number.
    Local(u64),
}

/// The most bytes held of a way that is ahead of the one a group is being taken from.
const MAX_HELD_BYTES: usize = 1024 * 1024;

/// A neighbour's stream of a group being passed on to it.
struct Down<N> {
    peer: N,
    stream: StreamId,
    /// Writes each object's beginning as this stream needs it: a stream that began
    /// part way through the group writes its first object's number differently.
    writer: SubgroupWriter,
    /// What is to go on the stream next.
    out: Vec<u8>,
}

impl<N> Down<N> {
    fn begin(peer: N, stream: StreamId, header: &SubgroupHeader) -> Self {
        let mut out = Vec::new();
        header.encode(&mut out);
        Self {
            peer,
            stream,
            writer: SubgroupWriter::new(header),
            out,
        }
    }
}

/// The node's own client's copy of a group being passed on.
struct Client {
    writer: SubgroupWriter,
    out: Vec<u8>,
    /// Whether the client has been given the beginning.
    started: bool,
}

/// One stream a group comes by.
#[derive(Default)]
struct Feed {
    parts: Parts,
    /// While the group is taken from another stream: what this one has brought that
    /// is still to come by that one.
    held: VecDeque<Part>,
    held_bytes: usize,
    /// The first object this stream brought, and the latest.
    first: Option<u64>,
    latest: Option<u64>,
    /// Whether the object this stream is part way through is being held.
    keeping: bool,
    /// The group was taken up from this stream while it was part way through an
    /// object that had come already: the rest of that object is let by.
    skip: bool,
    /// The stream has ended cleanly.
    fin: bool,
}

/// A group part way through: where it comes from and where it is going.
struct Open<N> {
    header: SubgroupHeader,
    to: Vec<Down<N>>,
    /// Neighbours that asked for the track while the group was part way, and take it
    /// up at its next object.
    joining: Vec<N>,
    client: Option<Client>,
    /// The stream the group is being taken from. `None` while a new way has brought
    /// the middle of a group whose beginning is still to come by the old way.
    feeder: Option<Origin>,
    feeds: BTreeMap<Origin, Feed>,
    /// The last object begun to be passed on, and whether all of it has been.
    last: Option<u64>,
    whole: bool,
}

impl<N: Ord + Clone> Open<N> {
    const fn new(header: SubgroupHeader) -> Self {
        Self {
            header,
            to: Vec::new(),
            joining: Vec::new(),
            client: None,
            feeder: None,
            feeds: BTreeMap::new(),
            last: None,
            whole: true,
        }
    }

    /// Pass one part on to everyone the group is going to.
    fn emit(&mut self, alias: u64, part: &Part, links: &mut BTreeMap<N, Link>) {
        match part {
            Part::Begin {
                object,
                properties,
                body,
            } => {
                // Whoever was waiting for an object to begin takes the group up here.
                let header = SubgroupHeader {
                    first_object: false,
                    ..self.header
                };
                for peer in core::mem::take(&mut self.joining) {
                    let stream = links
                        .get_mut(&peer)
                        .and_then(|link| link.session.open_group(alias));
                    if let Some(stream) = stream {
                        self.to.push(Down::begin(peer, stream, &header));
                    }
                }
                let prefix = ObjectPrefix {
                    object: *object,
                    properties,
                    body: *body,
                };
                for down in &mut self.to {
                    let _ = down.writer.write_read_prefix(&prefix, &mut down.out);
                }
                if let Some(client) = &mut self.client {
                    let _ = client.writer.write_read_prefix(&prefix, &mut client.out);
                }
                self.last = Some(*object);
                self.whole = !matches!(body, PrefixBody::Payload { .. });
            }
            Part::Bytes { bytes, last } => {
                for down in &mut self.to {
                    down.out.extend_from_slice(bytes);
                }
                if let Some(client) = &mut self.client {
                    client.out.extend_from_slice(bytes);
                }
                self.whole |= *last;
            }
        }
    }

    /// Keep what a stream the group is not being taken from has brought, as far as it
    /// is still to come by the one it is taken from. Returns how many bytes were not
    /// kept.
    fn hold(&mut self, origin: Origin, parts: Vec<Part>) -> usize {
        let last = self.last;
        let Some(feed) = self.feeds.get_mut(&origin) else {
            return parts.iter().map(Part::len).sum();
        };
        let mut unused = 0usize;
        for part in parts {
            if let Part::Begin { object, .. } = &part {
                feed.first.get_or_insert(*object);
                feed.latest = Some(*object);
                feed.keeping = last.is_none_or(|last| *object > last);
            }
            if feed.keeping {
                feed.held_bytes = feed.held_bytes.saturating_add(part.len());
                feed.held.push_back(part);
            } else {
                unused = unused.saturating_add(part.len());
            }
        }
        if feed.held_bytes > MAX_HELD_BYTES {
            // Too far ahead to keep. It begins again from whatever it brings next.
            unused = unused.saturating_add(feed.held_bytes);
            feed.held.clear();
            (feed.held_bytes, feed.first, feed.keeping) = (0, None, false);
            feed.latest = None;
        }
        unused
    }

    /// Let go of what is held of objects that have since come by the stream the group
    /// is taken from. Returns how many bytes that was.
    fn forget(&mut self) -> usize {
        let Some(last) = self.last else {
            return 0;
        };
        let mut unused = 0usize;
        for (origin, feed) in &mut self.feeds {
            if Some(*origin) == self.feeder {
                continue;
            }
            let mut ended = true;
            while let Some(Part::Begin { object, body, .. }) = feed.held.front()
                && *object <= last
            {
                ended = !matches!(body, PrefixBody::Payload { .. });
                unused = unused.saturating_add(feed.held.pop_front().map_or(0, |p| p.len()));
                while let Some(Part::Bytes { last, .. }) = feed.held.front() {
                    ended = *last;
                    unused = unused.saturating_add(feed.held.pop_front().map_or(0, |p| p.len()));
                }
            }
            // An object let go of part way: the rest of it is not kept either.
            if !ended {
                feed.keeping = false;
            }
            feed.held_bytes = feed.held.iter().map(Part::len).sum();
        }
        unused
    }

    /// The stream to take the group from instead, if now is the moment: the group
    /// stands between two objects, the stream it is taken from is the old way's (or is
    /// gone), and a stream of the new way's began no later than the object that comes
    /// next and has come as far as the last. (One that is still behind would hold the
    /// group back; if the old way is gone, behind is better than nothing.)
    fn ready(&self) -> Option<Origin> {
        let feeder = self.feeder?;
        let gone = !self.feeds.contains_key(&feeder);
        if !self.whole || !(gone || matches!(feeder, Origin::Leaving(_))) {
            return None;
        }
        let next = self.last.map_or(0, |last| last.saturating_add(1));
        self.feeds
            .iter()
            .find(|(origin, feed)| {
                **origin != feeder
                    && matches!(origin, Origin::Stream(_))
                    && feed.first.is_some_and(|first| first <= next)
                    && (gone || feed.latest >= self.last)
            })
            .map(|(origin, _)| *origin)
    }

    /// Take the group from `to` from here on: what was held of it, and has not come
    /// since by the stream it was taken from, goes on at once. Returns how many bytes
    /// held were let go.
    fn switch(&mut self, alias: u64, to: Origin, links: &mut BTreeMap<N, Link>) -> usize {
        let unused = self.forget();
        if let Some(old) = self.feeder.replace(to) {
            self.feeds.remove(&old);
        }
        let held = self.feeds.get_mut(&to).map(|feed| {
            feed.held_bytes = 0;
            feed.skip = !feed.keeping;
            core::mem::take(&mut feed.held)
        });
        for part in held.into_iter().flatten() {
            self.emit(alias, &part, links);
        }
        unused
    }

    /// The next bytes of one of the streams the group comes by: passed on if it is the
    /// one the group is taken from, held otherwise. Returns how many bytes were of no
    /// use, and whether the stream is still a group's.
    fn take(
        &mut self,
        alias: u64,
        origin: Origin,
        bytes: &[u8],
        fin: bool,
        links: &mut BTreeMap<N, Link>,
    ) -> (usize, bool) {
        let mut parts = Vec::new();
        let mut sound = true;
        if let Some(feed) = self.feeds.get_mut(&origin) {
            sound = feed.parts.feed(bytes, &mut parts);
            feed.fin |= fin;
        }
        if self.feeder != Some(origin) {
            return (self.hold(origin, parts), sound);
        }
        let mut unused = 0usize;
        let mut skip = self.feeds.get(&origin).is_some_and(|feed| feed.skip);
        let mut parts = parts.into_iter();
        for part in parts.by_ref() {
            if let Part::Begin { object, .. } = &part {
                // Between two objects is where another stream can take over.
                if let Some(to) = self.ready() {
                    unused = unused.saturating_add(self.switch(alias, to, links));
                    unused = unused.saturating_add(part.len());
                    break;
                }
                // An object that came already, by the stream this one took over from.
                skip = self.last.is_some_and(|last| *object <= last);
            }
            if skip {
                unused = unused.saturating_add(part.len());
            } else {
                self.emit(alias, &part, links);
            }
        }
        unused = unused.saturating_add(parts.map(|part| part.len()).sum());
        if let Some(feed) = self.feeds.get_mut(&origin) {
            feed.skip = skip;
        }
        (unused, sound)
    }

    /// Let go of what is held twice, and take the group from the new way if now is
    /// the moment. Returns how many bytes held were let go.
    fn tidy(&mut self, alias: u64, links: &mut BTreeMap<N, Link>) -> usize {
        let mut unused = self.forget();
        if let Some(to) = self.ready() {
            unused = unused.saturating_add(self.switch(alias, to, links));
        }
        unused
    }

    /// Send what is waiting to go, and end the streams if `fin`. Returns the
    /// neighbours something was sent to, and the most bytes any of them was sent.
    fn flush(
        &mut self,
        (alias, group): (u64, u64),
        fin: bool,
        links: &mut BTreeMap<N, Link>,
        outputs: &mut VecDeque<Output<N>>,
    ) -> (Vec<N>, usize) {
        let mut sent = Vec::new();
        let mut most = 0;
        for down in &mut self.to {
            if down.out.is_empty() && !fin {
                continue;
            }
            if let Some(link) = links.get_mut(&down.peer) {
                let bytes = core::mem::take(&mut down.out);
                let own = matches!(self.feeder, Some(Origin::Local(_)));
                link.sent.video(own, bytes.len());
                most = most.max(bytes.len());
                link.session.pass(down.stream, bytes, fin);
                sent.push(down.peer.clone());
            }
        }
        if let Some(client) = &mut self.client
            && (!client.out.is_empty() || fin)
        {
            outputs.push_back(Output::Video {
                alias,
                group,
                start: !client.started,
                bytes: core::mem::take(&mut client.out),
                fin,
            });
            client.started = true;
        }
        (sent, most)
    }

    /// Call the old way's streams the new way's, or the other way about.
    fn rename(&mut self, to_leaving: bool) {
        let named = |origin: Origin| match (origin, to_leaving) {
            (Origin::Stream(stream), true) => Origin::Leaving(stream),
            (Origin::Leaving(stream), false) => Origin::Stream(stream),
            (other, _) => other,
        };
        self.feeder = self.feeder.map(named);
        let feeds = core::mem::take(&mut self.feeds);
        self.feeds = feeds
            .into_iter()
            .map(|(origin, feed)| (named(origin), feed))
            .collect();
    }
}

/// A video track somebody wants from this khef.
pub(super) struct Watched<N> {
    /// The node's own client watches it.
    client: bool,
    /// The neighbours that asked for it, each with its request.
    links: BTreeMap<N, StreamId>,
    /// Those of them that asked for a group to begin for them: they have none of the
    /// track, and are sent nothing until a group begins.
    fresh: BTreeSet<N>,
    /// Our own request to the neighbour it comes from.
    upstream: Option<(N, StreamId)>,
    /// Our request to the neighbour it came from before the way changed, kept until
    /// the new way delivers; and whether it has: then the old is let go as soon as the
    /// groups it has part way are done.
    leaving: Option<(N, StreamId)>,
    proven: bool,
    /// For a track of this node's own: the client has been told to make it.
    producing: bool,
    /// The groups part way through, by their numbers.
    open: BTreeMap<u64, Open<N>>,
    /// The largest group of the track seen to begin.
    largest: Option<u64>,
    /// The group we have asked for and not yet seen: a request for that group or an
    /// earlier one has nothing to add.
    outstanding: Option<u64>,
    /// When to ask the neighbour again, after it said no.
    retry: Option<Timestamp>,
    /// What the neighbour asked is waited for: `None` once it has begun a group.
    overdue: Option<Overdue>,
}

/// The wait for a neighbour that was asked to begin a group.
#[derive(Debug, Clone, Copy)]
struct Overdue {
    /// When it will have had long enough.
    at: Timestamp,
    /// How long it is given from being asked afresh.
    given: Duration,
    /// It has had that long once already, and was asked again on the request that
    /// stands: next the request is given up and made again.
    reminded: bool,
}

impl<N> Default for Watched<N> {
    fn default() -> Self {
        Self {
            client: false,
            links: BTreeMap::new(),
            fresh: BTreeSet::new(),
            upstream: None,
            leaving: None,
            proven: false,
            producing: false,
            open: BTreeMap::new(),
            largest: None,
            outstanding: None,
            retry: None,
            overdue: None,
        }
    }
}

impl<N: PartialEq> Watched<N> {
    /// What a stream of `peer`'s is a copy of, if the track comes from `peer` or did.
    fn origin(&self, peer: &N, stream: StreamId) -> Option<Origin> {
        let from = |way: &Option<(N, StreamId)>| way.as_ref().is_some_and(|(up, _)| up == peer);
        if from(&self.upstream) {
            Some(Origin::Stream(stream))
        } else if from(&self.leaving) {
            Some(Origin::Leaving(stream))
        } else {
            None
        }
    }
}

impl<N: Ord> Watched<N> {
    /// Whether `peer` asked for the track here.
    pub(super) fn sent_to(&self, peer: &N) -> bool {
        self.links.contains_key(peer)
    }

    /// The neighbour the track is asked of, and the one it still comes from while
    /// the way to it changes.
    pub(super) fn taken_from(&self) -> (Option<&N>, Option<&N>) {
        let is = self.upstream.as_ref().map(|(peer, _)| peer);
        (is, self.leaving.as_ref().map(|(peer, _)| peer))
    }
}

impl<N> Watched<N> {
    /// The group that would be new to someone who has none of those begun so far: what a
    /// request for a key frame names. Zero if no group has been seen.
    fn next_group(&self) -> u64 {
        self.largest.map_or(0, |largest| largest.saturating_add(1))
    }
}

impl<N: Ord + Clone> Khef<N> {
    /// The plan changed what this khef does with video. What is being watched goes on
    /// being watched, by the new way if the way changed.
    pub fn set_video_plan(&mut self, plan: VideoPlan<N>, now: Timestamp) {
        let old = core::mem::replace(&mut self.video, plan);
        let watched: Vec<u64> = self.watching.keys().copied().collect();
        for alias in watched {
            let (was, is) = (old.tracks.get(&alias), self.video.tracks.get(&alias));
            if was != is {
                let same_track = matches!((was, is), (Some(a), Some(b)) if a.name == b.name);
                // The same track by another neighbour: the old way is kept until the
                // new one delivers.
                let moved = same_track
                    && matches!(
                        (was.map(|route| &route.from), is.map(|route| &route.from)),
                        (Some(VideoFrom::Link(_)), Some(VideoFrom::Link(_)))
                    );
                if moved {
                    self.turn(alias, now);
                } else {
                    self.cut(alias, now);
                    if !same_track {
                        self.end(alias, now);
                    }
                }
            }
            // Only what has none of the track on its way needs a group to begin.
            self.feed(alias, false, now);
        }
        self.tell(now);
    }

    /// Every video track this khef has to do with: its own that someone takes, those
    /// its client watches, and those it passes on. In order of alias.
    #[must_use]
    pub fn video_ways(&self) -> Vec<VideoWay<N>> {
        let ways = self.watching.iter().map(|(alias, watched)| {
            let route = self.video.tracks.get(alias);
            VideoWay {
                alias: *alias,
                own: route.is_some_and(|route| matches!(route.from, VideoFrom::Here)),
                client: watched.client,
                from: watched.upstream.as_ref().map(|(peer, _)| peer.clone()),
                leaving: watched.leaving.as_ref().map(|(peer, _)| peer.clone()),
                to: watched.links.keys().cloned().collect(),
                way: self.way_of(*alias),
            }
        });
        ways.filter(|way| way.client || !way.to.is_empty())
            .collect()
    }

    /// The neighbours pictures are taken from: a track comes to this khef from each, or
    /// still does while it turns to another way.
    #[must_use]
    pub fn pictures_taken_from(&self) -> BTreeSet<N> {
        let ways = self.watching.values().flat_map(|watched| {
            let now = watched.upstream.as_ref().map(|(peer, _)| peer);
            now.into_iter()
                .chain(watched.leaving.as_ref().map(|(peer, _)| peer))
        });
        ways.cloned().collect()
    }

    /// Whether a neighbour is being sent pictures that are not this node's own client's:
    /// it asked for a track that comes to this khef from another neighbour. Such a
    /// track would stop for it, until it had found another way, if this node went.
    #[must_use]
    pub fn passes_pictures_on(&self) -> bool {
        self.watching.iter().any(|(alias, watched)| {
            let own = self
                .video
                .tracks
                .get(alias)
                .is_some_and(|route| matches!(route.from, VideoFrom::Here));
            !own && !watched.links.is_empty()
        })
    }

    /// The node's own client wants to see the track with `alias`. It stays wanted, through
    /// changes of plan, until [`Khef::unwatch`].
    pub fn watch(&mut self, alias: u64, now: Timestamp) {
        let watched = self.watching.entry(alias).or_default();
        if watched.client {
            return;
        }
        watched.client = true;
        self.feed(alias, true, now);
    }

    /// The node's own client no longer wants the track.
    pub fn unwatch(&mut self, alias: u64, now: Timestamp) {
        let Some(watched) = self.watching.get_mut(&alias) else {
            return;
        };
        watched.client = false;
        for open in watched.open.values_mut() {
            open.client = None;
        }
        self.starve(alias, now);
    }

    /// The node's own client has lost its place in group `lost` of a track it watches,
    /// and needs a key frame to go on: a group after that one. If one has begun already,
    /// it is on its way and nothing is asked.
    pub fn ask_key_frame(&mut self, alias: u64, lost: u64, now: Timestamp) {
        if self.watching.get(&alias).is_some_and(|w| w.client) {
            self.key(alias, lost.saturating_add(1), now);
        }
    }

    /// Bytes of a group of this node's own video track, in order: the first (`start`)
    /// begin with the stream's header, as [`crate::GroupWriter`] writes it, and `fin`
    /// ends the group. They go to every neighbour that asked for the track. Nothing
    /// happens unless the khef has said to make the track ([`Output::Produce`]).
    pub fn local_video(
        &mut self,
        alias: u64,
        group: u64,
        start: bool,
        bytes: &[u8],
        fin: bool,
        now: Timestamp,
    ) {
        if self.watching.get(&alias).is_some_and(|w| w.producing) {
            let piece = Piece {
                group,
                start,
                bytes: bytes.to_vec(),
                fin,
            };
            self.carry(alias, Origin::Local(group), &piece, now);
        }
    }

    /// Give up a group of this node's own part way: what was to come of it is no longer
    /// worth sending.
    pub fn local_video_reset(&mut self, alias: u64, group: u64, now: Timestamp) {
        self.drop_open(alias, group, now);
    }

    /// When the khef next has something to do for video, if it does.
    pub(super) fn video_wake(&self) -> Option<Timestamp> {
        let overdue = |watched: &Watched<N>| watched.overdue.map(|overdue| overdue.at);
        self.watching
            .values()
            .flat_map(|watched| [watched.retry, overdue(watched)])
            .flatten()
            .min()
    }

    /// Make the requests that were waiting for their time.
    pub(super) fn video_poll(&mut self, now: Timestamp) {
        let watched: Vec<u64> = self.watching.keys().copied().collect();
        for alias in watched {
            let Some(watched) = self.watching.get_mut(&alias) else {
                continue;
            };
            if watched.retry.is_some_and(|at| at <= now) {
                watched.retry = None;
                self.feed(alias, false, now);
            }
            self.ask_afresh(alias, now);
        }
    }

    /// A link came up: ask over it for what is watched and comes that way.
    pub(super) fn video_link_up(&mut self, now: Timestamp) {
        let watched: Vec<u64> = self.watching.keys().copied().collect();
        for alias in watched {
            self.feed(alias, false, now);
        }
    }

    /// The link to `peer` is gone, and its session with it.
    pub(super) fn video_link_down(&mut self, peer: &N, now: Timestamp) {
        let watched: Vec<u64> = self.watching.keys().copied().collect();
        for alias in watched {
            let Some(watched) = self.watching.get_mut(&alias) else {
                continue;
            };
            watched.links.remove(peer);
            watched.fresh.remove(peer);
            for open in watched.open.values_mut() {
                open.to.retain(|down| down.peer != *peer);
                open.joining.retain(|joining| joining != peer);
            }
            if watched.upstream.as_ref().is_some_and(|(up, _)| up == peer) {
                watched.upstream = None;
                watched.overdue = None;
                self.lost(alias, now);
                // Asked again when a link to that neighbour is up, or the plan changes.
                if let Some(watched) = self.watching.get_mut(&alias) {
                    watched.retry = None;
                }
            }
            self.left(alias, peer, None, now);
            self.starve(alias, now);
        }
    }

    /// Something happened on `peer`'s session that concerns video.
    pub(super) fn video_event(&mut self, peer: &N, event: Event, now: Timestamp) {
        match event {
            Event::Wanted {
                request,
                track,
                new_group,
            } => self.wanted(peer, request, &track, new_group, now),
            Event::Unwanted { request } => {
                if let Some(alias) = self.asked_by(peer, request) {
                    if let Some(watched) = self.watching.get_mut(&alias) {
                        watched.links.remove(peer);
                        watched.fresh.remove(peer);
                        // The session has already given up the groups it had open.
                        for open in watched.open.values_mut() {
                            open.to.retain(|down| down.peer != *peer);
                            open.joining.retain(|joining| joining != peer);
                        }
                    }
                    self.starve(alias, now);
                }
            }
            Event::GroupWanted { request, group } => {
                if let Some(alias) = self.asked_by(peer, request) {
                    self.key(alias, group, now);
                }
            }
            Event::Subscribed { request, alias } => {
                // Every khef uses the plan's alias: that is what lets a group pass
                // through unchanged. A neighbour that answers with another cannot be used.
                if let Some(ours) = self.asked_of(peer, request)
                    && ours != alias
                {
                    self.cut(ours, now);
                    self.lost(ours, now);
                }
            }
            Event::SubscribeRefused { .. } | Event::SubscriptionEnded { .. } => {
                self.ended(peer, &event, now);
            }
            Event::Group {
                stream,
                alias,
                group,
                start,
                bytes,
                fin,
            } => {
                let origin = self
                    .watching
                    .get(&alias)
                    .and_then(|watched| watched.origin(peer, stream));
                if origin.is_none() {
                    // From a neighbour the track is no longer taken from.
                    self.video_unused = self.video_unused.saturating_add(bytes.len() as u64);
                }
                if let Some(origin) = origin {
                    let piece = Piece {
                        group,
                        start,
                        bytes,
                        fin,
                    };
                    self.carry(alias, origin, &piece, now);
                }
            }
            Event::GroupReset { stream } => {
                let found = self.watching.iter().find_map(|(alias, watched)| {
                    let origin = watched.origin(peer, stream)?;
                    let of = |open: &Open<N>| open.feeds.contains_key(&origin);
                    let (group, _) = watched.open.iter().find(|(_, open)| of(open))?;
                    Some((*alias, *group, origin))
                });
                if let Some((alias, group, origin)) = found {
                    self.source_gone(alias, group, origin, now);
                    self.settle(alias, group, now);
                    self.let_go(alias, now);
                }
            }
            _ => {}
        }
    }

    /// `peer` refused a track asked of it, or ended one it was sending.
    fn ended(&mut self, peer: &N, event: &Event, now: Timestamp) {
        let (Event::SubscribeRefused { request, .. } | Event::SubscriptionEnded { request }) =
            *event
        else {
            return;
        };
        // Asked again when the neighbour said to, if it said.
        let after = match *event {
            Event::SubscribeRefused { retry_after, .. } => retry_after,
            _ => None,
        };
        // Said for good, with one of this profile's reasons: someone else
        // is to be asked, which is for whoever knows the plan to say.
        let elsewhere = matches!(
            event,
            Event::SubscribeRefused {
                code: NO_ROOM | WOULD_LOOP,
                retry_after: None,
                ..
            }
        );
        if let Some(alias) = self.asked_of(peer, request) {
            if let Some(watched) = self.watching.get_mut(&alias) {
                watched.upstream = None;
                watched.overdue = None;
            }
            self.lost(alias, now);
            if elsewhere {
                let by = peer.clone();
                self.outputs.push_back(Output::VideoRefused { alias, by });
            }
            if let (Some(after), Some(watched)) = (after, self.watching.get_mut(&alias)) {
                watched.retry = Some(now.saturating_add(after));
            }
        }
        let aliases: Vec<u64> = self.watching.keys().copied().collect();
        for alias in aliases {
            self.left(alias, peer, Some(request), now);
        }
    }

    /// `peer` asks for a track by name.
    fn wanted(
        &mut self,
        peer: &N,
        request: StreamId,
        track: &FullTrackName,
        new_group: Option<u64>,
        now: Timestamp,
    ) {
        // A track this khef is still being sent by the very neighbour that asks: the
        // way to it is changing, and will soon be the other way about. Not yet.
        let still_from_there = self
            .video
            .tracks
            .iter()
            .find(|(_, route)| route.name == *track)
            .and_then(|(alias, _)| self.watching.get(alias))
            .is_some_and(|watched| {
                let from =
                    |way: &Option<(N, StreamId)>| way.as_ref().is_some_and(|(up, _)| up == peer);
                from(&watched.upstream) || from(&watched.leaving)
            });
        if still_from_there {
            let soon = self.config.video.not_yet;
            if let Some(link) = self.links.get_mut(peer) {
                link.session.refuse_for_now(request, NOT_SUPPORTED, soon);
            }
            self.pump(peer, now);
            return;
        }
        let found = self
            .video
            .tracks
            .iter()
            .find(|(_, route)| route.name == *track)
            // A track is not sent back the way it comes, nor twice to one neighbour.
            // The way it comes is the plan's, and while that is changing, the way it
            // still comes too: a neighbour sent what it is itself sending here would
            // take it for the track arriving by a new way, and let the true one go.
            .filter(|(alias, route)| {
                let watched = self.watching.get(alias);
                let comes_from =
                    |way: &Option<(N, StreamId)>| way.as_ref().is_some_and(|(up, _)| up == peer);
                route.from != VideoFrom::Link(peer.clone())
                    && !watched.is_some_and(|watched| {
                        watched.links.contains_key(peer)
                            || comes_from(&watched.upstream)
                            || comes_from(&watched.leaving)
                    })
            })
            .map(|(alias, _)| *alias);
        // A track it could send, and will not.
        if let Some((code, for_now)) = found.and_then(|alias| self.says_no(peer, alias)) {
            let soon = self.config.video.not_yet;
            if let Some(link) = self.links.get_mut(peer) {
                if for_now {
                    link.session.refuse_for_now(request, code, soon);
                } else {
                    link.session.refuse(request, code, "ask another");
                }
            }
            self.pump(peer, now);
            return;
        }
        let Some(link) = self.links.get_mut(peer) else {
            return;
        };
        let accepted = found.filter(|alias| link.session.accept_subscription(request, *alias));
        let Some(alias) = accepted else {
            link.session.refuse(
                request,
                NOT_SUPPORTED,
                "not a track this khef can send here",
            );
            return;
        };
        let watched = self.watching.entry(alias).or_default();
        watched.links.insert(peer.clone(), request);
        if new_group.is_some() {
            // Whatever group the neighbour named, it has none of the track: what it
            // needs is a group after any that has begun.
            watched.fresh.insert(peer.clone());
        } else if let Some(open) = watched
            .open
            .values_mut()
            .rev()
            .find(|open| open.feeder.is_some())
        {
            // It has the track from elsewhere as far as it has come, and takes it up
            // here at the next object of the group part way.
            open.joining.push(peer.clone());
        }
        self.feed(alias, new_group.is_some(), now);
    }

    /// Whether `peer` is refused a track this khef could send it, and why; and
    /// whether only for now.
    ///
    /// For want of room: when it has none, or nothing spare to send `peer` (see
    /// [`Khef::set_spares`]), or refuses all (see [`Khef::set_refusing`]). But a camera of its own is sent once whatever room
    /// there is, since nobody else has it to pass on. And so that no track comes
    /// round to itself: when the track comes to this khef through `peer`. While
    /// either end of that is not known (who `peer` is, or the way the track comes),
    /// the answer is to ask again in a moment: both are told within moments.
    fn says_no(&self, peer: &N, alias: u64) -> Option<(u64, bool)> {
        let own = self
            .video
            .tracks
            .get(&alias)
            .is_some_and(|route| route.from == VideoFrom::Here);
        let watched = self.watching.get(&alias);
        let sent = watched.is_some_and(|watched| !watched.links.is_empty());
        let spare = self.links.get(peer).and_then(|link| link.spare);
        let none_spare = spare.is_some_and(|spare| spare <= 0);
        if (self.refusing || self.room == Room::Full || none_spare) && (!own || sent) {
            return Some((NO_ROOM, false));
        }
        let taken = watched.is_some_and(|w| w.upstream.is_some() || w.leaving.is_some());
        if own || !taken {
            return None;
        }
        let (Some(who), Some(way)) = (self.named(peer), self.way_of(alias)) else {
            return Some((WOULD_LOOP, true));
        };
        way.contains(who).then_some((WOULD_LOOP, false))
    }

    /// `peer` has said the ways of the tracks it sends here. One that has come
    /// through this khef already is not taken from it: it is let go as if `peer`
    /// had refused it, for another to be asked. (Whoever is asked refuses such a
    /// request itself, where it knows; this is for where the way changed after.)
    pub(super) fn shun_loops(&mut self, peer: &N, now: Timestamp) {
        let me = &self.config.me;
        let Some((_, word)) = self.links.get(peer).and_then(|l| l.their_word.as_ref()) else {
            return;
        };
        let round = word.ways.iter().filter(|way| way.through.contains(me));
        let round: Vec<u64> = round.map(|way| way.alias).collect();
        for alias in round {
            let Some(watched) = self.watching.get_mut(&alias) else {
                continue;
            };
            let Some((_, request)) = watched.upstream.take_if(|(up, _)| up == peer) else {
                continue;
            };
            watched.overdue = None;
            if let Some(link) = self.links.get_mut(peer) {
                link.session.unsubscribe(request);
            }
            self.pump(peer, now);
            self.lost(alias, now);
            let by = peer.clone();
            self.outputs.push_back(Output::VideoRefused { alias, by });
        }
    }

    /// The track `peer` asked for with `request`.
    fn asked_by(&self, peer: &N, request: StreamId) -> Option<u64> {
        self.watching
            .iter()
            .find(|(_, watched)| watched.links.get(peer) == Some(&request))
            .map(|(alias, _)| *alias)
    }

    /// The track we asked `peer` for with `request`.
    fn asked_of(&self, peer: &N, request: StreamId) -> Option<u64> {
        self.watching
            .iter()
            .find(|(_, watched)| {
                watched
                    .upstream
                    .as_ref()
                    .is_some_and(|(up, ours)| up == peer && *ours == request)
            })
            .map(|(alias, _)| *alias)
    }

    /// See that a watched track is on its way here: ask the neighbour it comes from, or
    /// tell the client to make it. If it already is and `key`, ask for a key frame, for
    /// whoever has just begun to watch.
    fn feed(&mut self, alias: u64, key: bool, now: Timestamp) {
        let Some(route) = self.video.tracks.get(&alias) else {
            return;
        };
        let Some(watched) = self.watching.get_mut(&alias) else {
            return;
        };
        if !watched.client && watched.links.is_empty() {
            return;
        }
        match &route.from {
            VideoFrom::Here if !watched.producing => {
                watched.producing = true;
                // What begins, begins with a key frame.
                watched.outstanding = Some(0);
                self.outputs.push_back(Output::Produce {
                    alias,
                    wanted: true,
                });
            }
            VideoFrom::Link(up) if watched.upstream.is_none() => {
                let up = up.clone();
                let Some(link) = self.links.get_mut(&up) else {
                    return;
                };
                // What still comes by the old way goes on from where it is, by the new.
                // Otherwise a group must begin, if anyone here needs the beginning:
                // this node's client, or a neighbour that asked for one.
                let begins = watched.leaving.is_none()
                    && (key || watched.client || !watched.fresh.is_empty());
                let asked = begins.then_some(0);
                if let Some(request) = link.session.subscribe(route.name.clone(), asked) {
                    watched.upstream = Some((up.clone(), request));
                    watched.outstanding = asked;
                    watched.retry = None;
                    // Longer each time it has had to be asked afresh.
                    let patience = self.config.video.patience;
                    let given = watched.overdue.map_or(patience, |overdue| overdue.given);
                    watched.overdue = Some(Overdue {
                        at: now.saturating_add(given),
                        given,
                        reminded: false,
                    });
                }
                self.pump(&up, now);
            }
            _ if key => {
                let group = watched.next_group();
                self.key(alias, group, now);
            }
            _ => {}
        }
    }

    /// Ask for a key frame on a track that is on its way here: a new group numbered at
    /// least `group` (zero: any). Nothing is asked if that group has already begun, or
    /// has already been asked for.
    fn key(&mut self, alias: u64, group: u64, now: Timestamp) {
        let Some(watched) = self.watching.get_mut(&alias) else {
            return;
        };
        let seen = group != 0 && watched.largest.is_some_and(|largest| group <= largest);
        let asked = watched.outstanding.is_some_and(|asked| group <= asked);
        if seen || asked {
            return;
        }
        if watched.producing {
            watched.outstanding = Some(group);
            self.outputs.push_back(Output::KeyFrame { alias });
        } else if let Some((up, request)) =
            watched.upstream.clone().or_else(|| watched.leaving.clone())
        {
            watched.outstanding = Some(group);
            // What is asked of the neighbour the track comes from is waited for, as
            // the track itself was: a request may go astray on any link of the way.
            if watched.upstream.is_some() && watched.overdue.is_none() {
                let given = self.config.video.patience;
                watched.overdue = Some(Overdue {
                    at: now.saturating_add(given),
                    given,
                    reminded: false,
                });
            }
            if let Some(link) = self.links.get_mut(&up) {
                link.session.ask_for_group(request, group);
            }
            self.pump(&up, now);
        }
    }

    /// Pass on the next bytes of a group.
    fn carry(&mut self, alias: u64, origin: Origin, piece: &Piece, now: Timestamp) {
        let group = piece.group;
        let size = piece.bytes.len() as u64;
        let taken = !piece.start || self.begin(alias, origin, piece);
        let Self {
            watching, links, ..
        } = self;
        let open = watching
            .get_mut(&alias)
            .and_then(|watched| watched.open.get_mut(&group))
            .filter(|open| taken && open.feeds.contains_key(&origin));
        let Some(open) = open else {
            // A group that is over, one given up, or a stream no longer taken from.
            self.video_unused = self.video_unused.saturating_add(size);
            self.let_go(alias, now);
            return;
        };
        let (unused, sound) = open.take(alias, origin, &piece.bytes, piece.fin, links);
        self.video_unused = self.video_unused.saturating_add(unused as u64);
        if !sound {
            self.source_gone(alias, group, origin, now);
        }
        self.settle(alias, group, now);
        self.let_go(alias, now);
    }

    /// A stream of a group has begun. Returns whether anything is to be done with it:
    /// not with a group that is over, or older than the newest begun.
    fn begin(&mut self, alias: u64, origin: Origin, piece: &Piece) -> bool {
        let Self {
            watching, links, ..
        } = self;
        let Some(watched) = watching.get_mut(&alias) else {
            return false;
        };
        if matches!(origin, Origin::Stream(_)) {
            // The neighbour asked has begun a stream: it is not overdue.
            watched.overdue = None;
        }
        let Ok(header) = SubgroupHeader::decode(&mut Reader::new(&piece.bytes)) else {
            return false;
        };
        let group = piece.group;
        let newest = watched.largest.is_none_or(|largest| group > largest);
        let turning = watched.leaving.is_some();
        if !newest && !watched.open.contains_key(&group) {
            // The new way brings the newest group, which the old way has brought all
            // of already: it delivers, and the next will come by it from its beginning.
            if turning && matches!(origin, Origin::Stream(_)) && watched.largest == Some(group) {
                watched.proven = true;
            }
            return false;
        }
        let open = watched
            .open
            .entry(group)
            .or_insert_with(|| Open::new(header));
        open.feeds.insert(origin, Feed::default());
        // The middle of a group, by the new way, while the old way still brings the
        // track: its beginning is still to come by the old way, and is waited for.
        let waits = !header.first_object && turning && matches!(origin, Origin::Stream(_));
        if open.feeder.is_some() || waits {
            return true;
        }
        open.feeder = Some(origin);
        open.header = header;
        // The middle of a group is of use only to those that have what came before.
        let whole = header.first_object;
        for peer in watched.links.keys() {
            if !whole && watched.fresh.contains(peer) {
                continue;
            }
            let stream = links
                .get_mut(peer)
                .and_then(|link| link.session.open_group(alias));
            if let Some(stream) = stream {
                open.to.push(Down::begin(peer.clone(), stream, &header));
            }
        }
        // The client does not watch its own camera through the khef.
        if watched.client && whole && !matches!(origin, Origin::Local(_)) {
            let mut out = Vec::new();
            header.encode(&mut out);
            open.client = Some(Client {
                writer: SubgroupWriter::new(&header),
                out,
                started: false,
            });
        }
        if newest {
            watched.largest = Some(group);
        }
        if whole {
            watched.fresh.clear();
            if newest {
                watched.outstanding = None;
            }
        }
        true
    }

    /// After something has come of a group: let go of what is held twice, take the
    /// group from the new way if now is the moment, send on what is waiting, and end
    /// the group if it has ended.
    fn settle(&mut self, alias: u64, group: u64, now: Timestamp) {
        let Self {
            watching,
            links,
            outputs,
            video_unused,
            ..
        } = self;
        let Some(watched) = watching.get_mut(&alias) else {
            return;
        };
        let Some(open) = watched.open.get_mut(&group) else {
            return;
        };
        *video_unused = video_unused.saturating_add(open.tidy(alias, links) as u64);
        // The new way delivers: it has begun a group, or taken one over.
        if watched.leaving.is_some() && matches!(open.feeder, Some(Origin::Stream(_))) {
            watched.proven = true;
        }
        let fin = open
            .feeder
            .and_then(|feeder| open.feeds.get(&feeder))
            .is_some_and(|feed| feed.fin);
        // What came from a neighbour and went on to another is counted against the
        // link it came by.
        let from = match open.feeder {
            Some(Origin::Stream(_)) => watched.upstream.as_ref(),
            Some(Origin::Leaving(_)) => watched.leaving.as_ref(),
            Some(Origin::Local(_)) | None => None,
        };
        let from = from.map(|(peer, _)| peer.clone());
        let (sent, most) = open.flush((alias, group), fin, links, outputs);
        if let Some(link) = from.and_then(|from| links.get_mut(&from)) {
            link.sent.took_on(most);
        }
        if fin {
            watched.open.remove(&group);
        }
        for peer in sent {
            self.pump(&peer, now);
        }
    }

    /// A stream a group came by will bring no more of it. If the group was being taken
    /// from it and no other can go on from where it stopped, the group is given up.
    fn source_gone(&mut self, alias: u64, group: u64, origin: Origin, now: Timestamp) {
        let Some(open) = self
            .watching
            .get_mut(&alias)
            .and_then(|watched| watched.open.get_mut(&group))
        else {
            return;
        };
        open.feeds.remove(&origin);
        if open.feeder == Some(origin) && open.ready().is_none() {
            self.drop_open(alias, group, now);
        }
    }

    /// The way to a track that is watched has changed, from one neighbour to another:
    /// the old way is kept, and the new one is asked by [`Khef::feed`].
    fn turn(&mut self, alias: u64, now: Timestamp) {
        let from = self
            .video
            .tracks
            .get(&alias)
            .map(|route| route.from.clone());
        let Some(watched) = self.watching.get_mut(&alias) else {
            return;
        };
        watched.outstanding = None;
        watched.retry = None;
        watched.proven = false;
        watched.overdue = None;
        let mut given_up = None;
        let mut dropped = Vec::new();
        if watched.leaving.is_some() {
            // Already changing: what was asked and has not delivered is given up, and
            // the way that still delivers is kept.
            given_up = watched.upstream.take();
            for (group, open) in &mut watched.open {
                open.feeds
                    .retain(|origin, _| !matches!(origin, Origin::Stream(_)));
                if matches!(open.feeder, None | Some(Origin::Stream(_))) {
                    dropped.push(*group);
                }
            }
        } else {
            watched.leaving = watched.upstream.take();
            for open in watched.open.values_mut() {
                open.rename(true);
            }
        }
        // Back to the neighbour it still comes from: nothing is changing after all.
        let back = watched
            .leaving
            .as_ref()
            .is_some_and(|(up, _)| from == Some(VideoFrom::Link(up.clone())));
        if back {
            watched.upstream = watched.leaving.take();
            for open in watched.open.values_mut() {
                open.rename(false);
            }
        }
        if let Some((up, request)) = given_up {
            if let Some(link) = self.links.get_mut(&up) {
                link.session.unsubscribe(request);
            }
            self.pump(&up, now);
        }
        for group in dropped {
            self.drop_open(alias, group, now);
        }
    }

    /// Let the old way to a track go, once the new way delivers and no group is still
    /// being taken from the old.
    fn let_go(&mut self, alias: u64, now: Timestamp) {
        let Some(watched) = self.watching.get_mut(&alias) else {
            return;
        };
        let part_way = watched
            .open
            .values()
            .any(|open| matches!(open.feeder, None | Some(Origin::Leaving(_))));
        if !watched.proven || part_way {
            return;
        }
        watched.proven = false;
        if let Some((up, request)) = watched.leaving.take() {
            if let Some(link) = self.links.get_mut(&up) {
                link.session.unsubscribe(request);
            }
            self.pump(&up, now);
        }
    }

    /// The old way to a track, by `peer`, is gone: the link, or (with `request`) what
    /// was asked over it. A group it was bringing goes on by the new way if that can
    /// take it up where the old stopped, and is given up otherwise.
    fn left(&mut self, alias: u64, peer: &N, request: Option<StreamId>, now: Timestamp) {
        let Some(watched) = self.watching.get_mut(&alias) else {
            return;
        };
        let gone = watched.leaving.as_ref().is_some_and(|(up, asked)| {
            up == peer && request.is_none_or(|request| request == *asked)
        });
        if !gone {
            return;
        }
        watched.leaving = None;
        watched.proven = false;
        let mut dropped = Vec::new();
        let mut kept = Vec::new();
        for (group, open) in &mut watched.open {
            open.feeds
                .retain(|origin, _| !matches!(origin, Origin::Leaving(_)));
            match open.feeder {
                Some(Origin::Leaving(_)) if open.ready().is_some() => kept.push(*group),
                None | Some(Origin::Leaving(_)) => dropped.push(*group),
                Some(_) => {}
            }
        }
        for group in dropped {
            self.drop_open(alias, group, now);
        }
        for group in kept {
            self.settle(alias, group, now);
        }
    }

    /// Give up a group part way, wherever it was going.
    fn drop_open(&mut self, alias: u64, group: u64, now: Timestamp) {
        let Some(open) = self
            .watching
            .get_mut(&alias)
            .and_then(|watched| watched.open.remove(&group))
        else {
            return;
        };
        for down in &open.to {
            if let Some(link) = self.links.get_mut(&down.peer) {
                link.session.reset_group(down.stream);
            }
            self.pump(&down.peer, now);
        }
        if open.client.is_some() {
            self.outputs.push_back(Output::VideoReset { alias, group });
        }
    }

    /// Stop taking a track from where it has been coming: give up our request or tell the
    /// client to stop making it, and give up the groups part way through.
    fn cut(&mut self, alias: u64, now: Timestamp) {
        let Some(watched) = self.watching.get_mut(&alias) else {
            return;
        };
        watched.outstanding = None;
        watched.retry = None;
        if core::mem::take(&mut watched.producing) {
            self.outputs.push_back(Output::Produce {
                alias,
                wanted: false,
            });
        }
        watched.proven = false;
        watched.overdue = None;
        let ways = [watched.upstream.take(), watched.leaving.take()];
        let open: Vec<u64> = watched.open.keys().copied().collect();
        for (up, request) in ways.into_iter().flatten() {
            if let Some(link) = self.links.get_mut(&up) {
                link.session.unsubscribe(request);
            }
            self.pump(&up, now);
        }
        for group in open {
            self.drop_open(alias, group, now);
        }
    }

    /// The neighbour a track comes from was asked to begin a group and has begun none
    /// in the time it was given. First it is asked again on the request that stands
    /// (the draft's way to change a request, which cannot pass the request itself on
    /// the way, and leaves the neighbour with a watcher throughout). If that brings
    /// nothing either, the request is given up and made again, with a key frame asked
    /// for as every beginning asks, and it is given twice as long next time.
    ///
    /// Whatever went astray on the way to the camera and back is put right so: a key
    /// frame nobody passed on, a request a khef forgot. What still comes by an old
    /// way, while the way is changing, goes on coming.
    fn ask_afresh(&mut self, alias: u64, now: Timestamp) {
        let most = self.config.video.patience_most;
        let Some(watched) = self.watching.get_mut(&alias) else {
            return;
        };
        let Some(overdue) = watched.overdue else {
            return;
        };
        if overdue.at > now {
            return;
        }
        if watched.upstream.is_none() {
            watched.overdue = None;
            return;
        }
        watched.outstanding = None;
        if !overdue.reminded {
            watched.overdue = Some(Overdue {
                at: now.saturating_add(overdue.given),
                reminded: true,
                ..overdue
            });
            let group = watched.next_group();
            self.key(alias, group, now);
            return;
        }
        let Some((up, request)) = watched.upstream.take() else {
            return;
        };
        watched.overdue = Some(Overdue {
            at: now,
            given: overdue.given.saturating_mul(2).min(most),
            reminded: false,
        });
        self.afresh.video = self.afresh.video.saturating_add(1);
        if let Some(link) = self.links.get_mut(&up) {
            link.session.unsubscribe(request);
        }
        self.pump(&up, now);
        self.feed(alias, true, now);
        // Not asked again after all (the link has gone): there is nothing to wait for.
        if let Some(watched) = self.watching.get_mut(&alias)
            && watched.upstream.is_none()
        {
            watched.overdue = None;
        }
    }

    /// The neighbour a track came from will send no more of it for now: give up the
    /// groups part way through, and ask again in a while.
    fn lost(&mut self, alias: u64, now: Timestamp) {
        let retry_after = self.config.video.retry_after;
        let Some(watched) = self.watching.get_mut(&alias) else {
            return;
        };
        watched.outstanding = None;
        watched.retry = Some(now.saturating_add(retry_after));
        // What still comes the old way, while the way is changing, goes on coming.
        let mut dropped = Vec::new();
        for (group, open) in &mut watched.open {
            open.feeds
                .retain(|origin, _| matches!(origin, Origin::Leaving(_)));
            if !matches!(open.feeder, Some(Origin::Leaving(_))) {
                dropped.push(*group);
            }
        }
        for group in dropped {
            self.drop_open(alias, group, now);
        }
    }

    /// The track is no longer in the plan: tell the neighbours that asked for it. The
    /// client's wish for it is kept, in case the track returns.
    fn end(&mut self, alias: u64, now: Timestamp) {
        let Some(watched) = self.watching.get_mut(&alias) else {
            return;
        };
        let links = core::mem::take(&mut watched.links);
        if !watched.client {
            self.watching.remove(&alias);
        }
        for (peer, request) in links {
            if let Some(link) = self.links.get_mut(&peer) {
                link.session.end_subscription(request);
            }
            self.pump(&peer, now);
        }
    }

    /// If nobody watches a track any more, stop it coming.
    fn starve(&mut self, alias: u64, now: Timestamp) {
        let unwatched = self
            .watching
            .get(&alias)
            .is_some_and(|watched| !watched.client && watched.links.is_empty());
        if unwatched {
            self.cut(alias, now);
            self.watching.remove(&alias);
        }
    }
}

/// The next bytes of a group.
struct Piece {
    group: u64,
    start: bool,
    bytes: Vec<u8>,
    fin: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GroupWriter;
    use palaver_moq_wire::{ObjectBody, SubgroupId, SubgroupObject};

    const ALIAS: u64 = 20_000;
    const GROUP: u64 = 7;

    fn frames() -> Vec<Vec<u8>> {
        // Of very different sizes, as key frames and the frames between them are.
        let sizes = [900usize, 40, 1, 300, 75, 2, 600, 33];
        let frame = |(i, size): (u8, &usize)| vec![i + 1; *size];
        (0u8..).zip(&sizes).map(frame).collect()
    }

    /// The whole group as its maker writes it.
    fn whole(frames: &[Vec<u8>]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut writer = GroupWriter::begin(ALIAS, GROUP, &mut bytes);
        for frame in frames {
            assert!(writer.object(frame, &mut bytes));
        }
        bytes
    }

    /// The group from object `first` on, as a khef writes it to a neighbour that takes
    /// it up there.
    fn from(frames: &[Vec<u8>], first: usize) -> Vec<u8> {
        let header = SubgroupHeader {
            track_alias: ALIAS,
            group: GROUP,
            subgroup: SubgroupId::Zero,
            priority: None,
            has_properties: false,
            end_of_group: true,
            first_object: false,
        };
        let mut bytes = Vec::new();
        header.encode(&mut bytes);
        let mut writer = SubgroupWriter::new(&header);
        for (object, frame) in (0u64..).zip(frames).skip(first) {
            let object = SubgroupObject {
                object,
                properties: &[],
                body: ObjectBody::Payload(frame),
            };
            writer.write(&object, &mut bytes).unwrap();
        }
        bytes
    }

    /// A group taken from the old way, with the new way's stream of it beside.
    fn turning(old: &[u8]) -> (Open<u8>, Origin, Origin) {
        let header = SubgroupHeader::decode(&mut Reader::new(old)).unwrap();
        let leaving = Origin::Leaving(StreamId::Theirs(1));
        let stream = Origin::Stream(StreamId::Theirs(2));
        let mut open = Open::<u8>::new(header);
        open.feeder = Some(leaving);
        open.feeds.insert(leaving, Feed::default());
        open.feeds.insert(stream, Feed::default());
        let mut out = Vec::new();
        header.encode(&mut out);
        open.client = Some(Client {
            writer: SubgroupWriter::new(&header),
            out,
            started: false,
        });
        (open, leaving, stream)
    }

    /// Both ways bring the group, in pieces of these sizes, the new way beginning at
    /// object `first` once the old has brought `lead` bytes. Returns what was passed
    /// on, how many bytes were of no use, and whether the new way took over.
    fn spliced(first: usize, lead: usize, pieces: (usize, usize)) -> (Vec<u8>, usize, bool) {
        let frames = frames();
        let (old, new) = (whole(&frames), from(&frames, first));
        let (mut open, leaving, stream) = turning(&old);
        let mut links = BTreeMap::new();
        let mut unused = 0;
        let mut feed = |open: &mut Open<u8>, origin: Origin, bytes: &[u8]| {
            let (wasted, sound) = open.take(ALIAS, origin, bytes, false, &mut links);
            assert!(sound);
            unused += wasted + open.tidy(ALIAS, &mut links);
        };
        feed(&mut open, leaving, &old[..lead]);
        let mut olds = old[lead..].chunks(pieces.0);
        let mut news = new.chunks(pieces.1);
        loop {
            let (a, b) = (olds.next(), news.next());
            if let Some(bytes) = a {
                feed(&mut open, leaving, bytes);
            }
            if let Some(bytes) = b {
                feed(&mut open, stream, bytes);
            }
            if a.is_none() && b.is_none() {
                break;
            }
        }
        let took_over = open.feeder == Some(stream);
        (open.client.unwrap().out, unused, took_over)
    }

    #[test]
    fn a_group_taken_up_from_another_way_is_passed_on_whole_and_once() {
        let expected = whole(&frames());
        // Wherever the new way begins, however far the old has come by then, and in
        // whatever pieces each brings it: the new way ahead of the old, level, behind.
        for first in [0, 1, 3, 5, 7] {
            for lead in [5, 400, 950, 1000, 1300, 1900] {
                for pieces in [(1, 1), (1, 700), (700, 1), (37, 11), (11, 37), (2000, 2000)] {
                    let (passed, unused, took_over) = spliced(first, lead, pieces);
                    let case = format!("from {first}, after {lead}, in {pieces:?}");
                    assert!(passed == expected, "{case}: {} bytes", passed.len());
                    assert!(took_over, "{case}: the new way never took over");
                    // What was of no use is at most the group once more.
                    assert!(unused <= expected.len(), "{case}: {unused} of no use");
                }
            }
        }
    }

    #[test]
    fn a_way_that_is_gone_part_way_through_an_object_cannot_be_taken_up_from() {
        let frames = frames();
        let (old, new) = (whole(&frames), from(&frames, 2));
        let (mut open, leaving, stream) = turning(&old);
        let mut links = BTreeMap::new();
        // The old way stops in the middle of the first object; the new begins at the
        // third. Nothing can follow what was passed on.
        let _ = open.take(ALIAS, leaving, &old[..300], false, &mut links);
        let _ = open.take(ALIAS, stream, &new, false, &mut links);
        open.feeds.remove(&leaving);
        assert_eq!(open.ready(), None);
        // Had it stopped between two objects with the new way holding the next, it
        // could: the first two whole, and the new way from the third.
        let (mut open, leaving, stream) = turning(&old);
        let two = whole(&frames[..2]).len();
        let _ = open.take(ALIAS, leaving, &old[..two], false, &mut links);
        let _ = open.take(ALIAS, stream, &new, false, &mut links);
        open.feeds.remove(&leaving);
        assert_eq!(open.ready(), Some(stream));
        let _ = open.tidy(ALIAS, &mut links);
        assert!(open.client.unwrap().out == old);
    }
}
