//! Looking for those who dropped out of the meeting.
//!
//! A meeting cut in two becomes two meetings, each with its conductor, and neither
//! half has a link to the other: nothing would ever bring them together again. So a
//! node remembers, for a while, whoever was in the roster it followed and is not any
//! more, and a few of each piece go on dialling them. A link made that way is in
//! neither plan; over it the two conductors hear of each other, and one of them
//! claims the meeting whole (see the control logic).
//!
//! Who dials: whoever conducts and its successors, which every piece of two or more
//! has, go on dialling, less and less often. Not everyone: in a large meeting that
//! is a crowd of dials at whoever is gone. But those few may be the very ones that
//! cannot get through (they are behind the same router, say) where another could.
//! So everyone else tries each of the missing once, a few seconds on and each in
//! its turn: whoever alone has a way across finds it.
//!
//! A node with no link at all dials on its own account, as it always has; here it
//! is made to try again once it has tried everyone.
//!
//! Nothing is kept of anyone but for these two minutes, and nothing of a node that
//! comes back as someone new.

use super::Node;
use palaver_proto::{ParticipantId, Signer, Timestamp, Verifier};
use std::collections::BTreeSet;
use std::time::Duration;

/// How long someone who dropped out of the roster is looked for.
pub const SEEK_FOR: Duration = Duration::from_mins(2);
/// How long after they dropped out they are first dialled, and after a dial that
/// failed the next is made: this, doubled at each, up to [`SEEK_MOST`].
pub const SEEK_FIRST: Duration = Duration::from_secs(1);
pub const SEEK_MOST: Duration = Duration::from_secs(30);
/// How long after someone dropped out the first of those who try only once does,
/// and how long after it each of the others in its turn, by its place in the roster.
pub const SEEK_ONCE_AFTER: Duration = Duration::from_secs(5);
pub const SEEK_ONCE_STEP: Duration = Duration::from_millis(500);

/// Someone looked for.
#[derive(Debug, Clone, Copy)]
pub(super) struct Sought {
    /// Since when.
    since: Timestamp,
    /// How many dials have been made, and when the next may be.
    tries: u32,
    next: Timestamp,
    /// When this node, if it is not one of those that go on dialling, tries once.
    once: Timestamp,
}

impl Sought {
    /// When the next dial is due, of a node that goes on dialling (`keeps_on`) or of
    /// one that tries once: for which there is none after the first.
    const fn due(&self, keeps_on: bool) -> Timestamp {
        if keeps_on {
            self.next
        } else if self.tries == 0 {
            self.once
        } else {
            Timestamp::from_micros(u64::MAX)
        }
    }
}

/// A node with no link, which has tried everyone of the last plan it saw.
#[derive(Debug, Clone, Copy)]
pub(super) struct Alone {
    /// Since when it has had nobody left to try.
    since: Timestamp,
    /// How often it has tried them all again, and when it next does.
    tries: u32,
    next: Timestamp,
}

/// How long to wait before dial number `tries` (from nought).
fn wait(tries: u32) -> Duration {
    let doubled = SEEK_FIRST.saturating_mul(1_u32.checked_shl(tries).unwrap_or(u32::MAX));
    doubled.min(SEEK_MOST)
}

impl<S: Signer, V: Verifier + Clone> Node<S, V> {
    /// The roster this node follows is `roster` now: whoever was in the one before and
    /// is not in this is looked for, and whoever is in this is found.
    pub(super) fn note_roster(&mut self, roster: &BTreeSet<ParticipantId>, now: Timestamp) {
        if *roster == self.roster_was {
            return;
        }
        // Whoever goes on dialling begins at once; the rest, each in its turn.
        let place = self
            .roster_was
            .iter()
            .position(|id| id == self.control.me());
        let turn = u32::try_from(place.unwrap_or(0)).unwrap_or(u32::MAX);
        let first = Sought {
            since: now,
            tries: 0,
            next: now.saturating_add(SEEK_FIRST),
            once: now
                .saturating_add(SEEK_ONCE_AFTER)
                .saturating_add(SEEK_ONCE_STEP.saturating_mul(turn)),
        };
        for gone in self.roster_was.difference(roster) {
            if gone != self.control.me() && !self.said_leaving(gone) {
                self.sought.entry(gone.clone()).or_insert(first);
            }
        }
        self.sought.retain(|id, _| !roster.contains(id));
        // Whoever is in the roster again was out of reach when a dial to them failed,
        // if one did: that they could not be reached then says nothing of now.
        let back: Vec<&ParticipantId> = roster.difference(&self.roster_was).collect();
        let before = self.unreachable.len();
        self.unreachable.retain(|id| !back.contains(&id));
        let forgiven = self.unreachable.len() != before;
        self.roster_was.clone_from(roster);
        if forgiven {
            self.refresh_view();
        }
    }

