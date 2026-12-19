//! Leaving a meeting, and taking nothing from those who stay.
//!
//! A node that simply went would be missed: whatever crossed it is lost until the
//! meeting is wired round it, and it is looked for for two minutes after. So a node
//! that leaves says so first, in its report, and stays a little while as a khef only.
//! It offers nothing more of its own and watches nothing. The conductor takes it out
//! of the roster at once and wires the others round it.
//!
//! Most go as soon as their word is out. Sound goes round by every link, so the
//! others are joined without the one that leaves, unless it is all that joins two of
//! them; and pictures cross it only if a neighbour asked it for someone else's. A
//! node that either is true of stays until a plan names no link of its any more:
//! by then the meeting is wired round it and the pictures come another way.
//!
//! A conductor hands over first (see the control logic). Nobody looks for a node
//! that said it was leaving.

use super::Node;
use super::state::State;
use palaver_proto::{Edge, ParticipantId, Signer, Timestamp, Verifier};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// How long a node that leaves stays after the plan has no more use for it.
///
/// What was on its way across it when the plan came is delivered, and a picture
/// that came by it is taken up from where it comes now.
pub const LEAVE_GRACE: Duration = Duration::from_secs(1);
/// How long a node that nothing crosses stays: long enough for its report to be sent
/// and to cross its links.
pub const LEAVE_WORD: Duration = Duration::from_millis(500);
/// The longest a node that leaves stays, whatever the plan says.
pub const LEAVE_MOST: Duration = Duration::from_secs(3);

/// What a node on its way out keeps.
#[derive(Debug, Clone, Copy)]
pub(super) struct Leaving {
    /// Since when.
    since: Timestamp,
    /// When it may go, if the plan has no use for it as things stand.
    free_at: Option<Timestamp>,
}

impl<S: Signer, V: Verifier + Clone> Node<S, V> {
    /// Leave the meeting. A node that is in one offers no track and watches none from
    /// now on, and makes no link; it goes on passing along what crosses it until the
    /// meeting is wired round it, and then closes its links and has left
    /// ([`Node::phase`]). One that was never in has left at once.
    pub fn leave(&mut self, now: Timestamp) {
        match self.state {
            State::Leaving(_) | State::Left => return,
            // Never of the meeting: there is nobody to tell, and nothing to pass along.
            State::Idle | State::Joining(_) => return self.go(now),
            State::In(_) => {}
        }
        self.state = State::Leaving(Leaving {
            since: now,
            free_at: None,
        });
        self.tracks.clear();
        for alias in core::mem::take(&mut self.watching) {
            self.khef.unwatch(alias, now);
        }
        self.control.leave(now);
        self.refresh_view();
        self.service(now);
    }

    /// How long this node is to stay from when things came to stand as they do, if
    /// the plan has no use for it; `None` if it has.
    ///
    /// It has none of a node with no link. Nor, when another conducts, of one that
    /// nothing crosses: its neighbours are joined by the links that carry sound
    /// without it, and it passes no pictures on. Such a one stays only until its word
    /// is out. Nor of one the plan neither lists nor names a link of: the meeting is
    /// wired round it.
    fn free_after(&self) -> Option<Duration> {
        if self.links.is_empty() {
            return Some(Duration::ZERO);
        }
        if self.control.is_conductor() {
            return None;
        }
        let Some(plan) = self.control.plan() else {
            return Some(LEAVE_GRACE);
        };
        let me = self.control.me();
        let sound: Vec<&Edge> = plan
            .audio_overlay
            .iter()
            .chain(&plan.audio_retiring)
            .collect();
        let named = sound.iter().any(|edge| edge.0 == *me || edge.1 == *me);
        if named || plan.member(me, &self.verifier).is_some() {
            let crossed = self.khef.passes_pictures_on() || Self::alone_joins(&sound, me);
            return (!crossed).then_some(LEAVE_WORD);
        }
        Self::planned_peers(plan, me)
            .is_empty()
            .then_some(LEAVE_GRACE)
    }

    /// Whether `me` is all that joins two of its neighbours by the links `sound`: with
    /// it gone, one of them could not be reached from another.
    fn alone_joins(sound: &[&Edge], me: &ParticipantId) -> bool {
        let mut beside: BTreeMap<&ParticipantId, Vec<&ParticipantId>> = BTreeMap::new();
        let mut mine: BTreeSet<&ParticipantId> = BTreeSet::new();
        for Edge(a, b) in sound.iter().copied() {
            if a == me {
                mine.insert(b);
            } else if b == me {
                mine.insert(a);
            } else {
                beside.entry(a).or_default().push(b);
                beside.entry(b).or_default().push(a);
            }
        }
        let Some(first) = mine.first().copied() else {
            return false;
        };
        let mut reached = BTreeSet::from([first]);
        let mut todo = vec![first];
        while let Some(at) = todo.pop() {
            for next in beside.get(at).into_iter().flatten() {
                if reached.insert(*next) {
                    todo.push(*next);
                }
            }
        }
        !mine.iter().all(|neighbour| reached.contains(neighbour))
    }

    /// See whether a node that is leaving may go yet, and go if it may.
    pub(super) fn note_leaving(&mut self, now: Timestamp) {
        let free = self.free_after();
        let State::Leaving(leaving) = &mut self.state else {
            return;
        };
        // From when it was first free, and the sooner if less is asked now.
        leaving.free_at = free.map(|after| {
            let at = now.saturating_add(after);
            leaving.free_at.map_or(at, |was| was.min(at))
        });
        let waited = leaving.free_at.is_some_and(|at| at <= now);
        if waited || now.saturating_since(leaving.since) >= LEAVE_MOST {
            self.go(now);
        }
    }

    /// Close every link, and have left: nothing is done after.
    fn go(&mut self, now: Timestamp) {
        let peers: Vec<ParticipantId> = self.links.keys().cloned().collect();
        for peer in peers {
            self.khef.link_down(&peer, now);
            self.outputs.push_back(super::Output::Hangup { peer });
        }
        self.links.clear();
        self.state = State::Left;
    }

    /// When [`Node::note_leaving`] next has something to find.
    pub(super) fn leave_wake(&self) -> Option<Timestamp> {
        let State::Leaving(leaving) = &self.state else {
            return None;
        };
        let most = leaving.since.saturating_add(LEAVE_MOST);
        Some(leaving.free_at.map_or(most, |free| free.min(most)))
    }
}
