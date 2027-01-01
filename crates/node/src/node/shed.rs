//! Taking pictures from elsewhere, when a neighbour says it is to be sent less.
//!
//! A neighbour says in its word how much more it can send here, and below nought how
//! much less it has to ([`palaver_proto::Word::spare`]). It says how much; what is
//! taken from whom is for the node that takes to choose. So it moves one node's
//! pictures to another neighbour, waits for the word to follow, and moves another
//! while less is still asked: a few at once would be more than was asked, and every
//! neighbour of the one that is full is asked at the same moment.

use super::{Node, REFUSED_FOR, State};
use palaver_proto::{ParticipantId, Signer, Timestamp, Verifier};
use std::collections::BTreeSet;
use std::time::Duration;

/// How long after one node's pictures were moved the next are: what the neighbour
/// sends is told as a mean over seconds, and its word follows that.
pub const MOVE_EVERY: Duration = Duration::from_secs(4);
/// The least a node waits before it moves the first, and the steps by which some
/// wait longer, so that the neighbours of one node do not all move at once.
const MOVE_FIRST: Duration = Duration::from_millis(500);
const MOVE_STEP: Duration = Duration::from_millis(100);
const MOVE_STEPS: u32 = 20;

impl<S: Signer, V: Verifier + Clone> Node<S, V> {
    /// The neighbours that say they have nothing spare to send here.
    pub(super) fn none_spare(&self) -> BTreeSet<ParticipantId> {
        let spares = self.khef.spares();
        let none = spares.filter(|(_, spare)| spare.is_some_and(|spare| spare <= 0));
        none.map(|(peer, _)| peer.clone()).collect()
    }

    /// `from` has said anew how it stands. While it is to be sent less, pictures
    /// taken from it are moved elsewhere, the first in a moment.
    pub(super) fn heard(&mut self, from: ParticipantId, now: Timestamp) {
        let mut spares = self.khef.spares();
        let less = spares.any(|(peer, spare)| *peer == from && spare.is_some_and(|s| s < 0));
        if less {
            let first = now.saturating_add(self.wait_before(&from));
            self.moving.entry(from).or_insert(first);
        } else {
            self.moving.remove(&from);
        }
    }

    /// How long this node waits before it moves the first away from `from`: not the
    /// same for every neighbour of it, and the same each time for this one.
    fn wait_before(&self, from: &ParticipantId) -> Duration {
        let bytes = self.control.me().as_bytes().iter().chain(from.as_bytes());
        let sum = bytes.fold(0u32, |sum, byte| sum.wrapping_add(u32::from(*byte)));
        MOVE_FIRST.saturating_add(MOVE_STEP.saturating_mul(sum % MOVE_STEPS))
    }

    /// When pictures are next to be moved, if any are.
    pub(super) fn move_wake(&self) -> Option<Timestamp> {
        self.moving.values().min().copied()
    }

    /// Move what is due to be moved: one node's pictures from each neighbour that
    /// still asks to be sent less.
    pub(super) fn move_due(&mut self, now: Timestamp) {
        self.moving.retain(|from, _| self.links.contains_key(from));
        let due = self.moving.iter().filter(|(_, at)| **at <= now);
        let due: Vec<ParticipantId> = due.map(|(from, _)| from.clone()).collect();
        for from in due {
            self.move_one(&from, now);
            self.moving.insert(from, now.saturating_add(MOVE_EVERY));
        }
    }

    /// Take the pictures of one node that come by `from` by another neighbour, if
    /// there is a node whose pictures can be: by one that has something spare.
    /// `from` is not asked for them again for a while, and the way then holds.
    fn move_one(&mut self, from: &ParticipantId, now: Timestamp) -> bool {
        if !matches!(self.state, State::In(_)) {
            return false;
        }
        let me = self.control.me().clone();
        let Some(links) = self
            .control
            .plan()
            .map(|plan| self.links_for_pictures(plan, &me))
        else {
            return false;
        };
        let ways = self.khef.video_ways();
        let taken = ways.iter();
        let taken = taken.filter(|way| !way.own && way.from.as_ref() == Some(from));
        let taken: BTreeSet<u64> = taken.map(|way| way.alias).collect();
        let tracks = self.video_tracks.iter();
        let whose = tracks.filter(|track| taken.contains(&track.alias));
        let whose: BTreeSet<ParticipantId> = whose.map(|t| t.participant.clone()).collect();
        let none_spare = self.none_spare();
        let until = now.saturating_add(REFUSED_FOR);
        for whose in whose {
            let key = (whose.clone(), from.clone());
            let before = self.refused.insert(key.clone(), until);
            let (hops, _) = self.first_hops(&links, &me, &self.avoided);
            // By one that has something spare, and does not take them from here: two
            // that are told at once to take less would else each ask the other.
            let fit = |by: &ParticipantId| {
                let mut sent = ways.iter().filter(|way| taken.contains(&way.alias));
                by != from && !none_spare.contains(by) && !sent.any(|way| way.to.contains(by))
            };
            if hops.get(&whose).is_some_and(fit) {
                self.counters.video_moved = self.counters.video_moved.saturating_add(1);
                self.routed = None;
                self.route(now);
                return true;
            }
            // Nowhere better: it goes on coming from where it does.
            match before {
                Some(before) => self.refused.insert(key, before),
                None => self.refused.remove(&key),
            };
        }
        false
    }
}
