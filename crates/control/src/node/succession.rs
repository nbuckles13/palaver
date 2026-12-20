//! Who conducts when the conductor goes, or two nodes each take themselves for it.
//!
//! Three rules, none of which needs two nodes to agree on anything beforehand:
//!
//! - A node takes a plan of a later term than the one it holds if the plan lists it,
//!   whoever conducts it; within a term, only a later plan of the same conductor.
//! - A node claims the term after the highest it has heard of, with everyone it can
//!   reach in the roster: when the conductor names it heir, when the conductor has been
//!   out of reach for its wait, or when it conducts and someone in reach conducts too.
//! - A conductor that takes another's plan conducts no more.
//!
//! The successors in the plan, and the roster after them, only order the waits, so
//! that one node claims and the others hear of it before their own wait is out. Nodes
//! that order themselves differently, having held different plans when the conductor
//! went, may both claim: then each sees the other in the reports, and one claims again
//! above both.

use super::{Conducting, Node};
use palaver_proto::{ParticipantId, Plan, Signer, Timestamp, Verifier};
use palaver_topology::ReportedLink;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// How long the conductor must be out of reach before the first in line claims its
/// place: a link that drops and comes straight back is not a conductor lost.
pub const CLAIM_WAIT: Duration = Duration::from_millis(500);
/// How much longer each one further down the line waits, for each still in reach ahead
/// of it.
pub const CLAIM_STEP: Duration = Duration::from_secs(1);
/// How long a node the plan does not list waits, with nobody the plan does list in
/// reach, before it claims: long enough for a joiner to have been taken in.
pub const UNLISTED_WAIT: Duration = Duration::from_secs(5);
/// How long two conductors must have been in reach of each other before the one more
/// follow claims above both; and how long the other waits before it does so itself.
pub const RIVAL_WAIT: Duration = Duration::from_secs(1);
pub const RIVAL_PATIENCE: Duration = Duration::from_secs(3);
/// How long a conductor that hands over waits for its heir before it carries on.
pub const HAND_OVER_PATIENCE: Duration = Duration::from_secs(3);
/// How many successors a plan names.
pub const SUCCESSORS: usize = 2;
/// The least time between two changes of successor made only because another member
/// would do better.
pub const SUCCESSOR_REST: Duration = Duration::from_secs(30);

/// The members of `plan` in the order they would take over: its successors, then the
/// rest of its roster by id. Its conductor is not among them.
fn line(plan: &Plan, verifier: &impl Verifier) -> Vec<ParticipantId> {
    let mut line: Vec<ParticipantId> = Vec::new();
    let mut rest: Vec<ParticipantId> = plan
        .roster
        .iter()
        .map(|member| verifier.participant_id(&member.key))
        .collect();
    rest.sort();
    for id in plan.successors.iter().chain(&rest) {
        if *id != plan.conductor && !line.contains(id) {
            line.push(id.clone());
        }
    }
    line
}

/// How many changes of conductor a node remembers: the latest.
pub const SUCCESSIONS_KEPT: usize = 32;

/// How one conductor came to follow another, as a node that followed both saw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Passing {
    /// The one before asked the one after to conduct, and is still of the meeting.
    HandedOver,
    /// The one before is gone from the meeting: the one after took over.
    Lost,
    /// Neither: two pieces of a meeting, each with its conductor, became one.
    Joined,
}

/// A change of conductor that this node followed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Succession {
    pub from: ParticipantId,
    pub to: ParticipantId,
    pub how: Passing,
    /// The term that began with it.
    pub term: u32,
}

impl<S: Signer, V: Verifier> Node<S, V> {
    /// As conductor: hand over to the first successor, which takes the next term as
    /// soon as it has the plan that says so. Says who; `None` if this node does not
    /// conduct, is handing over already, or has no successor in reach.
    pub fn hand_over(&mut self, now: Timestamp) -> Option<ParticipantId> {
        self.stirred = true;
        let heir = self.plan.as_ref()?.successors.first()?.clone();
        if !self.reachable(now).contains(&heir) {
            return None;
        }
        let conducting = self.conducting.as_mut()?;
        if conducting.handing.is_some() {
            return None;
        }
        conducting.handing = Some(now);
        conducting.stale = true;
        Some(heir)
    }

