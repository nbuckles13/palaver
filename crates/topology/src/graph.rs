//! The link graph: who keeps a link to whom, for sound and pictures both.
//!
//! One graph, with loops. Sound is sent along every link of it and passed on once by
//! whoever gets it, so it reaches everyone by the quickest way and the loss of any one
//! node silences nobody. Pictures take the shortest way through it. Nobody is in the
//! middle: whoever conducts has no place of its own here.
//!
//! How it is made, from the graph before:
//!
//! - **What is there stays.** Every link of the graph before is kept while both its ends
//!   are members and can reach each other.
//! - **Everyone is joined on.** Whoever is not yet of the graph is joined to it by a link
//!   that is already up (the one it came in by) where there is one, so that it hears at
//!   once, though that puts the node it came in by over its allowance for a while.
//! - **Links are added where they shorten the most.** One at a time, between the two
//!   nodes farthest apart that both have a link to spare and can reach each other. This
//!   ends when nobody is farther from anybody than [`target_hops`], or nobody has a link
//!   to spare.
//! - **A link that must be made is made.** One that gives someone its second link, or
//!   that joins two parts only one node holds together, comes before any other, and is
//!   made though an end of it is full: that end is then one over its allowance.
//! - **A node over its allowance gives a link up**, once every link it was given is up
//!   and it can be done with nothing lost: both ends keep [`MIN_LINKS`] links that are
//!   up, what is up still joins everyone, and no node becomes the only thing holding two
//!   parts together. It gives up the one the graph is least wide without. This is how
//!   a full graph makes room for a newcomer, and how whoever everyone came in by is left
//!   with no more links than anyone.
//! - **A full graph that is too wide is rewired, a link at a time.** Where nobody is
//!   over its allowance and the graph is wider than the target, two that are far apart
//!   are given a link though both are full, if the graph will be less wide once each has
//!   given up another for it. The giving up follows in a later plan, when the new link
//!   is up. Each such change makes the graph less wide, so they come to an end.
//!
//! An allowance is how many links a node may be given: the ceiling of the meeting, or
//! less where the node says it can carry less, and never more than there are others.
//! The target is the fewest hops within which that many nodes could be at all (the
//! Moore bound), which few graphs reach: what is made is within a hop of it for
//! meetings up to fifty and within two at seventy, tried at ceilings of three, five
//! and seven.
//!
//! A pure function of its input: the same input gives the same graph on every node.

use palaver_proto::{Edge, ParticipantId};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

/// How many links a node is given at most, where the meeting says nothing else.
pub const LINK_CEILING: usize = 5;
/// How many links everyone is given where the meeting is large enough: with two, no one
/// link and no one neighbour is all that joins a node to the rest.
pub const MIN_LINKS: usize = 2;

/// A connection one node says it holds to another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportedLink {
    pub from: ParticipantId,
    pub to: ParticipantId,
    pub rtt: Duration,
}

/// A rule that makes the graph of a meeting: [`graph`], or another in its place.
pub type Rule = fn(&GraphInput) -> Graph;

/// What the graph is made from.
#[derive(Debug, Clone, Default)]
pub struct GraphInput {
    /// Everyone in the meeting. Order and duplicates do not matter.
    pub members: Vec<ParticipantId>,
    /// Links as reported, by either end or both.
    pub links: Vec<ReportedLink>,
    /// Pairs where one node reports it cannot connect to the other, in either order.
    pub unreachable: Vec<Edge>,
    /// The graph of the plan in force, if any.
    pub previous: Vec<Edge>,
    /// How many links a node is given at most. Nought means [`LINK_CEILING`].
    pub ceiling: usize,
    /// Nodes that can carry fewer links than the ceiling, each with how many. Nobody
    /// is given fewer than [`MIN_LINKS`] on this account.
    pub allowances: BTreeMap<ParticipantId, usize>,
}

/// The result. Every edge has the lower id first; every list is sorted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Graph {
    pub edges: Vec<Edge>,
    /// How far apart the two farthest nodes of the graph are, in links.
    pub hops: usize,
    /// How far apart they were meant to be at most: see [`target_hops`].
    pub target: usize,
    /// Members the graph could not reach: every pair that would join them on is
    /// reported unreachable.
    pub unwired: Vec<ParticipantId>,
    /// Nodes whose loss would part the graph, there being no link to spare, or none
    /// that can be made, to go round them.
    pub exposed: Vec<ParticipantId>,
}

