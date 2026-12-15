//! Leaving a meeting, and taking nothing from those who stay.
//!
//! A node that simply went would be missed: whatever crossed it is lost until the
//! meeting is wired round it, and it is looked for for two minutes after. So a node
//! that leaves says so first, in its report, and stays a little while as a khef only.
//! It offers nothing more of its own and watches nothing. The conductor takes it out
//! of the roster at once and wires the others round it; the links of the tree that
//! cross it go on carrying audio until what replaces them does, as for any change of
//! wiring. When a plan names no link of its any more, it goes. Someone at the edge
//! of the tree, whom nothing crosses, goes as soon as its word is out.
//!
//! A conductor hands over first (see the control logic). Nobody looks for a node
//! that said it was leaving.

use super::Node;
use palaver_proto::{Signer, Timestamp, Verifier};
use std::time::Duration;

/// How long a node that leaves stays after the plan has no more use for it.
///
/// What was on its way across it when the plan came is delivered, and a picture
/// that came by it is taken up from where it comes now.
pub const LEAVE_GRACE: Duration = Duration::from_secs(1);
/// How long a node at the edge of the tree, which carries for nobody, stays: long
/// enough for its report to be sent and to cross its links.
pub const LEAVE_WORD: Duration = Duration::from_millis(500);
/// The longest a node that leaves stays, whatever the plan says.
pub const LEAVE_MOST: Duration = Duration::from_secs(3);

/// A node on its way out.
#[derive(Debug, Clone, Copy)]
pub(super) struct Leaving {
    /// Since when.
    since: Timestamp,
    /// When it may go, if the plan has no use for it as things stand.
    free_at: Option<Timestamp>,
    /// It may go.
    left: bool,
}

impl<S: Signer, V: Verifier + Clone> Node<S, V> {
    /// Leave the meeting. The node offers no track and watches none from now on, and
    /// dials nobody; it goes on passing along what crosses it until
    /// [`Node::has_left`], when the caller closes its connections.
    pub fn leave(&mut self, now: Timestamp) {
        if self.leaving.is_some() {
            return;
        }
        self.leaving = Some(Leaving {
            since: now,
            free_at: None,
            left: false,
        });
        self.tracks.clear();
        for alias in core::mem::take(&mut self.watching) {
            self.khef.unwatch(alias, now);
        }
        self.entry_points.clear();
        self.sought.clear();
        self.alone = None;
        self.control.leave(now);
        self.refresh_view();
        self.service(now);
    }

    /// Whether this node is leaving, or has left.
    #[must_use]
    pub const fn is_leaving(&self) -> bool {
        self.leaving.is_some()
    }

    /// Whether this node, which is leaving, may go: the meeting is wired round it,
    /// or it has waited as long as it will.
    #[must_use]
    pub fn has_left(&self) -> bool {
        self.leaving.is_some_and(|leaving| leaving.left)
    }

    /// How long this node is to stay from when things came to stand as they do, if
    /// the plan has no use for it; `None` if it has.
    ///
    /// It has none of a node with no link. Nor, when another conducts, of one that
    /// holds at most one link that carries audio, of the tree or on its way out of
    /// it: nothing crosses it, and it stays only until its word is out. Nor of one
    /// the plan neither lists nor names a link of: the meeting is wired round it.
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
        let carrying = plan.audio_overlay.iter().chain(&plan.audio_retiring);
        let mine = carrying.filter(|edge| edge.0 == *me || edge.1 == *me);
        let mine = mine.count();
        if mine > 0 || plan.member(me, &self.verifier).is_some() {
            return (mine <= 1).then_some(LEAVE_WORD);
        }
        Self::planned_peers(plan, me)
            .is_empty()
            .then_some(LEAVE_GRACE)
    }

    /// See whether a node that is leaving may go yet.
    pub(super) fn note_leaving(&mut self, now: Timestamp) {
        let free = self.free_after();
        let Some(leaving) = &mut self.leaving else {
            return;
        };
        // From when it was first free, and the sooner if less is asked now.
        leaving.free_at = free.map(|after| {
            let at = now.saturating_add(after);
            leaving.free_at.map_or(at, |was| was.min(at))
        });
        let waited = leaving.free_at.is_some_and(|at| at <= now);
        if waited || now.saturating_since(leaving.since) >= LEAVE_MOST {
            leaving.left = true;
        }
    }

    /// When [`Node::note_leaving`] next has something to find.
    pub(super) fn leave_wake(&self) -> Option<Timestamp> {
        let leaving = self.leaving.filter(|leaving| !leaving.left)?;
        let most = leaving.since.saturating_add(LEAVE_MOST);
        Some(leaving.free_at.map_or(most, |free| free.min(most)))
    }
}
