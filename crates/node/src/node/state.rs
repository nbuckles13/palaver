//! Where a node stands with its meeting, and what it holds only while it stands there.
//!
//! A node is in one phase at a time, and goes through them one way:
//!
//! ```text
//! Idle --join--> Joining --first link--> In --leave--> Leaving --> Left
//!   \--create------------------------->/                \
//!    \--leave (and Joining)------------------------------+--> Left
//! ```
//!
//! What a node does about anything that happens to it is decided by its phase, where
//! it happens:
//!
//! | what happens | Idle | Joining | In | Leaving | Left |
//! |---|---|---|---|---|---|
//! | told to create | In | nothing | nothing | nothing | nothing |
//! | told to join | Joining; dials | more ways in | more ways in | nothing | nothing |
//! | told to leave | Left | Left | Leaving | nothing | nothing |
//! | a link comes up | In | In | taken | taken | hung up |
//! | a link goes | | | dials as the plan says; with none left, looks for the meeting | routes by what is left; with none left, Left | |
//! | a dial fails | | dials the next | dials the next | | |
//! | a plan is taken | | | connections and routes | routes | |
//! | time passes | | | reports; looks for whoever dropped out | reports; Left when nothing crosses it | |
//! | tracks, watching, its own sound and pictures | kept for later | kept for later | carried out | refused | refused |
//! | hand over, move, rebalance | refused | refused | carried out | refused | refused |
//!
//! And what only one phase has a use for is kept in that phase, so that no other can
//! come by it. Only a node on its way in,
//! or in, has a [`Dialler`]: one that is leaving cannot ask for a link, because it
//! has nothing to ask with. A node that has left is at its end; whoever would be in
//! a meeting again makes another node.

use super::leave::Leaving;
use super::seek::{Alone, Sought};
use super::{LOOK_AT_ONCE, LinkInfo, Output};
use palaver_proto::ParticipantId;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// Where a node stands with its meeting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Phase {
    /// Told nothing yet: it neither dials nor says anything.
    #[default]
    Idle,
    /// Told to join, and no link yet: it dials, and says nothing.
    Joining,
    /// It created the meeting, or has had a link: its control logic runs.
    In,
    /// Told to leave: it offers nothing and makes no link, and passes along what
    /// crosses it while the meeting is wired round it.
    Leaving,
    /// Gone: its links are closed, and it does nothing more. It may be stopped.
    Left,
}

/// A node's phase, with what it holds only in that phase.
pub(super) enum State {
    Idle,
    Joining(Dialler),
    In(Dialler),
    Leaving(Leaving),
    Left,
}

impl State {
    pub(super) const fn phase(&self) -> Phase {
        match self {
            Self::Idle => Phase::Idle,
            Self::Joining(_) => Phase::Joining,
            Self::In(_) => Phase::In,
            Self::Leaving(_) => Phase::Leaving,
            Self::Left => Phase::Left,
        }
    }

    /// Whether the control logic runs: the node is of a meeting, and says so.
    pub(super) const fn speaks(&self) -> bool {
        matches!(self, Self::In(_) | Self::Leaving(_))
    }

    pub(super) const fn dialler(&self) -> Option<&Dialler> {
        match self {
            Self::Joining(dialler) | Self::In(dialler) => Some(dialler),
            Self::Idle | Self::Leaving(_) | Self::Left => None,
        }
    }

    pub(super) const fn dialler_mut(&mut self) -> Option<&mut Dialler> {
        match self {
            Self::Joining(dialler) | Self::In(dialler) => Some(dialler),
            Self::Idle | Self::Leaving(_) | Self::Left => None,
        }
    }
}

/// What a dialler is shown of its node whenever it is asked anything.
pub(super) struct Seen<'a> {
    pub(super) me: &'a ParticipantId,
    pub(super) links: &'a BTreeMap<ParticipantId, LinkInfo>,
    pub(super) outputs: &'a mut VecDeque<Output>,
}

/// All that asking for links takes: only a node on its way in, or in, has one.
#[derive(Debug, Default)]
pub(super) struct Dialler {
    /// Dials asked for and not yet answered.
    pub(super) dialing: BTreeSet<ParticipantId>,
    /// Those a dial to whom failed.
    pub(super) unreachable: BTreeSet<ParticipantId>,
    /// Entry points given at join, not yet tried.
    pub(super) entry_points: VecDeque<ParticipantId>,
    /// The roster of the plan this node last carried out; and whoever dropped out of
    /// it lately, who is looked for.
    pub(super) roster_was: BTreeSet<ParticipantId>,
    pub(super) sought: BTreeMap<ParticipantId, Sought>,
    /// With no link and everyone tried: since when, and when they are all tried again.
    pub(super) alone: Option<Alone>,
}

impl Dialler {
    /// Ask for a link to `peer`, unless it is this node, one is held, or one is asked.
    pub(super) fn dial(&mut self, peer: ParticipantId, seen: &mut Seen<'_>) {
        if peer != *seen.me && !seen.links.contains_key(&peer) && self.dialing.insert(peer.clone())
        {
            seen.outputs.push_back(Output::Dial { peer });
        }
    }

    /// With no link, find a way in: dial the entry points given at join, then the
    /// members of the last plan seen (`roster`), up to [`LOOK_AT_ONCE`] of them at a
    /// time.
    ///
    /// Not one at a time: a dial that nobody answers takes seconds to give up, and a
    /// node cut off with some of the meeting may have known a dozen others before it
    /// comes to one that is on its own side. The first to answer is a way in; a link
    /// that comes of another is kept or let go as the plan says, as any is.
    pub(super) fn look(&mut self, roster: &[ParticipantId], seen: &mut Seen<'_>) {
        if !seen.links.is_empty() {
            return;
        }
        while self.dialing.len() < LOOK_AT_ONCE {
            let next = self.entry_points.pop_front().or_else(|| {
                let mut members = roster.iter();
                let free = members.find(|peer| {
                    *peer != seen.me
                        && !self.unreachable.contains(*peer)
                        && !self.dialing.contains(*peer)
                });
                free.cloned()
            });
            let Some(peer) = next else {
                return;
            };
            // An entry point that is this node itself, or being dialled already.
            if peer == *seen.me || self.dialing.contains(&peer) {
                continue;
            }
            self.dial(peer, seen);
        }
    }

    /// A dial gave up. Says whether what this node reports of whom it cannot reach
    /// has changed; `None` if no such dial was asked for.
    pub(super) fn failed(&mut self, peer: &ParticipantId) -> Option<bool> {
        if !self.dialing.remove(peer) {
            return None;
        }
        // A dial made looking for someone who dropped out says they are not there
        // yet, not that they are out of this node's reach.
        Some(!self.sought.contains_key(peer) && self.unreachable.insert(peer.clone()))
    }
}