/// The most nodes any graph can hold where each has `links` links at most and none is
/// farther than `hops` from another (the Moore bound). Few graphs hold that many.
#[must_use]
pub fn most_within(links: usize, hops: usize) -> usize {
    let (mut total, mut ring) = (1_usize, links);
    for _ in 0..hops {
        total = total.saturating_add(ring);
        ring = ring.saturating_mul(links.saturating_sub(1));
    }
    total
}

/// How far apart at most the nodes of a meeting of `members` are meant to be, where
/// each may have `ceiling` links: the fewest hops within which that many could fit.
#[must_use]
pub fn target_hops(members: usize, ceiling: usize) -> usize {
    let links = ceiling.max(MIN_LINKS).min(members.saturating_sub(1));
    if links < 2 {
        return usize::from(members > 1);
    }
    (1..=members)
        .find(|hops| most_within(links, *hops) >= members)
        .unwrap_or(members)
}

/// A pair of nodes by their places among the members, the lower first.
type Pair = (usize, usize);

/// How wide a graph is: how far apart its farthest nodes are, and how many times a
/// node is that far from another. The less of either, the better.
type Width = (usize, usize);

/// How many of the farthest pairs a link is tried between, to see whether the graph
/// would be less wide for it.
const SHORTEN_TRIES: usize = 4;

/// The graph being made, and what is known of the pairs of members. Nodes go by their
/// places among the members in order of id.
struct Net {
    /// Whom each node has a link to, in order.
    links: Vec<Vec<usize>>,
    /// For each pair with a link that is up, its round-trip time: the worse account
    /// where the two ends disagree.
    up: Vec<Vec<Option<Duration>>>,
    blocked: Vec<Vec<bool>>,
    allowance: Vec<usize>,
    /// How many links everyone is to have at least.
    want: usize,
    target: usize,
}

/// What a look over the graph finds: who is of its largest part, how far each of them
/// is from each, and which of them alone hold it together.
struct Survey {
    main: Vec<bool>,
    far: Vec<Vec<Option<usize>>>,
    widest: usize,
    width: Width,
    /// How many nodes there are whose loss would part the graph.
    cuts: usize,
}

/// Each node whose loss would part the graph, with the part each other node would
/// then be of.
struct Cuts(Vec<(usize, Vec<Option<usize>>)>);

impl Cuts {
    fn parted(&self, a: usize, b: usize) -> bool {
        self.0
            .iter()
            .any(|(cut, part)| *cut != a && *cut != b && part[a] != part[b])
    }
}

impl Net {
    fn new(input: &GraphInput, members: &[ParticipantId]) -> Self {
        let count = members.len();
        let place: BTreeMap<&ParticipantId, usize> =
            members.iter().enumerate().map(|(i, id)| (id, i)).collect();
        let both = |a: &ParticipantId, b: &ParticipantId| match (place.get(a), place.get(b)) {
            (Some(a), Some(b)) if a != b => Some((*a, *b)),
            _ => None,
        };
        let mut up = vec![vec![None; count]; count];
        for link in &input.links {
            if let Some((a, b)) = both(&link.from, &link.to) {
                let worse = up[a][b].map_or(link.rtt, |held: Duration| held.max(link.rtt));
                up[a][b] = Some(worse);
                up[b][a] = Some(worse);
            }
        }
        // A link that is up counts, though one end once said it could not reach the other.
        let mut blocked = vec![vec![false; count]; count];
        for edge in &input.unreachable {
            if let Some((a, b)) = both(&edge.0, &edge.1)
                && up[a][b].is_none()
            {
                blocked[a][b] = true;
                blocked[b][a] = true;
            }
        }
        let others = count.saturating_sub(1);
        let want = MIN_LINKS.min(others);
        let ceiling = if input.ceiling == 0 {
            LINK_CEILING
        } else {
            input.ceiling
        };
        let allowance = members
            .iter()
            .map(|id| {
                let own = input.allowances.get(id).copied().unwrap_or(ceiling);
                own.min(ceiling).min(others).max(want)
            })
            .collect();
        let mut net = Self {
            links: vec![Vec::new(); count],
            up,
            blocked,
            allowance,
            want,
            target: target_hops(count, ceiling),
        };
        for edge in &input.previous {
            if let Some((a, b)) = both(&edge.0, &edge.1)
                && !net.blocked[a][b]
            {
                net.add(a, b);
            }
        }
        net
    }

    fn linked(&self, a: usize, b: usize) -> bool {
        self.links[a].binary_search(&b).is_ok()
    }

    fn add(&mut self, a: usize, b: usize) {
        for (from, to) in [(a, b), (b, a)] {
            if let Err(at) = self.links[from].binary_search(&to) {
                self.links[from].insert(at, to);
            }
        }
    }