    /// Look at who conducts, and claim the next term if it falls to this node.
    ///
    /// Who is in reach is worked out again only when something it is judged by has
    /// changed: most polls follow a report that says what the last one said.
    pub(super) fn poll_succession(&mut self, now: Timestamp) {
        if core::mem::replace(&mut self.unjudged, false) {
            self.claim_at = if self.conducting.is_some() {
                self.watch_rivals(now)
            } else {
                self.watch_conductor(now)
            };
        }
        if self.claim_at.is_some_and(|at| at <= now) {
            self.claim(now);
        }
    }

    /// As a member: when to claim the conductor's place, if it is out of reach or has
    /// named this node its heir.
    fn watch_conductor(&mut self, now: Timestamp) -> Option<Timestamp> {
        // Whoever is leaving takes nobody's place.
        if self.is_leaving() {
            return None;
        }
        let held = self.plan.as_ref()?;
        // A member claims. A joiner not yet in the roster has no reports to judge by,
        // and would take a conductor it has not heard of yet for one that is gone:
        // it claims only when nobody the plan lists is in reach at all.
        if held.member(&self.me, &self.verifier).is_none() {
            return self.watch_as_unlisted(now);
        }
        if held.handing_over && held.successors.first() == Some(&self.me) {
            return Some(now);
        }
        let reachable = self.reachable(now);
        if held.conductor == self.me || reachable.contains(&held.conductor) {
            self.conductor_lost = None;
            return None;
        }
        let ahead = line(held, &self.verifier)
            .iter()
            .take_while(|id| **id != self.me)
            .filter(|id| reachable.contains(*id))
            .count();
        let ahead = u32::try_from(ahead).unwrap_or(u32::MAX);
        let since = *self.conductor_lost.get_or_insert(now);
        // A node that reaches nobody has no meeting to conduct: it goes on looking
        // for the one it was in.
        if reachable.is_empty() {
            return None;
        }
        let wait = CLAIM_WAIT.saturating_add(CLAIM_STEP.saturating_mul(ahead));
        Some(since.saturating_add(wait))
    }

    /// As a node the plan it holds does not list: when to claim, if the plan is one
    /// nobody is left of.
    ///
    /// A node cut off as a plan that left it out reached it, or one that joined
    /// through such a node, follows a conductor it cannot reach; and where the
    /// conductor and everyone the plan lists are gone for good, nobody who could
    /// claim is left. So with someone in reach, and neither the conductor nor anyone
    /// of the roster among them for [`UNLISTED_WAIT`], it claims: those with lower
    /// ids in reach first, each a step apart.
    fn watch_as_unlisted(&mut self, now: Timestamp) -> Option<Timestamp> {
        let held = self.plan.as_ref()?;
        let reachable = self.reachable(now);
        let listed =
            |id: &ParticipantId| *id == held.conductor || held.member(id, &self.verifier).is_some();
        if reachable.is_empty() || reachable.iter().any(listed) {
            self.conductor_lost = None;
            return None;
        }
        let ahead = reachable.iter().filter(|id| **id < self.me).count();
        let ahead = u32::try_from(ahead).unwrap_or(u32::MAX);
        let since = *self.conductor_lost.get_or_insert(now);
        let wait = UNLISTED_WAIT.saturating_add(CLAIM_STEP.saturating_mul(ahead));
        Some(since.saturating_add(wait))
    }

