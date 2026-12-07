//! Video through the khef: one track at a time, asked for by name, hop by hop.
//!
//! Sound goes to everyone and the loudest are chosen on the way. Video goes only where
//! someone watches it. A khef that wants a track (for its own client, or for a neighbour
//! that asked) asks the neighbour the plan names as the way to it, and that neighbour
//! does the same, until the asking reaches the node whose camera it is. The pictures
//! then come back down the same line, each group on a stream of its own, and every khef
//! passes the bytes on as they arrive, without looking past the stream's header.
//!
//! **When the way to a track changes** under someone watching it, nothing is lost. The
//! khef asks the new neighbour and goes on taking the track from the old one until the
//! new one has begun a group no older than the newest begun. A group the old way has
//! already begun is taken over where it stands: every khef passes a group's bytes on
//! unchanged, so the new stream is the same bytes, and those already passed on are
//! skipped. Groups the old way still has part way are let finish, and then it is let go.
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

use super::{Khef, Output};
use crate::session::NOT_SUPPORTED;
use crate::{Event, StreamId};
use palaver_moq_wire::FullTrackName;
use palaver_proto::Timestamp;
use std::collections::BTreeMap;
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

/// A group part way through: where its bytes are going.
struct Open<N> {
    group: u64,
    to: Vec<(N, StreamId)>,
    client: bool,
    /// How many of the group's bytes have been passed on.
    sent: usize,
    /// How many bytes of the stream it is now copied from are still to be let by: those
    /// already passed on from the stream it was copied from before.
    skip: usize,
}