    fn remove(&mut self, a: usize, b: usize) {
        for (from, to) in [(a, b), (b, a)] {
            if let Ok(at) = self.links[from].binary_search(&to) {
                self.links[from].remove(at);
            }
        }
    }

    fn degree(&self, node: usize) -> usize {
        self.links[node].len()
    }

    fn spare(&self, node: usize) -> bool {
        self.degree(node) < self.allowance[node]
    }

    fn over(&self, node: usize) -> bool {
        self.degree(node) > self.allowance[node]
    }

    fn anyone_over(&self) -> bool {
        (0..self.links.len()).any(|node| self.over(node))
    }

    fn is_up(&self, a: usize, b: usize) -> bool {
        self.up[a][b].is_some()
    }

    /// The round-trip time of a pair, the longest there is where no link is up.
    fn rtt(&self, a: usize, b: usize) -> Duration {
        self.up[a][b].unwrap_or(Duration::MAX)
    }

    /// How many of a node's links are up.
    fn up_links(&self, node: usize) -> usize {
        self.links[node]
            .iter()
            .filter(|other| self.is_up(node, **other))
            .count()
    }

    /// Whether every link the graph gives a node is up.
    fn settled(&self, node: usize) -> bool {
        self.up_links(node) == self.degree(node)
    }

    /// Every pair of nodes, the lower first.
    fn pairs(&self) -> impl Iterator<Item = Pair> + use<> {
        let count = self.links.len();
        (0..count).flat_map(move |a| (a.saturating_add(1)..count).map(move |b| (a, b)))
    }

    /// How far every node is from `from`, in links: over those that are up alone if
    /// `up_only`, and as if `without` were not there.
    fn reach(&self, from: usize, without: Option<usize>, up_only: bool) -> Vec<Option<usize>> {
        let mut far = vec![None; self.links.len()];
        far[from] = Some(0);
        let mut queue = VecDeque::from([(from, 0_usize)]);
        while let Some((node, hops)) = queue.pop_front() {
            for next in &self.links[node] {
                let open = Some(*next) != without && (!up_only || self.is_up(node, *next));
                if open && far[*next].is_none() {
                    far[*next] = Some(hops.saturating_add(1));
                    queue.push_back((*next, hops.saturating_add(1)));
                }
            }
        }
        far
    }

    /// The part of the graph each node is of, and how many parts there are, counting
    /// those of `among` alone.
    fn parts(
        &self,
        among: &[bool],
        without: Option<usize>,
        up_only: bool,
    ) -> (Vec<Option<usize>>, usize) {
        let mut part = vec![None; self.links.len()];
        let mut count = 0_usize;
        for node in 0..self.links.len() {
            if !among[node] || Some(node) == without || part[node].is_some() {
                continue;
            }
            for (other, far) in self.reach(node, without, up_only).iter().enumerate() {
                if far.is_some() {
                    part[other] = Some(count);
                }
            }
            count = count.saturating_add(1);
        }
        (part, count)
    }

    /// Who is of the largest part of the graph: of the first of them, where two are as
    /// large.
    fn main(&self) -> Vec<bool> {
        let everyone = vec![true; self.links.len()];
        let (part, count) = self.parts(&everyone, None, false);
        let size = |of: usize| part.iter().filter(|p| **p == Some(of)).count();
        let largest = (0..count).max_by_key(|of| (size(*of), Reverse(*of)));
        part.iter().map(|p| p.is_some() && *p == largest).collect()
    }

    /// The nodes of the part `main` whose loss would part it: found in one walk over
    /// it, by how far back each can get without going through the node it was come to
    /// from.
    fn cut_nodes(&self, main: &[bool]) -> Vec<usize> {
        let count = self.links.len();
        let Some(root) = (0..count).find(|node| main[*node]) else {
            return Vec::new();
        };
        // When each was first come to (nought: not yet), and the earliest it can get
        // back to.
        let (mut seen, mut back) = (vec![0_usize; count], vec![0_usize; count]);
        let mut cut = vec![false; count];
        let (mut clock, mut from_root) = (1_usize, 0_usize);
        seen[root] = clock;
        back[root] = clock;
        // Each node on the way down, with whom it was come to from and which of its
        // links is next to try.
        let mut way: Vec<(usize, Option<usize>, usize)> = vec![(root, None, 0)];
        while let Some((node, from, next)) = way.last().copied() {
            if let Some(other) = self.links[node].get(next).copied() {
                if let Some(top) = way.last_mut() {
                    top.2 = next.saturating_add(1);
                }
                if Some(other) == from {
                    continue;
                }
                if seen[other] == 0 {
                    clock = clock.saturating_add(1);
                    seen[other] = clock;
                    back[other] = clock;
                    way.push((other, Some(node), 0));
                } else {
                    back[node] = back[node].min(seen[other]);
                }
                continue;
            }
            way.pop();
            if let Some(above) = from {
                back[above] = back[above].min(back[node]);
                if above == root {
                    from_root = from_root.saturating_add(1);
                } else if back[node] >= seen[above] {
                    cut[above] = true;
                }
            }
        }
        cut[root] = from_root > 1;
        (0..count).filter(|node| cut[*node]).collect()
    }