    /// As conductor: when to claim above another conductor in reach, if there is one.
    ///
    /// Whoever more follow claims first, with everyone in its roster; the other only
    /// if that brings nothing.
    fn watch_rivals(&mut self, now: Timestamp) -> Option<Timestamp> {
        if self.is_leaving() {
            return None;
        }
        let reachable = self.reachable(now);
        let follows: BTreeMap<&ParticipantId, &ParticipantId> = self
            .fresh(now)
            .filter(|(id, _)| reachable.contains(*id))
            .filter_map(|(id, report)| Some((id, report.follows.as_ref()?)))
            .collect();
        let following = |who: &ParticipantId| follows.values().filter(|led| **led == who).count();
        // This node's own report is not among those it keeps.
        let mine = following(&self.me).saturating_add(1);
        let rivals: Vec<&ParticipantId> = follows
            .iter()
            .filter(|(id, led)| id == led)
            .map(|(id, _)| *id)
            .collect();
        if rivals.is_empty() {
            self.rival_since = None;
            return None;
        }
        let outranked = rivals.iter().any(|rival| {
            let theirs = following(rival);
            theirs > mine || (theirs == mine && **rival < self.me)
        });
        let wait = if outranked {
            RIVAL_PATIENCE
        } else {
            RIVAL_WAIT
        };
        let since = *self.rival_since.get_or_insert(now);
        Some(since.saturating_add(wait))
    }

    /// Remember that the conductor of `next`, about to be adopted, is not that of the
    /// plan held.
    pub(super) fn note_succession(&mut self, next: &Plan) {
        let Some(held) = &self.plan else {
            return;
        };
        if held.conductor == next.conductor {
            return;
        }
        let still_here = next
            .roster
            .iter()
            .any(|member| self.verifier.participant_id(&member.key) == held.conductor);
        let how = if !still_here {
            Passing::Lost
        } else if held.handing_over {
            Passing::HandedOver
        } else {
            Passing::Joined
        };
        if self.successions.len() == SUCCESSIONS_KEPT {
            self.successions.remove(0);
        }
        self.successions.push(Succession {
            from: held.conductor.clone(),
            to: next.conductor.clone(),
            how,
            term: next.stamp.term,
        });
        self.succeeded += 1;
    }

    /// The changes of conductor this node has followed: how many there have been,
    /// and the latest of them, oldest first.
    pub fn successions(&self) -> (u64, &[Succession]) {
        (self.succeeded, &self.successions)
    }

    /// Conduct the term after the highest heard of. The plan comes from the next poll.
    fn claim(&mut self, now: Timestamp) {
        let heard = self
            .fresh(now)
            .filter_map(|(_, report)| report.applied_plan)
            .map(|stamp| stamp.term);
        let held = self.plan.as_ref().map(|held| held.stamp.term);
        let Some(term) = heard.chain(held).max().and_then(|term| term.checked_add(1)) else {
            return;
        };
        if self.conducting.is_none() {
            // What a conductor keeps is of no use from a term long over.
            self.connected.clear();
            self.lost.clear();
            self.quiet.clear();
            self.barred.clear();
            self.nudge = None;
            self.ceiling_asked = None;
        }
        self.conducting = Some(Conducting {
            term,
            stale: true,
            handing: None,
            swapped: None,
        });
        self.conductor_lost = None;
        self.rival_since = None;
        self.claim_at = None;
        self.unjudged = true;
    }

    /// Whether a plan drafted for `term` begins that term: it is a claim, and lists
    /// everyone in reach, whoever they follow.
    pub(super) fn begins_term(&self, term: u32) -> bool {
        self.plan
            .as_ref()
            .is_none_or(|held| held.stamp.term != term || held.conductor != self.me)
    }

    /// Whether `id`, who says it follows `led`, is another conductor's to plan for:
    /// someone not of this node's meeting yet, whose conductor is in reach and still
    /// conducts (it says it follows itself). The two meetings are made one by a claim,
    /// not by taking the other's members one by one. Someone who follows a conductor
    /// that has since taken another's plan follows nobody: it is taken in as any
    /// newcomer is.
    pub(super) fn is_anothers(
        &self,
        id: &ParticipantId,
        led: Option<&ParticipantId>,
        present: &[ParticipantId],
    ) -> bool {
        let Some(led) = led.filter(|led| **led != self.me) else {
            return false;
        };
        let mine = self
            .plan
            .as_ref()
            .is_some_and(|held| held.member(id, &self.verifier).is_some());
        let conducts = led == id
            || (present.contains(led)
                && self
                    .reports
                    .get(led)
                    .is_some_and(|heard| heard.report.follows.as_ref() == Some(led)));
        !mine && conducts
    }