/// A video track somebody wants from this khef.
pub(super) struct Watched<N> {
    /// The node's own client watches it.
    client: bool,
    /// The neighbours that asked for it, each with its request.
    links: BTreeMap<N, StreamId>,
    /// Our own request to the neighbour it comes from.
    upstream: Option<(N, StreamId)>,
    /// Our request to the neighbour it came from before the way changed, kept until
    /// the new way delivers; and whether it has: then the old is let go as soon as the
    /// groups it has part way are done.
    leaving: Option<(N, StreamId)>,
    proven: bool,
    /// For a track of this node's own: the client has been told to make it.
    producing: bool,
    open: BTreeMap<Origin, Open<N>>,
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
            self.feed(alias, true, now);
        }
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
            open.client = false;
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
            self.carry(alias, Origin::Local(group), piece, now);
        }
    }

    /// Give up a group of this node's own part way: what was to come of it is no longer
    /// worth sending.
    pub fn local_video_reset(&mut self, alias: u64, group: u64, now: Timestamp) {
        self.drop_group(alias, Origin::Local(group), now);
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
                self.feed(alias, true, now);
            }
            self.ask_afresh(alias, now);
        }
    }

    /// A link came up: ask over it for what is watched and comes that way.
    pub(super) fn video_link_up(&mut self, now: Timestamp) {
        let watched: Vec<u64> = self.watching.keys().copied().collect();
        for alias in watched {
            self.feed(alias, true, now);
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
            for open in watched.open.values_mut() {
                open.to.retain(|(to, _)| to != peer);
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
                        // The session has already given up the groups it had open.
                        for open in watched.open.values_mut() {
                            open.to.retain(|(to, _)| to != peer);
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
            Event::SubscribeRefused { request, .. } | Event::SubscriptionEnded { request } => {
                // Asked again when the neighbour said to, if it said.
                let after = match event {
                    Event::SubscribeRefused { retry_after, .. } => retry_after,
                    _ => None,
                };
                if let Some(alias) = self.asked_of(peer, request) {
                    if let Some(watched) = self.watching.get_mut(&alias) {
                        watched.upstream = None;
                        watched.overdue = None;
                    }
                    self.lost(alias, now);
                    if let (Some(after), Some(watched)) = (after, self.watching.get_mut(&alias)) {
                        watched.retry = Some(now.saturating_add(after));
                    }
                }
                let aliases: Vec<u64> = self.watching.keys().copied().collect();
                for alias in aliases {
                    self.left(alias, peer, Some(request), now);
                }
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
                    self.carry(alias, origin, piece, now);
                }
            }
            Event::GroupReset { stream } => {
                let found = self.watching.iter().find_map(|(alias, watched)| {
                    let origin = watched.origin(peer, stream)?;
                    watched
                        .open
                        .contains_key(&origin)
                        .then_some((*alias, origin))
                });
                if let Some((alias, origin)) = found {
                    self.drop_group(alias, origin, now);
                    self.let_go(alias, now);
                }
            }
            _ => {}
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
        self.watching
            .entry(alias)
            .or_default()
            .links
            .insert(peer.clone(), request);
        // Whatever group the neighbour named, it is new here and has none of the track:
        // what it needs is a group after any that has begun.
        self.feed(alias, new_group.is_some(), now);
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
                // What begins for us begins with a key frame.
                if let Some(request) = link.session.subscribe(route.name.clone(), Some(0)) {
                    watched.upstream = Some((up.clone(), request));
                    watched.outstanding = Some(0);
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
    fn carry(&mut self, alias: u64, origin: Origin, piece: Piece, now: Timestamp) {
        let Some(watched) = self.watching.get_mut(&alias) else {
            return;
        };
        let newest = watched.largest.is_none_or(|largest| piece.group > largest);
        // While the way is changing a group is passed on once, whichever way brings it.
        let turning = watched.leaving.is_some();
        let mut began = piece.start;
        if piece.start && turning && !newest {
            began = false;
            if matches!(origin, Origin::Stream(_)) && watched.largest == Some(piece.group) {
                // The new way has begun the group the old way began: it is taken over
                // where it stands, if it is still part way.
                watched.proven = true;
                watched.overdue = None;
                let old = watched.open.iter().find_map(|(from, open)| {
                    (matches!(from, Origin::Leaving(_)) && open.group == piece.group)
                        .then_some(*from)
                });
                if let Some(mut open) = old.and_then(|old| watched.open.remove(&old)) {
                    open.skip = open.sent;
                    watched.open.insert(origin, open);
                }
            }
        } else if piece.start {
            if newest {
                watched.largest = Some(piece.group);
                watched.outstanding = None;
                watched.proven |= turning && matches!(origin, Origin::Stream(_));
            }
            if matches!(origin, Origin::Stream(_)) {
                // The neighbour asked has begun a group: it is not overdue.
                watched.overdue = None;
            }
            let mut to = Vec::new();
            for peer in watched.links.keys() {
                if let Some(link) = self.links.get_mut(peer)
                    && let Some(stream) = link.session.open_group(alias)
                {
                    to.push((peer.clone(), stream));
                }
            }
            let open = Open {
                group: piece.group,
                to,
                // The client does not watch its own camera through the khef.
                client: watched.client && !matches!(origin, Origin::Local(_)),
                sent: 0,
                skip: 0,
            };
            watched.open.insert(origin, open);
        }
        // Whoever began to watch after the group did waits for the next.
        let Some(open) = watched.open.get_mut(&origin) else {
            // A group that came by the other way first, or one given up.
            self.video_unused = self.video_unused.saturating_add(piece.bytes.len() as u64);
            self.let_go(alias, now);
            return;
        };
        let mut bytes = piece.bytes;
        let let_by = open.skip.min(bytes.len());
        self.video_unused = self.video_unused.saturating_add(let_by as u64);
        bytes.drain(..let_by);
        open.skip = open.skip.saturating_sub(let_by);
        open.sent = open.sent.saturating_add(bytes.len());
        let (to, client) = (open.to.clone(), open.client);
        if piece.fin {
            watched.open.remove(&origin);
        }
        if !bytes.is_empty() || piece.fin || began {
            for (peer, stream) in &to {
                if let Some(link) = self.links.get_mut(peer) {
                    link.session.pass(*stream, bytes.clone(), piece.fin);
                }
            }
            if client {
                self.outputs.push_back(Output::Video {
                    alias,
                    group: piece.group,
                    start: began,
                    bytes,
                    fin: piece.fin,
                });
            }
            for (peer, _) in &to {
                self.pump(peer, now);
            }
        }
        self.let_go(alias, now);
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
        if watched.leaving.is_some() {
            // Already changing: what was asked and has not delivered is given up, and
            // the way that still delivers is kept.
            given_up = watched.upstream.take();
        } else {
            watched.leaving = watched.upstream.take();
            let open = core::mem::take(&mut watched.open);
            watched.open = open
                .into_iter()
                .map(|(origin, open)| match origin {
                    Origin::Stream(stream) => (Origin::Leaving(stream), open),
                    other => (other, open),
                })
                .collect();
        }
        // Back to the neighbour it still comes from: nothing is changing after all.
        let back = watched
            .leaving
            .as_ref()
            .is_some_and(|(up, _)| from == Some(VideoFrom::Link(up.clone())));
        if back {
            watched.upstream = watched.leaving.take();
            let open = core::mem::take(&mut watched.open);
            watched.open = open
                .into_iter()
                .map(|(origin, open)| match origin {
                    Origin::Leaving(stream) => (Origin::Stream(stream), open),
                    other => (other, open),
                })
                .collect();
        }
        let dropped: Vec<Origin> = if given_up.is_some() && !back {
            let new = |origin: &&Origin| matches!(origin, Origin::Stream(_));
            watched.open.keys().filter(new).copied().collect()
        } else {
            Vec::new()
        };
        if let Some((up, request)) = given_up {
            if let Some(link) = self.links.get_mut(&up) {
                link.session.unsubscribe(request);
            }
            self.pump(&up, now);
        }
        for origin in dropped {
            self.drop_group(alias, origin, now);
        }
    }

    /// Let the old way to a track go, once the new way delivers and the old has no
    /// group part way.
    fn let_go(&mut self, alias: u64, now: Timestamp) {
        let Some(watched) = self.watching.get_mut(&alias) else {
            return;
        };
        let part_way = watched
            .open
            .keys()
            .any(|origin| matches!(origin, Origin::Leaving(_)));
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
    /// was asked over it. The groups it had part way are given up.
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
        let old = |origin: &&Origin| matches!(origin, Origin::Leaving(_));
        let open: Vec<Origin> = watched.open.keys().filter(old).copied().collect();
        for origin in open {
            self.drop_group(alias, origin, now);
        }
    }

    /// Give up a group part way, wherever it was going.
    fn drop_group(&mut self, alias: u64, origin: Origin, now: Timestamp) {
        let Some(open) = self
            .watching
            .get_mut(&alias)
            .and_then(|watched| watched.open.remove(&origin))
        else {
            return;
        };
        for (peer, stream) in &open.to {
            if let Some(link) = self.links.get_mut(peer) {
                link.session.reset_group(*stream);
            }
            self.pump(peer, now);
        }
        if open.client {
            self.outputs.push_back(Output::VideoReset {
                alias,
                group: open.group,
            });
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
        let open: Vec<Origin> = watched.open.keys().copied().collect();
        for (up, request) in ways.into_iter().flatten() {
            if let Some(link) = self.links.get_mut(&up) {
                link.session.unsubscribe(request);
            }
            self.pump(&up, now);
        }
        for origin in open {
            self.drop_group(alias, origin, now);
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
        let new = |origin: &&Origin| !matches!(origin, Origin::Leaving(_));
        let open: Vec<Origin> = watched.open.keys().filter(new).copied().collect();
        for origin in open {
            self.drop_group(alias, origin, now);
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