    fn cuts(&self, main: &[bool]) -> Cuts {
        Cuts(
            self.cut_nodes(main)
                .into_iter()
                .map(|node| (node, self.parts(main, Some(node), false).0))
                .collect(),
        )
    }

    fn survey(&self) -> Survey {
        let main = self.main();
        let far: Vec<Vec<Option<usize>>> = (0..self.links.len())
            .map(|node| {
                if main[node] {
                    self.reach(node, None, false)
                } else {
                    Vec::new()
                }
            })
            .collect();
        let widest = far.iter().flatten().flatten().copied().max().unwrap_or(0);
        let at_widest = far
            .iter()
            .flatten()
            .filter(|hops| **hops == Some(widest))
            .count();
        let cuts = self.cut_nodes(&main).len();
        Survey {
            main,
            far,
            widest,
            width: (widest, at_widest),
            cuts,
        }
    }

    /// Join whoever is not of the graph on to it, one link at a time: by a link that is
    /// up before one that is not, between nodes with a link to spare before others.
    fn connect(&mut self) {
        loop {
            let main = self.main();
            let nodes = 0..self.links.len();
            let best = nodes
                .clone()
                .filter(|a| main[*a])
                .flat_map(|a| nodes.clone().map(move |b| (a, b)))
                .filter(|(a, b)| !main[*b] && !self.blocked[*a][*b])
                .min_by_key(|(a, b)| self.liking(*a, *b));
            let Some((a, b)) = best else { return };
            self.add(a, b);
        }
    }

    /// How well a link between two nodes is liked, the best the least: one between
    /// nodes with links to spare, one that is up, the quickest, between those with
    /// the fewest.
    fn liking(&self, a: usize, b: usize) -> (bool, usize, Duration, usize, usize, usize) {
        let full = usize::from(!self.spare(a)).saturating_add(usize::from(!self.spare(b)));
        (
            !self.is_up(a, b),
            full,
            self.rtt(a, b),
            self.degree(a).saturating_add(self.degree(b)),
            a,
            b,
        )
    }

    /// Add links where they shorten the most, until the graph is as it is meant to be
    /// or nobody has one to spare.
    fn grow(&mut self) {
        loop {
            let survey = self.survey();
            let near = survey.widest <= self.target;
            let thin = (0..self.links.len())
                .any(|node| survey.main[node] && self.degree(node) < self.want);
            if near && survey.cuts == 0 && !thin {
                return;
            }
            let cuts = self.cuts(&survey.main);
            let best = self
                .pairs()
                .filter(|(a, b)| survey.main[*a] && survey.main[*b])
                .filter(|(a, b)| !self.linked(*a, *b) && !self.blocked[*a][*b])
                .map(|(a, b)| {
                    let helps = self.degree(a) < self.want
                        || self.degree(b) < self.want
                        || cuts.parted(a, b);
                    (helps, a, b)
                })
                .filter(|(helps, a, b)| {
                    // A link that must be made is made though it puts an end one over
                    // its allowance: that end then gives up another.
                    let room = !self.over(*a) && !self.over(*b);
                    (self.spare(*a) && self.spare(*b) && !near) || (*helps && room)
                })
                .min_by_key(|(helps, a, b)| {
                    let (down, full, rtt, links, ..) = self.liking(*a, *b);
                    (
                        !*helps,
                        full,
                        Reverse(survey.far[*a][*b]),
                        down,
                        rtt,
                        links,
                        *a,
                        *b,
                    )
                });
            let Some((_, a, b)) = best else { return };
            self.add(a, b);
        }
    }

    /// How wide the graph would be without the link between `a` and `b`, if that link
    /// can be given up with nothing lost, the graph having been as `before` with it.
    ///
    /// `up_parts` is how many parts the links that are up made of the graph before:
    /// they must make no more after. `None` is to ask it of a graph whose links are
    /// not all made yet, as though they were.
    fn without(&mut self, (a, b): Pair, before: &Survey, up_parts: Option<usize>) -> Option<Width> {
        self.remove(a, b);
        let after = self.survey();
        let kept = [a, b].iter().all(|end| {
            self.degree(*end) >= self.want
                && (up_parts.is_none() || self.up_links(*end) >= self.want)
        });
        let joined = up_parts.is_none_or(|parts| self.parts(&before.main, None, true).1 <= parts);
        self.add(a, b);
        let safe = kept && joined && after.main == before.main && after.cuts <= before.cuts;
        safe.then_some(after.width)
    }