    /// The successors for a plan whose roster is `members`, joined by the `links` that
    /// are up.
    ///
    /// Those of the plan held stay while they are here; an empty place goes to whoever
    /// has the most links up. So the second to join is the first successor. And, no
    /// more often than every [`SUCCESSOR_REST`], whoever has fewest links of them
    /// gives way to someone with more.
    pub(super) fn successors(
        &self,
        members: &[ParticipantId],
        links: &[ReportedLink],
        now: Timestamp,
    ) -> Vec<ParticipantId> {
        let mut degree: BTreeMap<&ParticipantId, usize> = BTreeMap::new();
        for link in links {
            let had = degree.entry(&link.from).or_default();
            *had = had.saturating_add(1);
        }
        let links = |id: &ParticipantId| degree.get(id).copied().unwrap_or(0);
        let here: BTreeSet<&ParticipantId> = members.iter().filter(|id| **id != self.me).collect();
        let mut list: Vec<ParticipantId> = Vec::new();
        for id in self.plan.iter().flat_map(|held| &held.successors) {
            if here.contains(id) && !list.contains(id) && list.len() < SUCCESSORS {
                list.push(id.clone());
            }
        }
        let mut others: Vec<&ParticipantId> = here
            .iter()
            .copied()
            .filter(|id| !list.contains(id))
            .collect();
        others.sort_by_key(|id| (core::cmp::Reverse(links(id)), *id));
        let mut others = others.into_iter();
        while list.len() < SUCCESSORS {
            let Some(id) = others.next() else {
                return list;
            };
            list.push(id.clone());
        }
        let settled = self.conducting.is_none_or(|conducting| {
            conducting.handing.is_none()
                && conducting
                    .swapped
                    .is_none_or(|at| now.saturating_since(at) >= SUCCESSOR_REST)
        });
        let fewest = (0..list.len())
            .rev()
            .min_by_key(|at| list.get(*at).map(links));
        if let (true, Some(better), Some(fewest)) = (settled, others.next(), fewest)
            && let Some(place) = list.get_mut(fewest)
            && links(better) > links(place)
        {
            *place = better.clone();
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Config, LocalView, Output};
    use super::*;
    use palaver_proto::sign::fake::{FakeIdentity, FakeVerifier};
    use palaver_proto::{Link, MeetingTag, Redacted};

    type Member = Node<FakeIdentity, FakeVerifier>;

    fn id_of(seed: u8) -> ParticipantId {
        FakeVerifier.participant_id(&FakeIdentity(seed).public_key())
    }

    /// Control nodes joined by links that the test makes and breaks. Whatever a node
    /// publishes reaches every node joined to it by a chain of links, at once; and
    /// the latest of what each published reaches whoever is joined to it later, as a
    /// khef gives a new neighbour the latest of every control track.
    struct Net {
        nodes: BTreeMap<u8, Member>,
        links: BTreeSet<(u8, u8)>,
        latest: BTreeMap<(u8, bool), Output>,
        now: u64,
    }

    impl Net {
        /// Node 1 has created the meeting; nobody else is in it.
        fn new() -> Self {
            let mut net = Self {
                nodes: BTreeMap::new(),
                links: BTreeSet::new(),
                latest: BTreeMap::new(),
                now: 0,
            };
            net.add(1);
            assert!(net.nodes.get_mut(&1).unwrap().create_meeting());
            net
        }

        /// A meeting of nodes `1..=nodes`, each joined after the one before and all
        /// linked to each other, settled.
        fn of(nodes: u8) -> Self {
            let mut net = Self::new();
            for seed in 2..=nodes {
                net.add(seed);
                for other in 1..seed {
                    net.link(other, seed);
                }
                net.run(300);
            }
            net.run(1000);
            net
        }

        fn add(&mut self, seed: u8) {
            let config = Config {
                meeting: MeetingTag::new(b"m-7f3a").unwrap(),
                name: Redacted::new(format!("node {seed}")),
                first_sequence: 1000,
            };
            let node = Node::new(config, FakeIdentity(seed), FakeVerifier);
            self.nodes.insert(seed, node);
        }

        fn link(&mut self, a: u8, b: u8) {
            self.links.insert((a.min(b), a.max(b)));
        }

        /// Break every link between a node of `piece` and one outside it.
        fn cut_off(&mut self, piece: &[u8]) {
            self.links
                .retain(|(a, b)| piece.contains(a) == piece.contains(b));
        }

        /// The node is gone, and its links with it.
        fn kill(&mut self, seed: u8) {
            self.nodes.remove(&seed);
            self.links.retain(|(a, b)| *a != seed && *b != seed);
            self.latest.retain(|(from, _), _| *from != seed);
        }

        fn peers(&self, seed: u8) -> Vec<u8> {
            let other = |(a, b): &(u8, u8)| match (*a == seed, *b == seed) {
                (true, _) => Some(*b),
                (_, true) => Some(*a),
                _ => None,
            };
            self.links.iter().filter_map(other).collect()
        }

        /// Everyone joined to `seed` by a chain of links, itself among them.
        fn piece(&self, seed: u8) -> BTreeSet<u8> {
            let mut found = BTreeSet::from([seed]);
            let mut todo = vec![seed];
            while let Some(node) = todo.pop() {
                for peer in self.peers(node) {
                    if found.insert(peer) {
                        todo.push(peer);
                    }
                }
            }
            found
        }

        /// Let `ms` pass, in steps of 50.
        fn run(&mut self, ms: u64) {
            let until = self.now + ms;
            while self.now < until {
                self.now += 50;
                self.step();
            }
        }

        fn step(&mut self) {
            let now = Timestamp::from_millis(self.now);
            let seeds: Vec<u8> = self.nodes.keys().copied().collect();
            for seed in &seeds {
                let link = |peer: &u8| Link {
                    peer: id_of(*peer),
                    rtt: Duration::from_millis(2),
                    observed: None,
                    hidden: None,
                    audio: true,
                    pictures: false,
                    rates: None,
                };
                let links = self.peers(*seed).iter().map(link).collect();
                let node = self.nodes.get_mut(seed).unwrap();
                let view = LocalView {
                    links,
                    ..node.view().clone()
                };
                node.set_view(view);
            }
            loop {
                let mut sent = false;
                for seed in &seeds {
                    let from = self.nodes.get_mut(seed).unwrap();
                    for output in core::iter::from_fn(|| from.poll(now)) {
                        sent = true;
                        let plan = matches!(output, Output::PublishPlan { .. });
                        self.latest.insert((*seed, plan), output);
                    }
                }
                // Told again, what a node has already is settled by its number alone.
                for ((from, _), output) in &self.latest {
                    for to in self.piece(*from).iter().filter(|to| *to != from) {
                        let to = self.nodes.get_mut(to).unwrap();
                        match output {
                            Output::PublishPlan { group_id, object } => {
                                let _ = to.on_plan(*group_id, object);
                            }
                            Output::PublishReport { group_id, object } => {
                                let _ = to.on_report(&id_of(*from), *group_id, object, now);
                            }
                        }
                    }
                }
                if !sent {
                    return;
                }
            }
        }

        fn plan(&self, seed: u8) -> &Plan {
            self.nodes.get(&seed).unwrap().plan().unwrap()
        }

        /// Who conducts, as `seed` has it.
        fn conductor(&self, seed: u8) -> u8 {
            let conductor = &self.plan(seed).conductor;
            (0..=u8::MAX).find(|s| id_of(*s) == *conductor).unwrap()
        }

        fn successors(&self, seed: u8) -> Vec<u8> {
            let of = |id: &ParticipantId| (0..=u8::MAX).find(|s| id_of(*s) == *id).unwrap();
            self.plan(seed).successors.iter().map(of).collect()
        }

        /// The one plan everyone joined to `seed` holds, conducted by exactly one of
        /// them and listing exactly them.
        fn one_meeting(&self, seed: u8) -> &Plan {
            let piece = self.piece(seed);
            let plan = self.plan(seed);
            let conducting: Vec<&u8> = piece
                .iter()
                .filter(|s| self.nodes.get(*s).unwrap().is_conductor())
                .collect();
            assert_eq!(conducting, [&self.conductor(seed)], "who conducts");
            for other in &piece {
                assert_eq!(self.plan(*other), plan, "the plan of {other}");
            }
            let mut roster: Vec<ParticipantId> = plan
                .roster
                .iter()
                .map(|member| FakeVerifier.participant_id(&member.key))
                .collect();
            let mut here: Vec<ParticipantId> = piece.iter().map(|s| id_of(*s)).collect();
            roster.sort();
            here.sort();
            assert_eq!(roster, here, "the roster");
            plan
        }
    }

    #[test]
    fn the_first_successor_takes_over_half_a_second_after_the_conductor_is_gone() {
        let mut net = Net::of(5);
        assert_eq!(net.successors(1), [2, 3]);
        net.kill(1);
        net.run(450);
        assert_eq!(net.conductor(2), 1, "not yet");
        net.run(150);
        assert_eq!(net.conductor(4), 2);
        assert_eq!(net.one_meeting(2).stamp.term, 2);
        assert_eq!(net.successors(2), [3, 4]);
        // And nobody further down the line claims after it.
        net.run(10_000);
        assert_eq!(net.one_meeting(5).stamp.term, 2);
    }

    #[test]
    fn whoever_is_next_takes_over_when_those_ahead_are_gone_too() {
        let mut net = Net::of(6);
        net.kill(1);
        net.kill(2);
        net.run(700);
        assert_eq!(net.conductor(4), 3);
        net.kill(3);
        net.kill(4);
        net.run(700);
        net.one_meeting(5);
        assert_eq!(net.plan(5).roster.len(), 2);
    }

    #[test]
    fn a_node_that_reaches_nobody_or_is_not_yet_of_the_meeting_does_not_claim() {
        let mut net = Net::of(3);
        net.cut_off(&[3]);
        net.run(5000);
        assert_eq!(net.conductor(3), 1);
        assert!(!net.nodes.get(&3).unwrap().is_conductor());
        // A joiner that has the plan, and is not in it yet, when the conductor goes.
        let mut net = Net::of(3);
        net.cut_off(&[1]);
        net.add(9);
        net.link(9, 1);
        net.run(50);
        assert_eq!(net.conductor(9), 1);
        net.kill(1);
        net.link(9, 2);
        net.run(450);
        assert!(!net.nodes.get(&9).unwrap().is_conductor());
    }

    #[test]
    fn an_heir_takes_the_next_term_at_once_and_the_one_before_is_a_member() {
        let mut net = Net::of(4);
        let now = Timestamp::from_millis(net.now);
        assert_eq!(net.nodes.get_mut(&3).unwrap().hand_over(now), None);
        assert_eq!(
            net.nodes.get_mut(&1).unwrap().hand_over(now),
            Some(id_of(2))
        );
        assert_eq!(net.nodes.get_mut(&1).unwrap().hand_over(now), None, "twice");
        net.run(100);
        let plan = net.one_meeting(1);
        assert_eq!((plan.stamp.term, plan.handing_over), (2, false));
        assert_eq!(net.conductor(1), 2);
        assert!(!net.successors(1).contains(&2));
    }

    #[test]
    fn with_the_heir_gone_the_next_in_line_is_handed_to_and_with_nobody_it_is_given_up() {
        let mut net = Net::of(4);
        let now = Timestamp::from_millis(net.now);
        // The heir is gone before the plan that names it is out.
        assert!(net.nodes.get_mut(&1).unwrap().hand_over(now).is_some());
        net.kill(2);
        net.run(400);
        assert_eq!(net.conductor(3), 1, "the heir is still waited for");
        net.run(300);
        let plan = net.one_meeting(1);
        assert_eq!((plan.stamp.term, plan.handing_over), (2, false));
        assert_eq!(net.conductor(1), 3);
        // With nobody to hand to, the conductor carries on, and a joiner three seconds
        // later is not handed a meeting it has just come to.
        let mut net = Net::of(2);
        let now = Timestamp::from_millis(net.now);
        assert!(net.nodes.get_mut(&1).unwrap().hand_over(now).is_some());
        net.kill(2);
        net.run(3100);
        net.add(5);
        net.link(1, 5);
        net.run(1000);
        let plan = net.one_meeting(1);
        assert_eq!((plan.stamp.term, plan.handing_over), (1, false));
        assert_eq!(net.conductor(5), 1);
    }

    #[test]
    fn two_pieces_that_each_have_a_conductor_become_one_meeting_again() {
        let mut net = Net::of(7);
        net.cut_off(&[1, 2]);
        net.run(3000);
        // The larger piece lost the conductor and took the next term; the smaller kept
        // it, and its term.
        assert_eq!(net.one_meeting(1).stamp.term, 1);
        assert_eq!(net.one_meeting(3).stamp.term, 2);
        let larger = net.conductor(3);
        net.link(2, 3);
        net.run(900);
        assert_eq!(net.conductor(1), 1, "not within a second");
        net.run(400);
        // Whoever more follow conducts both, in a term above either.
        let plan = net.one_meeting(1);
        assert_eq!(plan.stamp.term, 3);
        assert_eq!(net.conductor(1), larger);
        net.run(10_000);
        assert_eq!(net.one_meeting(5).stamp.term, 3);
    }

    #[test]
    fn two_that_claim_the_same_term_are_told_apart_and_one_claims_above_both() {
        let mut net = Net::of(5);
        // The conductor goes as the meeting splits: each half claims the next term.
        net.kill(1);
        net.cut_off(&[2, 4]);
        net.run(2000);
        assert_eq!(net.one_meeting(2).stamp.term, 2);
        assert_eq!(net.one_meeting(3).stamp.term, 2);
        let (one, other) = (net.conductor(2), net.conductor(3));
        assert_ne!(one, other);
        net.link(2, 3);
        net.link(4, 5);
        net.run(1500);
        // Two follow each: the lower id claims.
        let plan = net.one_meeting(2);
        assert_eq!(plan.stamp.term, 3);
        let lower = if id_of(one) < id_of(other) {
            one
        } else {
            other
        };
        assert_eq!(net.conductor(5), lower);
        net.run(10_000);
        assert_eq!(net.one_meeting(4).stamp.term, 3);
    }

    #[test]
    fn a_conductor_that_was_away_takes_the_plan_of_the_one_that_followed_it() {
        let mut net = Net::of(4);
        // Its links go; it does not notice that anyone took its place.
        net.cut_off(&[1]);
        net.run(3000);
        assert!(net.nodes.get(&1).unwrap().is_conductor());
        assert_eq!(net.one_meeting(2).stamp.term, 2);
        for other in 2..=4 {
            net.link(1, other);
        }
        net.run(1500);
        let plan = net.one_meeting(1);
        assert_eq!(plan.stamp.term, 3);
        assert_eq!(net.conductor(1), 2);
    }

    #[test]
    fn each_change_of_conductor_is_remembered_with_how_it_came_about() {
        let how = |net: &Net, seed: u8| -> Vec<(ParticipantId, ParticipantId, Passing)> {
            let (count, kept) = net.nodes[&seed].successions();
            assert_eq!(usize::try_from(count).unwrap(), kept.len());
            kept.iter()
                .map(|s| (s.from.clone(), s.to.clone(), s.how))
                .collect()
        };
        // Handed over: by everyone, the two it passed between among them.
        let mut net = Net::of(4);
        assert!(how(&net, 3).is_empty());
        let now = Timestamp::from_millis(net.now);
        assert!(net.nodes.get_mut(&1).unwrap().hand_over(now).is_some());
        net.run(100);
        for seed in 1..=4 {
            let handed = (id_of(1), id_of(2), Passing::HandedOver);
            assert_eq!(how(&net, seed), [handed], "{seed}");
        }
        assert_eq!(net.nodes[&3].successions().1[0].term, 2);
        // Lost: and then handed over by the one that took over.
        net.kill(2);
        net.run(2000);
        let taker = net.conductor(1);
        let now = Timestamp::from_millis(net.now);
        let heir = net.nodes.get_mut(&taker).unwrap().hand_over(now).unwrap();
        net.run(100);
        let seen = how(&net, 4);
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[1], (id_of(2), id_of(taker), Passing::Lost));
        assert_eq!(seen[2], (id_of(taker), heir, Passing::HandedOver));
        // Two pieces that became one: those whose conductor now follows another's.
        let mut net = Net::of(7);
        net.cut_off(&[1, 2]);
        net.run(3000);
        net.link(2, 3);
        net.run(5000);
        let conductor = net.conductor(1);
        let joined: Vec<u8> = (1..=7)
            .filter(|seed| {
                how(&net, *seed)
                    .last()
                    .is_some_and(|last| last.2 == Passing::Joined)
            })
            .collect();
        assert!(!joined.is_empty());
        assert!(joined.iter().all(|seed| {
            let last = how(&net, *seed).pop().unwrap();
            last.1 == id_of(conductor) && last.0 != id_of(conductor)
        }));
    }