    /// Whether `peer` said, in the last report this node has of it, that it was leaving.
    fn said_leaving(&self, peer: &ParticipantId) -> bool {
        self.control
            .report_of(peer)
            .is_some_and(|report| report.leaving)
    }

    /// Whether this node is one of those that dial for its piece of the meeting; or
    /// has no link at all, and is all there is of its piece.
    #[must_use]
    pub fn seeks(&self) -> bool {
        self.links.is_empty()
            || self.control.is_conductor()
            || self
                .control
                .plan()
                .is_some_and(|plan| plan.successors.contains(self.control.me()))
    }

    /// Dial whoever is looked for and due, if this node is one of those that do; and
    /// with no link at all and everyone tried, begin again.
    pub(super) fn seek(&mut self, now: Timestamp) {
        if self.leaving.is_some() {
            return;
        }
        // Whoever said it was leaving is not looked for, though the plan that left
        // it out came before its saying so did.
        let said: Vec<ParticipantId> = self
            .sought
            .keys()
            .filter(|id| self.said_leaving(id))
            .cloned()
            .collect();
        for id in said {
            self.sought.remove(&id);
        }
        self.sought
            .retain(|_, sought| now.saturating_since(sought.since) < SEEK_FOR);
        let keeps_on = self.seeks();
        let due: Vec<ParticipantId> = self
            .sought
            .iter()
            .filter(|(id, sought)| {
                sought.due(keeps_on) <= now
                    && !self.links.contains_key(*id)
                    && !self.dialing.contains(*id)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in due {
            if let Some(sought) = self.sought.get_mut(&id) {
                sought.tries = sought.tries.saturating_add(1);
                sought.next = now.saturating_add(wait(sought.tries));
            }
            self.dial(id);
        }
        self.seek_alone(now);
    }

    /// With no link, no dial under way and everyone of the last plan tried in vain:
    /// after a while, try them all again; and so on for as long as anyone is
    /// looked for.
    fn seek_alone(&mut self, now: Timestamp) {
        if !self.links.is_empty() {
            self.alone = None;
            return;
        }
        let idle = self.started
            && self.dialing.is_empty()
            && self.entry_points.is_empty()
            && self.roster_was.len() > 1;
        if !idle {
            return;
        }
        match self.alone {
            None => {
                self.alone = Some(Alone {
                    since: now,
                    tries: 0,
                    next: now.saturating_add(wait(0)),
                });
            }
            Some(alone) if now.saturating_since(alone.since) >= SEEK_FOR => {}
            Some(alone) if alone.next <= now => {
                let tries = alone.tries.saturating_add(1);
                self.alone = Some(Alone {
                    tries,
                    next: now.saturating_add(wait(tries)),
                    ..alone
                });
                self.unreachable.clear();
                self.refresh_view();
                self.look_for_the_meeting();
            }
            Some(_) => {}
        }
    }

    /// Whether a dial to `peer` that failed was one made looking for it: such a peer
    /// is not held to be out of this node's reach, only not there yet.
    pub(super) fn was_sought(&self, peer: &ParticipantId) -> bool {
        self.sought.contains_key(peer)
    }

    /// When [`Node::seek`] next has something to do.
    pub(super) fn seek_wake(&self) -> Option<Timestamp> {
        if self.leaving.is_some() {
            return None;
        }
        let keeps_on = self.seeks();
        let dials = self
            .sought
            .iter()
            .filter(|(id, _)| !self.links.contains_key(*id) && !self.dialing.contains(*id))
            .map(|(_, sought)| sought.due(keeps_on))
            .filter(|due| *due != Timestamp::from_micros(u64::MAX))
            .min();
        let alone = self
            .alone
            .filter(|alone| alone.next.saturating_since(alone.since) < SEEK_FOR)
            .map(|alone| alone.next);
        match (dials, alone) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Who this node is looking for.
    pub fn sought(&self) -> Vec<ParticipantId> {
        self.sought.keys().cloned().collect()
    }
}