    /// Take one link from a node that has more than its allowance, if one can be given
    /// up with nothing lost. Says which was.
    ///
    /// Only a node whose links are all up gives one up: what it was given in place of
    /// it is carrying by then. The link given up is the one the graph is least wide
    /// without; then one whose other end has too many as well, one to whoever has the
    /// most links, the slowest.
    ///
    /// `as_if_up` is to ask it of a graph whose links are not all made yet, as though
    /// they were.
    fn trim(&mut self, as_if_up: bool) -> Option<Pair> {
        if !self.anyone_over() {
            return None;
        }
        let before = self.survey();
        let up_parts = (!as_if_up).then(|| self.parts(&before.main, None, true).1);
        #[expect(
            clippy::needless_collect,
            reason = "each is then tried on the graph itself, which the list must not hold"
        )]
        let over: Vec<Pair> = (0..self.links.len())
            .filter(|node| self.over(*node) && (as_if_up || self.settled(*node)))
            .flat_map(|node| self.links[node].iter().map(move |other| (node, *other)))
            .collect();
        let best = over
            .into_iter()
            .filter_map(|(node, other)| {
                let width = self.without((node, other), &before, up_parts)?;
                Some((
                    width,
                    Reverse(self.over(other)),
                    Reverse(self.degree(other)),
                    Reverse(self.rtt(node, other)),
                    node,
                    other,
                ))
            })
            .min();
        let (.., node, other) = best?;
        self.remove(node, other);
        Some((node, other))
    }

    /// Where the graph is wider than it is meant to be and nobody has a link to spare,
    /// give two that are far apart a link though both are full, if the graph will be
    /// less wide once each has given up another for it. Says whether one was given.
    ///
    /// One such change at a time: none while anyone still has a link to give up.
    fn shorten(&mut self) -> bool {
        if self.anyone_over() {
            return false;
        }
        let before = self.survey();
        if before.widest <= self.target {
            return false;
        }
        let mut tries: Vec<Pair> = self
            .pairs()
            .filter(|(a, b)| before.main[*a] && before.main[*b])
            .filter(|(a, b)| !self.linked(*a, *b) && !self.blocked[*a][*b])
            .collect();
        tries.sort_by_key(|(a, b)| {
            let (down, _, rtt, ..) = self.liking(*a, *b);
            (Reverse(before.far[*a][*b]), down, rtt, *a, *b)
        });
        for (a, b) in tries.into_iter().take(SHORTEN_TRIES) {
            self.add(a, b);
            let mut given_up = Vec::new();
            while let Some(link) = self.trim(true) {
                given_up.push(link);
            }
            let better = !self.anyone_over() && self.survey().width < before.width;
            for (x, y) in given_up {
                self.add(x, y);
            }
            if better {
                return true;
            }
            self.remove(a, b);
        }
        false
    }
}

/// The graph for `input`.
#[must_use]
pub fn graph(input: &GraphInput) -> Graph {
    let members: Vec<ParticipantId> = input
        .members
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut net = Net::new(input, &members);
    net.connect();
    net.grow();
    // Each link given up may leave room for one that shortens: never more turns than
    // there are pairs.
    for _ in 0..members.len().saturating_mul(members.len()) {
        if net.trim(false).is_none() {
            break;
        }
        net.grow();
    }
    net.shorten();
    let survey = net.survey();
    let name = |node: usize| members[node].clone();
    let mut edges = Vec::new();
    for (a, others) in net.links.iter().enumerate() {
        for b in others.iter().filter(|b| a < **b) {
            edges.push(Edge(name(a), name(*b)));
        }
    }
    Graph {
        edges,
        hops: survey.widest,
        target: net.target,
        unwired: (0..members.len())
            .filter(|node| !survey.main[*node])
            .map(name)
            .collect(),
        exposed: net.cut_nodes(&survey.main).into_iter().map(name).collect(),
    }
}