    #[test]
    fn one_that_follows_a_conductor_which_has_stood_down_is_taken_in_as_a_newcomer_is() {
        // 4 is cut off, and holds the plan 1 conducted. 1 hands over to 2 meanwhile.
        let mut net = Net::of(4);
        net.cut_off(&[4]);
        net.run(2000);
        let now = Timestamp::from_millis(net.now);
        assert!(net.nodes.get_mut(&1).unwrap().hand_over(now).is_some());
        net.run(500);
        assert_eq!(net.conductor(1), 2);
        assert_eq!(net.conductor(4), 1, "it has heard nothing since");
        // Back in reach, it says it follows 1: who is here, and follows 2. It is not
        // another conductor's to plan for, and is not left out for one.
        net.link(4, 3);
        net.run(2000);
        let plan = net.one_meeting(4);
        assert_eq!(plan.roster.len(), 4);
        assert_eq!(net.conductor(4), 2);
        assert_eq!(plan.stamp.term, 2, "no claim was needed for it");
    }

    #[test]
    fn a_successor_gives_way_to_a_member_with_more_links_but_not_often() {
        // 2 to 5 each hold a link to the conductor, and 4 and 5 one to each other.
        let mut net = Net::new();
        for seed in 2..=5 {
            net.add(seed);
            net.link(1, seed);
            net.run(300);
        }
        net.link(4, 5);
        net.run(1000);
        assert_eq!(net.successors(1), [2, 3], "as they joined");
        // Thirty seconds after it began to conduct, at the next plan it has to make.
        net.run(30_000);
        assert_eq!(net.successors(1), [2, 3], "no plan for this alone");
        net.add(6);
        net.link(1, 6);
        net.run(1000);
        assert_eq!(net.successors(1), [2, 4]);
        net.add(7);
        net.link(1, 7);
        net.run(1000);
        assert_eq!(net.successors(1), [2, 4], "not again so soon");
        net.run(30_000);
        net.add(8);
        net.link(1, 8);
        net.run(1000);
        assert_eq!(net.successors(1), [5, 4]);
    }
}