/// The links that go on carrying sound beside `graph` while it replaces the one before.
///
/// They are those of `held` (the graph in force, and what was already on its way out)
/// that `graph` has no more use for and that are still `usable`.
///
/// None once every link of `graph` is `carried`: what replaces them is in place, and
/// they can be let go with nothing lost. Until then a voice crosses the old links as
/// it did, and the new ones as they come up; a khef passes each packet on once.
/// Sorted, each with the lower id first.
#[must_use]
pub fn retiring(
    graph: &[Edge],
    held: &[Edge],
    usable: impl Fn(&Edge) -> bool,
    carried: impl Fn(&Edge) -> bool,
) -> Vec<Edge> {
    if graph.iter().all(&carried) {
        return Vec::new();
    }
    let ordered = |edge: &Edge| {
        if edge.0 <= edge.1 {
            (edge.0.clone(), edge.1.clone())
        } else {
            (edge.1.clone(), edge.0.clone())
        }
    };
    let graph: BTreeSet<(ParticipantId, ParticipantId)> = graph.iter().map(ordered).collect();
    let going: BTreeSet<(ParticipantId, ParticipantId)> = held
        .iter()
        .filter(|edge| usable(edge))
        .map(ordered)
        .filter(|edge| !graph.contains(edge))
        .collect();
    going.into_iter().map(|(a, b)| Edge(a, b)).collect()
}

/// A link of `graph` to put another in the place of, for the sake of doing it: someone
/// gives up a link to one neighbour and is given one to somebody it has none to.
///
/// Given as (who, from whom, to whom). The neighbour given up is one that keeps
/// [`MIN_LINKS`] without it; the other is one that `can` be joined to who is rewired.
/// `turn` chooses among the changes there are, so that asking again with the next
/// number makes another. `None` where there is none to make: where everyone is linked
/// to everyone, say.
#[must_use]
pub fn a_swap(
    graph: &[Edge],
    can: impl Fn(&ParticipantId, &ParticipantId) -> bool,
    turn: usize,
) -> Option<(ParticipantId, ParticipantId, ParticipantId)> {
    let mut beside: BTreeMap<&ParticipantId, BTreeSet<&ParticipantId>> = BTreeMap::new();
    for Edge(a, b) in graph {
        beside.entry(a).or_default().insert(b);
        beside.entry(b).or_default().insert(a);
    }
    let mut swaps = Vec::new();
    for (who, linked) in &beside {
        for from in linked {
            if beside.get(from).map_or(0, BTreeSet::len) <= MIN_LINKS {
                continue;
            }
            let others = beside
                .keys()
                .filter(|to| *to != who && !linked.contains(*to));
            for to in others.filter(|to| can(who, to)) {
                swaps.push(((*who).clone(), (*from).clone(), (*to).clone()));
            }
        }
    }
    let chosen = turn.checked_rem(swaps.len())?;
    swaps.into_iter().nth(chosen)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u8) -> ParticipantId {
        ParticipantId::new(&[n]).unwrap()
    }

    fn edge(a: u8, b: u8) -> Edge {
        if a <= b {
            Edge(id(a), id(b))
        } else {
            Edge(id(b), id(a))
        }
    }

    /// A meeting whose links come up as the graph asks for them.
    #[derive(Default)]
    struct Room {
        members: Vec<u8>,
        up: Vec<Edge>,
        blocked: Vec<Edge>,
        ceiling: usize,
        allowances: BTreeMap<ParticipantId, usize>,
        graph: Graph,
    }

    impl Room {
        /// Make the graph anew from what is up and the graph before.
        fn plan(&mut self) {
            let links = self
                .up
                .iter()
                .map(|e| ReportedLink {
                    from: e.0.clone(),
                    to: e.1.clone(),
                    rtt: Duration::from_millis(10),
                })
                .collect();
            self.graph = graph(&GraphInput {
                members: self.members.iter().copied().map(id).collect(),
                links,
                unreachable: self.blocked.clone(),
                previous: self.graph.edges.clone(),
                ceiling: self.ceiling,
                allowances: self.allowances.clone(),
            });
        }

        /// Plan, bring up what the graph asks for and let go of what it does not, until
        /// nothing changes.
        fn settle(&mut self) {
            for _ in 0..500 {
                let before = self.graph.clone();
                self.plan();
                self.up.clone_from(&self.graph.edges);
                if self.graph == before {
                    return;
                }
            }
            panic!("the graph never came to rest");
        }

        /// `who` comes in by a link to `by`.
        fn join(&mut self, who: u8, by: u8) {
            self.members.push(who);
            self.up.push(edge(who, by));
            self.settle();
        }

        fn leave(&mut self, who: u8) {
            self.members.retain(|member| *member != who);
            self.up.retain(|e| e.0 != id(who) && e.1 != id(who));
            self.settle();
        }

        /// A meeting of `size`, everyone having come in by the first.
        fn of(size: u8, ceiling: usize) -> Self {
            let mut room = Self {
                members: vec![1],
                ceiling,
                ..Self::default()
            };
            for who in 2..=size {
                room.join(who, 1);
            }
            room
        }

        fn links_of(&self, who: u8) -> usize {
            let who = id(who);
            self.graph
                .edges
                .iter()
                .filter(|e| e.0 == who || e.1 == who)
                .count()
        }

        /// The fewest and the most links anyone has.
        fn spread(&self) -> (usize, usize) {
            let all = self.members.iter().map(|who| self.links_of(*who));
            (all.clone().min().unwrap_or(0), all.max().unwrap_or(0))
        }
    }

    #[test]
    fn the_most_a_graph_can_hold_is_the_moore_bound() {
        assert_eq!(most_within(2, 3), 7);
        assert_eq!(most_within(3, 2), 10);
        assert_eq!(most_within(5, 2), 26);
        assert_eq!(most_within(7, 2), 50);
        assert_eq!(most_within(usize::MAX, 9), usize::MAX);
    }

    #[test]
    fn the_target_is_one_hop_while_everyone_can_link_to_everyone() {
        assert_eq!(target_hops(1, 5), 0);
        assert_eq!(target_hops(2, 5), 1);
        assert_eq!(target_hops(6, 5), 1);
        assert_eq!(target_hops(7, 5), 2);
        assert_eq!(target_hops(26, 5), 2);
        assert_eq!(target_hops(27, 5), 3);
        assert_eq!(target_hops(100, 3), 6);
        assert_eq!(target_hops(5, 1), 2);
    }

    #[test]
    fn a_small_meeting_is_everyone_linked_to_everyone() {
        for size in 2..=6_u8 {
            let room = Room::of(size, 5);
            let pairs = usize::from(size) * usize::from(size - 1) / 2;
            assert_eq!(room.graph.edges.len(), pairs, "{size} members");
            assert_eq!(room.graph.hops, 1);
            assert!(room.graph.exposed.is_empty());
        }
    }

    #[test]
    fn nobody_is_alone_in_holding_a_meeting_together_whatever_its_size() {
        for (size, ceiling) in [(7, 5), (10, 3), (15, 5), (20, 3), (30, 5), (30, 7), (60, 5)] {
            let room = Room::of(size, ceiling);
            let (fewest, most) = room.spread();
            let said = format!("{size} members, {ceiling} links: {:?}", room.graph);
            assert!(room.graph.exposed.is_empty(), "{said}");
            assert!(room.graph.unwired.is_empty(), "{said}");
            assert!(fewest >= MIN_LINKS, "{said}");
            assert!(most <= ceiling, "{said}");
            assert!(room.graph.hops <= room.graph.target + 2, "{said}");
        }
    }

    #[test]
    fn whoever_everyone_came_in_by_is_left_with_no_more_links_than_anyone() {
        let room = Room::of(20, 5);
        assert!(room.links_of(1) <= 5, "{:?}", room.graph);
    }

    #[test]
    fn a_newcomer_hears_at_once_by_the_link_it_came_in_by() {
        let mut room = Room::of(12, 5);
        assert_eq!(room.links_of(1), 5);
        room.members.push(13);
        room.up.push(edge(13, 1));
        room.plan();
        assert!(room.graph.edges.contains(&edge(1, 13)));
        // And is given others, by which it is kept when that one is let go.
        assert!(room.links_of(13) > MIN_LINKS, "{:?}", room.graph);
        room.settle();
        assert!(room.links_of(1) <= 5);
        assert!(room.links_of(13) >= MIN_LINKS);
    }

    #[test]
    fn someone_joining_by_a_node_with_a_link_to_spare_takes_no_link_away() {
        let mut room = Room::of(9, 5);
        let by = (1..=9).min_by_key(|who| room.links_of(*who)).unwrap();
        assert!(room.links_of(by) < 5);
        let before = room.graph.edges.clone();
        room.members.push(10);
        room.up.push(edge(10, by));
        room.plan();
        for kept in &before {
            assert!(room.graph.edges.contains(kept), "{kept:?} was taken away");
        }
    }

    #[test]
    fn the_same_input_gives_the_same_graph_again() {
        let mut room = Room::of(17, 5);
        let before = room.graph.clone();
        room.plan();
        assert_eq!(room.graph, before);
        room.members.reverse();
        room.plan();
        assert_eq!(room.graph, before);
    }

    #[test]
    fn someone_leaving_parts_nobody_and_the_graph_is_made_whole() {
        let mut room = Room::of(15, 5);
        for who in [1, 7, 12] {
            room.members.retain(|member| *member != who);
            room.up.retain(|e| e.0 != id(who) && e.1 != id(who));
            room.plan();
            assert!(
                room.graph.unwired.is_empty(),
                "{who} left: {:?}",
                room.graph
            );
            room.leave(who);
            assert!(
                room.graph.exposed.is_empty(),
                "{who} left: {:?}",
                room.graph
            );
            assert!(room.spread().0 >= MIN_LINKS);
        }
    }

    #[test]
    fn a_pair_that_cannot_connect_is_given_no_link() {
        let mut room = Room {
            members: vec![1],
            ceiling: 5,
            blocked: vec![edge(2, 3), edge(3, 4)],
            ..Room::default()
        };
        for who in 2..=5 {
            room.join(who, 1);
        }
        assert!(!room.graph.edges.contains(&edge(2, 3)));
        assert!(!room.graph.edges.contains(&edge(3, 4)));
        assert!(room.graph.exposed.is_empty(), "{:?}", room.graph);
    }

    #[test]
    fn whoever_nobody_can_reach_is_named_and_the_rest_are_wired() {
        let mut room = Room {
            members: vec![1, 2, 3, 4],
            ceiling: 5,
            blocked: vec![edge(1, 4), edge(2, 4), edge(3, 4)],
            ..Room::default()
        };
        room.settle();
        assert_eq!(room.graph.unwired, vec![id(4)]);
        assert_eq!(room.graph.edges.len(), 3);
    }

    #[test]
    fn a_node_that_can_carry_less_is_given_less() {
        let mut room = Room {
            members: vec![1],
            ceiling: 5,
            allowances: BTreeMap::from([(id(3), 2), (id(4), 1)]),
            ..Room::default()
        };
        for who in 2..=12 {
            room.join(who, 1);
        }
        assert_eq!(room.links_of(3), 2);
        assert_eq!(room.links_of(4), 2, "nobody is given fewer than two");
        assert!(room.graph.exposed.is_empty(), "{:?}", room.graph);
    }

    #[test]
    fn a_hundred_who_arrive_together_are_wired_in_one_go() {
        let mut room = Room {
            members: (1..=100).collect(),
            ceiling: 5,
            ..Room::default()
        };
        room.plan();
        assert!(room.graph.exposed.is_empty());
        assert!(room.graph.unwired.is_empty());
        assert_eq!(room.spread(), (5, 5));
        assert!(
            room.graph.hops <= room.graph.target + 2,
            "{}",
            room.graph.hops
        );
    }

    /// How wide the meetings are that the rule makes of people who come in one at a
    /// time, all by the first: never more than a hop wider than the fewest that many
    /// could be within.
    #[test]
    fn people_who_come_in_one_by_one_are_no_more_than_a_hop_wider_than_they_could_be() {
        for ceiling in [3, 5, 7] {
            for size in [5, 7, 10, 15, 20, 30] {
                let room = Room::of(size, ceiling);
                let (fewest, most) = room.spread();
                println!(
                    "ceiling {ceiling} members {size:3}: links {fewest}-{most} ({} in all), hops {} (target {})",
                    room.graph.edges.len(),
                    room.graph.hops,
                    room.graph.target
                );
                assert!(room.graph.hops <= room.graph.target + 1);
            }
        }
    }

    #[test]
    fn links_the_graph_has_no_more_use_for_carry_sound_until_the_new_ones_do() {
        let (old, new) = (vec![edge(1, 2), edge(2, 3)], vec![edge(1, 2), edge(1, 3)]);
        let going = retiring(&new, &old, |_| true, |e| *e == edge(1, 2));
        assert_eq!(going, vec![edge(2, 3)]);
        // Once every link of the new graph carries, nothing is kept beside it.
        assert!(retiring(&new, &old, |_| true, |_| true).is_empty());
        // And a link that is gone is not kept.
        assert!(retiring(&new, &old, |_| false, |_| false).is_empty());
    }

    #[test]
    fn a_swap_gives_someone_a_link_it_had_not_for_one_it_had() {
        let room = Room::of(9, 3);
        let graph = &room.graph.edges;
        let (who, from, to) = a_swap(graph, |_, _| true, 0).unwrap();
        let has = |a: &ParticipantId, b: &ParticipantId| {
            graph.contains(&Edge(a.clone(), b.clone()))
                || graph.contains(&Edge(b.clone(), a.clone()))
        };
        assert!(has(&who, &from) && !has(&who, &to) && who != to);
        // Another turn, another change; and none where nobody can be joined.
        assert_ne!(a_swap(graph, |_, _| true, 1).unwrap(), (who, from, to));
        assert_eq!(a_swap(graph, |_, _| false, 0), None);
        // Nor where everyone is linked to everyone.
        assert_eq!(a_swap(&Room::of(4, 5).graph.edges, |_, _| true, 0), None);
    }
}
