//! The phase 1 wiring rule: which khefs peer, and the one tree audio is forwarded along.
//!
//! Deliberately simple (scored, capacity-aware plans come later), but it emits a real plan:
//!
//! - **Change as little as possible.** Every edge of the previous plan stays while both its
//!   ends are members and neither reports the other unreachable. Audio that is flowing is not
//!   disturbed by someone else joining.
//! - **Audio tree.** What is left of the previous tree is a set of pieces; the largest is
//!   grown by one edge at a time until it holds everyone. The edge chosen is the best by,
//!   in order: a link that is already up, then one not tried yet; the attachment point
//!   nearest the tree's middle; the lowest round-trip time; the lowest ids. No node gets
//!   more than [`MAX_AUDIO_DEGREE`] tree links unless that is the only way to reach someone.
//! - **The middle is the tree's own.** Depth is counted from the node of the tree that is
//!   least far from its farthest (the lower id of two), not from whoever conducts: the
//!   same tree is wired on in the same way whoever takes over the conducting.
//! - **A newcomer is moved once.** Someone new is hung from a link that is already up (the
//!   node that let it in), so that it hears at once, even where a place nearer the middle
//!   is free. If one is, the plan says so ([`Wiring::placing`]) and makes the two peers;
//!   when that link is up, the newcomer is hung there instead. Then, or if it cannot be,
//!   the newcomer is settled. Nobody settled is moved.
//! - **Peerings.** Every tree edge is a peering. Each node is then given peerings to its
//!   nearest nodes until it has [`MIN_PEERINGS`], so the control flood has a second path and
//!   a replacement tree edge is already connected when a neighbour leaves. Nodes that
//!   already have [`BUSY_PEERINGS`] are passed over while another will do.
//!
//! A pure function of its input: the same input gives the same wiring on every node.

use palaver_proto::{Edge, ParticipantId};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// Most audio tree links a node carries, unless a node can be reached no other way. Each link
/// carries at most N tracks each way, so this bounds a node's audio uplink.
pub const MAX_AUDIO_DEGREE: usize = 4;
/// Peerings every node is given where the graph allows.
pub const MIN_PEERINGS: usize = 2;
/// A node with this many peerings is passed over for extra ones while another will do.
///
/// Otherwise the node everyone joined through, to which they all hold a link that is up,
/// would be everyone's second peering and carry the whole control flood.
pub const BUSY_PEERINGS: usize = 6;

/// A connection one node says it holds to another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportedLink {
    pub from: ParticipantId,
    pub to: ParticipantId,
    pub rtt: Duration,
}

/// What the wiring is computed from.
#[derive(Debug, Clone, Default)]
pub struct Input {
    /// Everyone in the meeting. Order and duplicates do not matter.
    pub members: Vec<ParticipantId>,
    /// Where the first audio tree begins: whoever started the meeting. `None`, or a node
    /// that is not a member, means the lowest member id. A tree that exists is grown from
    /// its own middle, whoever this is.
    pub root: Option<ParticipantId>,
    /// Links as reported, by either end or both.
    pub links: Vec<ReportedLink>,
    /// Pairs where one node reports it cannot connect to the other, in either order.
    pub unreachable: Vec<Edge>,
    /// The peerings and audio tree of the plan in force, if any.
    pub previous_peerings: Vec<Edge>,
    pub previous_audio_overlay: Vec<Edge>,
    /// Who the plan in force was waiting to hang nearer the middle, each with the node
    /// to hang it from: [`Wiring::placing`] as it was.
    pub previous_placing: Vec<Edge>,
    /// Treat everyone at the edge of the tree as new, this once: each is hung nearer
    /// the middle if a place there is free. For rebalancing a tree by hand.
    pub unsettle: bool,
}

/// The result. Every edge has the lower id first; both lists are sorted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wiring {
    pub peerings: Vec<Edge>,
    pub audio_overlay: Vec<Edge>,
    /// Members the audio tree could not reach: every pair that would connect them is reported
    /// unreachable. Sorted.
    pub unwired: Vec<ParticipantId>,
    /// Newcomers that are to be hung nearer the middle of the tree once the link for it
    /// is up: each with the node to hang it from, in that order. The two are peers
    /// meanwhile. Sorted.
    pub placing: Vec<Edge>,
}

/// How good a pair is to wire, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Class {
    /// Connected now.
    Up,
    /// Not connected, and nobody says it cannot be.
    Untried,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Cost {
    class: Class,
    rtt: Duration,
}

const UNTRIED: Cost = Cost {
    class: Class::Untried,
    rtt: Duration::ZERO,
};

type Pair = (ParticipantId, ParticipantId);

fn pair(a: &ParticipantId, b: &ParticipantId) -> Pair {
    if a <= b {
        (a.clone(), b.clone())
    } else {
        (b.clone(), a.clone())
    }
}

/// What is known about the pairs of members.
struct Graph {
    members: BTreeSet<ParticipantId>,
    up: BTreeMap<Pair, Cost>,
    blocked: BTreeSet<Pair>,
}

impl Graph {
    fn new(input: &Input) -> Self {
        let members: BTreeSet<ParticipantId> = input.members.iter().cloned().collect();
        let both = |a: &ParticipantId, b: &ParticipantId| {
            a != b && members.contains(a) && members.contains(b)
        };
        let mut up: BTreeMap<Pair, Cost> = BTreeMap::new();
        for link in input.links.iter().filter(|l| both(&l.from, &l.to)) {
            let cost = Cost {
                class: Class::Up,
                rtt: link.rtt,
            };
            // Where the two ends disagree, believe the worse account.
            up.entry(pair(&link.from, &link.to))
                .and_modify(|held| *held = (*held).max(cost))
                .or_insert(cost);
        }
        let blocked = input
            .unreachable
            .iter()
            .filter(|e| both(&e.0, &e.1))
            .map(|e| pair(&e.0, &e.1))
            .collect();
        Self {
            members,
            up,
            blocked,
        }
    }

    /// The cost of wiring a pair, or `None` if it cannot be wired. A link that is up counts
    /// even if one end once reported the other unreachable.
    fn cost(&self, a: &ParticipantId, b: &ParticipantId) -> Option<Cost> {
        let key = pair(a, b);
        match self.up.get(&key) {
            Some(cost) => Some(*cost),
            None if self.blocked.contains(&key) => None,
            None => Some(UNTRIED),
        }
    }

    /// The edges of `previous` that may stay.
    fn kept(&self, previous: &[Edge]) -> BTreeSet<Pair> {
        previous
            .iter()
            .filter(|e| e.0 != e.1 && self.members.contains(&e.0) && self.members.contains(&e.1))
            .filter(|e| self.cost(&e.0, &e.1).is_some())
            .map(|e| pair(&e.0, &e.1))
            .collect()
    }
}

fn degrees(edges: &BTreeSet<Pair>) -> BTreeMap<ParticipantId, usize> {
    let mut out: BTreeMap<ParticipantId, usize> = BTreeMap::new();
    for (a, b) in edges {
        for end in [a, b] {
            let count = out.entry(end.clone()).or_default();
            *count = count.saturating_add(1);
        }
    }
    out
}

fn degree(degrees: &BTreeMap<ParticipantId, usize>, node: &ParticipantId) -> usize {
    degrees.get(node).copied().unwrap_or(0)
}

/// Distance in edges from `root` to every node `edges` connects it to, `root` included.
fn depths(edges: &BTreeSet<Pair>, root: &ParticipantId) -> BTreeMap<ParticipantId, usize> {
    let mut neighbours: BTreeMap<&ParticipantId, Vec<&ParticipantId>> = BTreeMap::new();
    for (a, b) in edges {
        neighbours.entry(a).or_default().push(b);
        neighbours.entry(b).or_default().push(a);
    }
    let mut out = BTreeMap::from([(root.clone(), 0usize)]);
    let mut frontier = vec![root];
    let mut depth = 0usize;
    while !frontier.is_empty() {
        depth = depth.saturating_add(1);
        let mut next = Vec::new();
        for node in frontier {
            for other in neighbours.get(node).into_iter().flatten() {
                if !out.contains_key(*other) {
                    out.insert((*other).clone(), depth);
                    next.push(*other);
                }
            }
        }
        frontier = next;
    }
    out
}

/// The middle of the tree: of its largest piece, the node least far from its farthest;
/// of two such, the lower id. `None` if there is no tree.
fn middle(edges: &BTreeSet<Pair>) -> Option<ParticipantId> {
    let nodes: BTreeSet<&ParticipantId> = edges.iter().flat_map(|(a, b)| [a, b]).collect();
    nodes
        .into_iter()
        .map(|node| {
            let reached = depths(edges, node);
            let farthest = reached.values().copied().max().unwrap_or(0);
            (core::cmp::Reverse(reached.len()), farthest, node)
        })
        .min()
        .map(|(_, _, node)| node.clone())
}

/// Hang `who` from `to` in place of the node it hangs from, if that is nearer the middle
/// of the tree and the link for it is up. Returns whether `who` is still to be waited
/// for: not if it was moved, nor if it cannot or need not be.
fn place(
    graph: &Graph,
    root: &ParticipantId,
    tree: &mut BTreeSet<Pair>,
    (who, to): (&ParticipantId, &ParticipantId),
) -> bool {
    let degrees = degrees(tree);
    let depth = depths(tree, root);
    // Only someone at the edge is moved: nothing hangs from it to be moved with it.
    let held = tree
        .iter()
        .find(|(a, b)| a == who || b == who)
        .filter(|_| degree(&degrees, who) == 1)
        .cloned();
    let Some(held) = held else {
        return false;
    };
    let from = if held.0 == *who { &held.1 } else { &held.0 };
    let nearer = match (depth.get(to), depth.get(from)) {
        (Some(to), Some(from)) => to < from,
        _ => false,
    };
    let free = degree(&degrees, to) < MAX_AUDIO_DEGREE;
    match graph.cost(who, to) {
        Some(cost) if nearer && free => {
            if cost.class == Class::Up {
                tree.remove(&held);
                tree.insert(pair(who, to));
            }
            cost.class != Class::Up
        }
        _ => false,
    }
}

/// For each of `newcomers` hung at the edge of the tree, a place nearer its middle, if
/// one is free and can be linked to: (who, to hang from whom). `waiting` are those
/// already being waited for, whose places are spoken for.
fn nearer_places(
    graph: &Graph,
    root: &ParticipantId,
    tree: &BTreeSet<Pair>,
    newcomers: &[ParticipantId],
    waiting: &[(ParticipantId, ParticipantId)],
) -> Vec<(ParticipantId, ParticipantId)> {
    let depth = depths(tree, root);
    let mut degrees = degrees(tree);
    let mut unsettled: BTreeSet<&ParticipantId> = waiting.iter().map(|(who, _)| who).collect();
    for (_, to) in waiting {
        let count = degrees.entry(to.clone()).or_default();
        *count = count.saturating_add(1);
    }
    let mut out = Vec::new();
    for who in newcomers {
        let held = tree.iter().find(|(a, b)| a == who || b == who);
        let Some(held) = held.filter(|_| degree(&degrees, who) == 1) else {
            continue;
        };
        let from = if held.0 == *who { &held.1 } else { &held.0 };
        let Some(now) = depth.get(from) else {
            continue;
        };
        // Not from another who may itself be moved.
        let best = depth
            .iter()
            .filter(|(to, at)| *at < now && *to != who && !unsettled.contains(to))
            .filter(|(to, _)| degree(&degrees, to) < MAX_AUDIO_DEGREE)
            .filter_map(|(to, at)| Some((*at, graph.cost(who, to)?, to)))
            .min();
        if let Some((.., to)) = best {
            let count = degrees.entry(to.clone()).or_default();
            *count = count.saturating_add(1);
            out.push((who.clone(), to.clone()));
        }
        unsettled.insert(who);
    }
    out
}

/// Drop edges that would close a loop, so what is kept of an old tree is still loop-free
/// even if the old plan was not. Returns the edges kept.
fn loop_free(edges: BTreeSet<Pair>) -> BTreeSet<Pair> {
    // Which piece each node is in, named by one of its nodes. Joining two pieces renames one.
    let mut piece: BTreeMap<ParticipantId, ParticipantId> = BTreeMap::new();
    let mut out = BTreeSet::new();
    for edge in edges {
        let a = piece.get(&edge.0).unwrap_or(&edge.0).clone();
        let b = piece.get(&edge.1).unwrap_or(&edge.1).clone();
        if a == b {
            continue;
        }
        for name in piece.values_mut().filter(|name| **name == b) {
            *name = a.clone();
        }
        piece.insert(edge.0.clone(), a.clone());
        piece.insert(edge.1.clone(), a);
        out.insert(edge);
    }
    out
}

/// Grow the piece of `tree` that holds `root` until it holds every member it can.
fn grow_tree(graph: &Graph, root: &ParticipantId, tree: &mut BTreeSet<Pair>) {
    loop {
        let inside = depths(tree, root);
        if inside.len() >= graph.members.len() {
            return;
        }
        let degrees = degrees(tree);
        let mut best = None;
        for (from, depth) in &inside {
            for to in graph.members.iter().filter(|m| !inside.contains_key(*m)) {
                let Some(cost) = graph.cost(from, to) else {
                    continue;
                };
                let crowded = degree(&degrees, from) >= MAX_AUDIO_DEGREE
                    || degree(&degrees, to) >= MAX_AUDIO_DEGREE;
                let key = (crowded, cost.class, *depth, cost.rtt, from, to);
                if best.as_ref().is_none_or(|held| key < *held) {
                    best = Some(key);
                }
            }
        }
        match best {
            Some((.., from, to)) => tree.insert(pair(from, to)),
            None => return,
        };
    }
}

/// Give every node its nearest peers until it has [`MIN_PEERINGS`].
fn add_peerings(graph: &Graph, peerings: &mut BTreeSet<Pair>) {
    let mut degrees = degrees(peerings);
    for node in &graph.members {
        while degree(&degrees, node) < MIN_PEERINGS {
            let best = graph
                .members
                .iter()
                .filter(|other| *other != node && !peerings.contains(&pair(node, other)))
                .filter_map(|other| {
                    let cost = graph.cost(node, other)?;
                    let peers = degree(&degrees, other);
                    Some((peers >= BUSY_PEERINGS, cost, peers, other))
                })
                .min();
            let Some((.., other)) = best else {
                break;
            };
            peerings.insert(pair(node, other));
            for end in [node, other] {
                let count = degrees.entry(end.clone()).or_default();
                *count = count.saturating_add(1);
            }
        }
    }
}

fn edges(pairs: BTreeSet<Pair>) -> Vec<Edge> {
    pairs.into_iter().map(|(a, b)| Edge(a, b)).collect()
}

/// A rule that wires a meeting: [`wire`], or another in its place.
pub type Rule = fn(&Input) -> Wiring;

/// The links that go on carrying audio beside `tree` while it replaces the tree before.
///
/// They are those of `held` (the tree in force, and what was already on its way out)
/// that `tree` has no more use for and that are still `usable`.
///
/// None once every link of `tree` is `carried`: what replaces them is in place, and
/// they can be let go with nothing lost. Until then a voice crosses the old links as
/// it did, and the new ones as they come up; a khef passes each packet on once.
/// Sorted, each with the lower id first.
#[must_use]
pub fn retiring(
    tree: &[Edge],
    held: &[Edge],
    usable: impl Fn(&Edge) -> bool,
    carried: impl Fn(&Edge) -> bool,
) -> Vec<Edge> {
    if tree.iter().all(&carried) {
        return Vec::new();
    }
    let tree: BTreeSet<Pair> = tree.iter().map(|edge| pair(&edge.0, &edge.1)).collect();
    let going: BTreeSet<Pair> = held
        .iter()
        .filter(|edge| usable(edge))
        .map(|edge| pair(&edge.0, &edge.1))
        .filter(|edge| !tree.contains(edge))
        .collect();
    edges(going)
}

/// A move to make in `tree` for the sake of making one: someone at its edge, other than
/// `root`, taken from the node they hang from and hung from another.
///
/// Given as (who, from whom, to whom). The other is one with room for another link of
/// the tree, that `can` be joined to who is moved. `turn` chooses among the moves
/// there are, so that asking again with the next number makes another. `None` where
/// there is none to make: a meeting of two, say.
#[must_use]
pub fn a_move(
    tree: &[Edge],
    root: &ParticipantId,
    can: impl Fn(&ParticipantId, &ParticipantId) -> bool,
    turn: usize,
) -> Option<(ParticipantId, ParticipantId, ParticipantId)> {
    let tree: BTreeSet<Pair> = tree.iter().map(|edge| pair(&edge.0, &edge.1)).collect();
    let degrees = degrees(&tree);
    let mut moves = Vec::new();
    for (a, b) in &tree {
        // Whichever end of the link has no other is at the edge, and hangs from the other.
        for (who, from) in [(a, b), (b, a)] {
            if who == root || degree(&degrees, who) != 1 {
                continue;
            }
            let others = degrees.keys().filter(|to| *to != who && *to != from);
            for to in others {
                if degree(&degrees, to) < MAX_AUDIO_DEGREE && can(who, to) {
                    moves.push((who.clone(), from.clone(), to.clone()));
                }
            }
        }
    }
    moves.sort();
    let chosen = turn.checked_rem(moves.len())?;
    moves.into_iter().nth(chosen)
}

/// Compute the peerings and the audio tree.
#[must_use]
pub fn wire(input: &Input) -> Wiring {
    let graph = Graph::new(input);
    let mut tree = loop_free(graph.kept(&input.previous_audio_overlay));
    let first = input
        .root
        .as_ref()
        .filter(|root| graph.members.contains(*root))
        .or_else(|| graph.members.first());
    // The middle is that of the tree of those settled: someone hung where they hear at
    // once, and waiting to be hung nearer, does not move the middle towards themselves.
    let waiting: BTreeSet<&ParticipantId> =
        input.previous_placing.iter().map(|edge| &edge.0).collect();
    let mut settled = tree.clone();
    settled.retain(|(a, b)| !waiting.contains(a) && !waiting.contains(b));
    let root = middle(&settled).or_else(|| middle(&tree));
    let Some(root) = root.or_else(|| first.cloned()) else {
        return Wiring::default();
    };
    let root = &root;

    // Those the plan before was waiting to hang nearer the middle: hung there if the
    // link is up, waited for still if it may yet be, and settled where they are if not.
    let both = |edge: &&Edge| graph.members.contains(&edge.0) && graph.members.contains(&edge.1);
    let mut placing: Vec<(ParticipantId, ParticipantId)> = Vec::new();
    for Edge(who, to) in input.previous_placing.iter().filter(both) {
        if place(&graph, root, &mut tree, (who, to)) {
            placing.push((who.clone(), to.clone()));
        }
    }

    let before = depths(&tree, root);
    grow_tree(&graph, root, &mut tree);
    // Pieces of the old tree that could not be joined to the root carry no audio; drop them.
    let reached = depths(&tree, root);
    tree.retain(|(a, _)| reached.contains_key(a));
    // Someone new: not of the tree before. One whose place in it was lost with a node
    // that left is hung again, and is not new.
    let old: BTreeSet<&ParticipantId> = input
        .previous_audio_overlay
        .iter()
        .flat_map(|edge| [&edge.0, &edge.1])
        .collect();
    let new = |node: &&ParticipantId| {
        input.unsettle || (!before.contains_key(*node) && !old.contains(node))
    };
    let waited: BTreeSet<&ParticipantId> = placing.iter().map(|(who, _)| who).collect();
    let newcomers: Vec<ParticipantId> = reached
        .keys()
        .filter(|node| new(node) && !waited.contains(node))
        .cloned()
        .collect();
    // Where the link for it is up already, there is nothing to wait for.
    for (who, to) in nearer_places(&graph, root, &tree, &newcomers, &placing) {
        if place(&graph, root, &mut tree, (&who, &to)) {
            placing.push((who, to));
        }
    }
    placing.sort();

    let mut peerings = graph.kept(&input.previous_peerings);
    peerings.extend(tree.iter().cloned());
    peerings.extend(placing.iter().map(|(who, to)| pair(who, to)));
    add_peerings(&graph, &mut peerings);

    Wiring {
        peerings: edges(peerings),
        audio_overlay: edges(tree),
        unwired: graph
            .members
            .iter()
            .filter(|m| !reached.contains_key(*m))
            .cloned()
            .collect(),
        placing: placing.into_iter().map(|(who, to)| Edge(who, to)).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u8) -> ParticipantId {
        ParticipantId::new(&[n]).unwrap()
    }

    fn ids(range: core::ops::RangeInclusive<u8>) -> Vec<ParticipantId> {
        range.map(id).collect()
    }

    fn edge(a: u8, b: u8) -> Edge {
        Edge(id(a), id(b))
    }

    fn direct(from: u8, to: u8, rtt_ms: u64) -> ReportedLink {
        ReportedLink {
            from: id(from),
            to: id(to),
            rtt: Duration::from_millis(rtt_ms),
        }
    }

    /// The wiring that follows `previous` when the rest of the input is `input`.
    fn rewire(previous: &Wiring, input: Input) -> Wiring {
        wire(&Input {
            previous_peerings: previous.peerings.clone(),
            previous_audio_overlay: previous.audio_overlay.clone(),
            previous_placing: previous.placing.clone(),
            ..input
        })
    }

    /// Every pair of `nodes` linked, both ways.
    fn all_linked(nodes: &[u8]) -> Vec<ReportedLink> {
        let mut links = Vec::new();
        for a in nodes {
            for b in nodes.iter().filter(|b| *b != a) {
                links.push(direct(*a, *b, 10));
            }
        }
        links
    }

    /// A star about 1 with 2 and 3, and 4 hung from 3: its middle is 1, and 2 is at
    /// its edge with room to spare.
    fn star_and_one() -> Wiring {
        let star = wire(&Input {
            members: ids(1..=4),
            root: Some(id(1)),
            links: all_linked(&[1, 2, 3])
                .into_iter()
                .chain([direct(3, 4, 10), direct(4, 3, 10)])
                .collect(),
            previous_audio_overlay: vec![edge(1, 2), edge(1, 3), edge(3, 4)],
            ..Input::default()
        });
        assert_eq!(star.audio_overlay, [edge(1, 2), edge(1, 3), edge(3, 4)]);
        assert_eq!(star.placing, []);
        star
    }

    #[test]
    fn the_tree_is_grown_from_its_own_middle_whoever_conducts() {
        // A line 1-2-3-4-5: its middle is 3. Someone new, linked to nobody yet, is hung
        // from 3 whoever the first tree began with.
        let line = vec![edge(1, 2), edge(2, 3), edge(3, 4), edge(4, 5)];
        let wired = |root: u8| {
            wire(&Input {
                members: ids(1..=6),
                root: Some(id(root)),
                previous_audio_overlay: line.clone(),
                ..Input::default()
            })
        };
        let from_one = wired(1);
        assert!(from_one.audio_overlay.contains(&edge(3, 6)));
        assert_eq!(wired(5), from_one);
        assert_eq!(wired(6), from_one);
    }

    #[test]
    fn a_newcomer_is_hung_where_it_hears_at_once_and_moved_once_nearer_the_middle() {
        let star = star_and_one();
        // 5 comes in through 4, at the far edge: that link is up, and it is hung there.
        let up = |more: Vec<ReportedLink>| -> Vec<ReportedLink> {
            let mut links = all_linked(&[1, 2, 3]);
            links.extend([direct(3, 4, 10), direct(4, 3, 10)]);
            links.extend([direct(4, 5, 10), direct(5, 4, 10)]);
            links.extend(more);
            links
        };
        let input = |links| Input {
            members: ids(1..=5),
            links,
            ..Input::default()
        };
        let joined = rewire(&star, input(up(vec![])));
        assert_sound(&joined, &ids(1..=5));
        assert!(joined.audio_overlay.contains(&edge(4, 5)));
        // A place at the middle is free: the plan says it is wanted, and makes the peers.
        assert_eq!(joined.placing, [Edge(id(5), id(1))]);
        assert!(joined.peerings.contains(&edge(1, 5)));
        // Until that link is up nothing moves.
        let waiting = rewire(&joined, input(up(vec![])));
        assert_eq!(waiting.audio_overlay, joined.audio_overlay);
        assert_eq!(waiting.placing, joined.placing);
        // When it is, 5 is hung from 1, and is settled.
        let placed = rewire(
            &waiting,
            input(up(vec![direct(1, 5, 10), direct(5, 1, 10)])),
        );
        assert_sound(&placed, &ids(1..=5));
        assert!(placed.audio_overlay.contains(&edge(1, 5)));
        assert!(!placed.audio_overlay.contains(&edge(4, 5)));
        assert_eq!(placed.placing, []);
        // Nobody else was moved for it.
        for kept in &star.audio_overlay {
            assert!(placed.audio_overlay.contains(kept), "{kept:?}");
        }
    }

    #[test]
    fn a_newcomer_that_cannot_be_moved_is_settled_where_it_is() {
        let star = star_and_one();
        let mut links = all_linked(&[1, 2, 3]);
        links.extend([direct(3, 4, 10), direct(4, 3, 10)]);
        links.extend([direct(4, 5, 10), direct(5, 4, 10)]);
        let input = |unreachable| Input {
            members: ids(1..=5),
            links: links.clone(),
            unreachable,
            ..Input::default()
        };
        let joined = rewire(&star, input(vec![]));
        assert_eq!(joined.placing, [Edge(id(5), id(1))]);
        // The link to the middle cannot be made: 5 stays, and is asked nothing more.
        let stuck = rewire(&joined, input(vec![edge(1, 5)]));
        assert_eq!(stuck.audio_overlay, joined.audio_overlay);
        assert_eq!(stuck.placing, []);
        // Nor is it thought of again later, though other places are free.
        let later = rewire(&stuck, input(vec![edge(1, 5)]));
        assert_eq!(later.audio_overlay, joined.audio_overlay);
        assert_eq!(later.placing, []);
    }

    #[test]
    fn nobody_settled_is_moved_though_a_nearer_place_is_free() {
        // 4 hangs from 3 and is linked to 1, which has room. It was not new: it stays.
        let star = star_and_one();
        let mut links = all_linked(&[1, 2, 3, 4]);
        links.retain(|link| !(link.from == id(2) && link.to == id(4)));
        let again = rewire(
            &star,
            Input {
                members: ids(1..=4),
                links,
                ..Input::default()
            },
        );
        assert_eq!(again.audio_overlay, star.audio_overlay);
        assert_eq!(again.placing, []);
    }

    #[test]
    fn asked_to_everyone_at_the_edge_is_treated_as_new_this_once() {
        // A line of five, all linked: its middle is 3, which has room for both ends.
        let line = Wiring {
            audio_overlay: vec![edge(1, 2), edge(2, 3), edge(3, 4), edge(4, 5)],
            ..Wiring::default()
        };
        let input = |unsettle| Input {
            members: ids(1..=5),
            links: all_linked(&[1, 2, 3, 4, 5]),
            unsettle,
            ..Input::default()
        };
        // Left alone, nobody is moved.
        assert_eq!(
            rewire(&line, input(false)).audio_overlay,
            line.audio_overlay
        );
        // Asked, the two at the ends are hung from the middle: at once, the links being up.
        let done = rewire(&line, input(true));
        assert_sound(&done, &ids(1..=5));
        assert_eq!(
            done.audio_overlay,
            [edge(1, 3), edge(2, 3), edge(3, 4), edge(3, 5)]
        );
        assert_eq!(done.placing, []);
        // Where a link is still to be made, that one is waited for as a newcomer is.
        let mut links = all_linked(&[1, 2, 3, 4, 5]);
        let ends = [id(3), id(5)];
        links.retain(|link| !(ends.contains(&link.from) && ends.contains(&link.to)));
        let waits = rewire(
            &line,
            Input {
                links,
                ..input(true)
            },
        );
        assert!(waits.audio_overlay.contains(&edge(1, 3)));
        assert!(waits.audio_overlay.contains(&edge(4, 5)));
        assert_eq!(waits.placing, [Edge(id(5), id(3))]);
    }

    #[test]
    fn someone_whose_place_was_lost_with_another_is_hung_again_and_not_moved_after() {
        // 3 leaves; 4, which hung from it, is hung again by a link that is up (to 2).
        let star = star_and_one();
        let mut links = all_linked(&[1, 2]);
        links.extend([direct(2, 4, 10), direct(4, 2, 10)]);
        let after = rewire(
            &star,
            Input {
                members: vec![id(1), id(2), id(4)],
                links,
                ..Input::default()
            },
        );
        assert_eq!(after.audio_overlay, [edge(1, 2), edge(2, 4)]);
        assert_eq!(after.placing, [], "it is not new");
    }

    /// Panics unless `wiring` is sound for `members`: the audio edges form one tree over all
    /// of them, every audio edge is a peering, and edges are in canonical order.
    fn assert_sound(wiring: &Wiring, members: &[ParticipantId]) {
        assert_eq!(wiring.unwired, [], "everyone is wired");
        let tree: BTreeSet<Pair> = wiring
            .audio_overlay
            .iter()
            .map(|e| (e.0.clone(), e.1.clone()))
            .collect();
        assert_eq!(
            tree.len(),
            members.len().saturating_sub(1),
            "a tree has n-1 edges"
        );
        if let Some(first) = members.first() {
            assert_eq!(
                depths(&tree, first).len(),
                members.len(),
                "the tree is connected"
            );
        }
        for e in wiring.peerings.iter().chain(&wiring.audio_overlay) {
            assert!(e.0 < e.1, "lower id first: {e:?}");
            assert!(members.contains(&e.0) && members.contains(&e.1));
        }
        for e in &wiring.audio_overlay {
            assert!(
                wiring.peerings.contains(e),
                "audio edge {e:?} is not a peering"
            );
        }
        let sorted = |list: &[Edge]| {
            list.windows(2)
                .all(|w| (&w[0].0, &w[0].1) < (&w[1].0, &w[1].1))
        };
        assert!(sorted(&wiring.peerings) && sorted(&wiring.audio_overlay));
    }

    #[test]
    fn nobody_and_one_node_need_no_wiring() {
        assert_eq!(wire(&Input::default()), Wiring::default());
        let alone = wire(&Input {
            members: ids(1..=1),
            ..Input::default()
        });
        assert_eq!(alone, Wiring::default());
    }

    #[test]
    fn two_nodes_get_the_one_edge() {
        let w = wire(&Input {
            members: ids(1..=2),
            ..Input::default()
        });
        assert_eq!(w.audio_overlay, [edge(1, 2)]);
        assert_eq!(w.peerings, [edge(1, 2)]);
    }

    #[test]
    fn a_joiner_is_attached_by_the_link_it_already_has() {
        // 1 and 2 are wired; 3 joined through 2.
        let before = wire(&Input {
            members: ids(1..=2),
            root: Some(id(1)),
            links: vec![direct(1, 2, 2)],
            ..Input::default()
        });
        let after = rewire(
            &before,
            Input {
                members: ids(1..=3),
                root: Some(id(1)),
                links: vec![direct(1, 2, 2), direct(3, 2, 2)],
                ..Input::default()
            },
        );
        assert_eq!(after.audio_overlay, [edge(1, 2), edge(2, 3)]);
        // Its second peering is the only other node.
        assert_eq!(after.peerings, [edge(1, 2), edge(1, 3), edge(2, 3)]);
        assert_sound(&after, &ids(1..=3));
    }

    #[test]
    fn nothing_changes_for_others_when_someone_joins() {
        let mut wiring = Wiring::default();
        for n in 2..=30u8 {
            let next = rewire(
                &wiring,
                Input {
                    members: ids(1..=n),
                    root: Some(id(1)),
                    ..Input::default()
                },
            );
            assert_sound(&next, &ids(1..=n));
            for e in &wiring.audio_overlay {
                assert!(next.audio_overlay.contains(e), "{e:?} was dropped at {n}");
            }
            for e in &wiring.peerings {
                assert!(next.peerings.contains(e), "{e:?} was dropped at {n}");
            }
            assert_eq!(next.audio_overlay.len(), wiring.audio_overlay.len() + 1);
            wiring = next;
        }
    }

    #[test]
    fn the_tree_is_bounded_in_degree_and_shallow() {
        let members = ids(1..=50);
        let w = wire(&Input {
            members: members.clone(),
            root: Some(id(1)),
            ..Input::default()
        });
        assert_sound(&w, &members);
        let tree: BTreeSet<Pair> = w
            .audio_overlay
            .iter()
            .map(|e| (e.0.clone(), e.1.clone()))
            .collect();
        let most = degrees(&tree).into_values().max().unwrap();
        assert_eq!(most, MAX_AUDIO_DEGREE);
        // Root with 4 children, then 3 each: 4 + 12 + 36 >= 49, so depth 3.
        let deepest = depths(&tree, &id(1)).into_values().max().unwrap();
        assert_eq!(deepest, 3);
    }

    #[test]
    fn every_node_gets_two_peerings_where_there_are_three_or_more() {
        for n in 3..=20u8 {
            let members = ids(1..=n);
            let w = wire(&Input {
                members: members.clone(),
                ..Input::default()
            });
            let pairs: BTreeSet<Pair> = w
                .peerings
                .iter()
                .map(|e| (e.0.clone(), e.1.clone()))
                .collect();
            let degrees = degrees(&pairs);
            for m in &members {
                assert!(degree(&degrees, m) >= MIN_PEERINGS, "node {m:?} of {n}");
            }
        }
    }

    #[test]
    fn extra_peerings_are_spread_rather_than_piled_on_one_node() {
        let members = ids(1..=30);
        let w = wire(&Input {
            members,
            ..Input::default()
        });
        let pairs: BTreeSet<Pair> = w
            .peerings
            .iter()
            .map(|e| (e.0.clone(), e.1.clone()))
            .collect();
        let most = degrees(&pairs).into_values().max().unwrap();
        assert!(most <= MAX_AUDIO_DEGREE + 2, "a node has {most} peerings");
    }

    #[test]
    fn a_link_that_is_up_beats_an_untried_pair() {
        // 3 can attach to 1 (untried, nearer the root) or to 2 (up).
        let base = Input {
            members: ids(1..=3),
            root: Some(id(1)),
            previous_audio_overlay: vec![edge(1, 2)],
            ..Input::default()
        };
        let w = wire(&Input {
            links: vec![direct(2, 3, 40)],
            ..base.clone()
        });
        assert_eq!(w.audio_overlay, [edge(1, 2), edge(2, 3)]);
        // With no link up, the untried pair nearer the root is preferred.
        let w = wire(&base);
        assert_eq!(w.audio_overlay, [edge(1, 2), edge(1, 3)]);
    }

    #[test]
    fn among_equal_links_the_lowest_round_trip_time_wins() {
        // 4 has direct links to 2 and 3, both one step from the root.
        let w = wire(&Input {
            members: ids(1..=4),
            root: Some(id(1)),
            links: vec![direct(4, 2, 30), direct(4, 3, 8)],
            previous_audio_overlay: vec![edge(1, 2), edge(1, 3)],
            ..Input::default()
        });
        assert!(w.audio_overlay.contains(&edge(3, 4)), "{w:?}");
    }

    #[test]
    fn where_the_two_ends_disagree_the_worse_account_is_believed() {
        // 4 has links to 2 and 3. 2 says theirs takes 5 ms and 4 says 50; both ends of the
        // other say 20. The slower account of the first is believed, so the second wins.
        let w = wire(&Input {
            members: ids(1..=4),
            root: Some(id(1)),
            links: vec![
                direct(2, 4, 5),
                direct(4, 2, 50),
                direct(3, 4, 20),
                direct(4, 3, 20),
            ],
            previous_audio_overlay: vec![edge(1, 2), edge(1, 3)],
            ..Input::default()
        });
        assert!(w.audio_overlay.contains(&edge(3, 4)), "{w:?}");
    }

    #[test]
    fn the_three_node_line_with_no_link_between_the_ends() {
        // A-B-C where A and C cannot connect: B is in the middle, and nobody has two peerings
        // forced on a pair that cannot connect.
        let w = wire(&Input {
            members: ids(1..=3),
            root: Some(id(1)),
            links: vec![direct(1, 2, 3), direct(2, 3, 3)],
            unreachable: vec![edge(1, 3)],
            ..Input::default()
        });
        assert_eq!(w.audio_overlay, [edge(1, 2), edge(2, 3)]);
        assert_eq!(w.peerings, [edge(1, 2), edge(2, 3)]);
        assert_sound(&w, &ids(1..=3));
    }

    #[test]
    fn when_a_middle_node_leaves_the_pieces_are_rejoined_and_kept_whole() {
        let members = ids(1..=20);
        let before = wire(&Input {
            members: members.clone(),
            root: Some(id(1)),
            ..Input::default()
        });
        // Node 2 is a child of the root with children of its own.
        assert!(before.audio_overlay.iter().any(|e| e.0 == id(2)));
        let left: Vec<ParticipantId> = members.into_iter().filter(|m| *m != id(2)).collect();
        let after = rewire(
            &before,
            Input {
                members: left.clone(),
                root: Some(id(1)),
                ..Input::default()
            },
        );
        assert_sound(&after, &left);
        for e in &before.audio_overlay {
            if e.0 != id(2) && e.1 != id(2) {
                assert!(after.audio_overlay.contains(e), "{e:?} was dropped");
            }
        }
        assert!(after.peerings.iter().all(|e| e.0 != id(2) && e.1 != id(2)));
    }

    #[test]
    fn an_edge_reported_unreachable_is_replaced() {
        let before = wire(&Input {
            members: ids(1..=4),
            root: Some(id(1)),
            ..Input::default()
        });
        assert!(before.audio_overlay.contains(&edge(1, 4)));
        let after = rewire(
            &before,
            Input {
                members: ids(1..=4),
                root: Some(id(1)),
                unreachable: vec![edge(4, 1)],
                ..Input::default()
            },
        );
        assert!(!after.audio_overlay.contains(&edge(1, 4)));
        assert!(!after.peerings.contains(&edge(1, 4)));
        assert_sound(&after, &ids(1..=4));
    }

    #[test]
    fn a_link_that_is_up_counts_even_if_once_reported_unreachable() {
        let w = wire(&Input {
            members: ids(1..=2),
            links: vec![direct(1, 2, 4)],
            unreachable: vec![edge(2, 1)],
            ..Input::default()
        });
        assert_eq!(w.audio_overlay, [edge(1, 2)]);
    }

    #[test]
    fn a_node_nobody_can_reach_is_reported_and_the_rest_are_wired() {
        let w = wire(&Input {
            members: ids(1..=4),
            root: Some(id(1)),
            unreachable: vec![edge(4, 1), edge(4, 2), edge(3, 4)],
            ..Input::default()
        });
        assert_eq!(w.unwired, [id(4)]);
        assert_eq!(w.audio_overlay.len(), 2);
        assert!(w.peerings.iter().all(|e| e.1 != id(4)));
    }

    #[test]
    fn a_node_reachable_only_through_a_crowded_node_is_still_attached() {
        // 6 can reach only the root, which already has MAX_AUDIO_DEGREE tree links.
        let w = wire(&Input {
            members: ids(1..=6),
            root: Some(id(1)),
            unreachable: (2..=5).map(|n| edge(6, n)).collect(),
            previous_audio_overlay: (2..=5).map(|n| edge(1, n)).collect(),
            ..Input::default()
        });
        assert!(w.audio_overlay.contains(&edge(1, 6)));
        assert_sound(&w, &ids(1..=6));
    }

    #[test]
    fn a_previous_tree_with_a_loop_or_strangers_is_repaired() {
        let w = wire(&Input {
            members: ids(1..=3),
            root: Some(id(1)),
            previous_audio_overlay: vec![
                edge(1, 2),
                edge(2, 3),
                edge(3, 1),
                edge(3, 9),
                edge(2, 2),
            ],
            previous_peerings: vec![edge(1, 9)],
            ..Input::default()
        });
        assert_sound(&w, &ids(1..=3));
    }

    #[test]
    fn the_result_does_not_depend_on_the_order_of_the_input() {
        let forward = Input {
            members: ids(1..=12),
            root: Some(id(5)),
            links: vec![direct(1, 2, 3), direct(7, 3, 9), direct(4, 12, 1)],
            unreachable: vec![edge(1, 5), edge(8, 9)],
            ..Input::default()
        };
        let mut backward = forward.clone();
        backward.members.reverse();
        backward.members.push(id(3)); // a duplicate
        backward.links.reverse();
        backward.unreachable = vec![edge(9, 8), edge(5, 1)];
        assert_eq!(wire(&forward), wire(&backward));
        assert_sound(&wire(&forward), &ids(1..=12));
    }

    #[test]
    fn a_root_that_is_not_a_member_falls_back_to_the_lowest_id() {
        let w = wire(&Input {
            members: ids(1..=5),
            root: Some(id(9)),
            ..Input::default()
        });
        assert_sound(&w, &ids(1..=5));
    }

    #[test]
    fn the_node_everyone_joined_through_does_not_become_everyones_second_peering() {
        // Everyone holds an up, direct link to node 1, as after joining through it.
        let members = ids(1..=30);
        let w = wire(&Input {
            members: members.clone(),
            root: Some(id(1)),
            links: (2..=30).map(|n| direct(n, 1, 2)).collect(),
            ..Input::default()
        });
        assert_sound(&w, &members);
        let hub = w.peerings.iter().filter(|e| e.0 == id(1)).count();
        assert!(hub <= BUSY_PEERINGS, "node 1 has {hub} peerings");
    }

    #[test]
    fn a_link_the_tree_has_no_more_use_for_is_kept_until_the_new_tree_carries() {
        // Node 4 is moved from under node 1 to under node 2.
        let held = [edge(1, 2), edge(1, 3), edge(1, 4)];
        let tree = [edge(1, 2), edge(1, 3), edge(2, 4)];
        let new = edge(2, 4);
        let (yes, no) = (|_: &Edge| true, |_: &Edge| false);
        // Until the new link carries, the old one goes on beside the tree.
        let not_yet = |e: &Edge| *e != new;
        assert_eq!(retiring(&tree, &held, yes, not_yet), [edge(1, 4)]);
        // Once it does, the old one is let go.
        assert_eq!(retiring(&tree, &held, yes, yes), []);
        // A link that has gone cannot be kept, whatever the tree still lacks.
        assert_eq!(retiring(&tree, &held, no, not_yet), []);
        // What was already on its way out stays so, written either way round.
        let held = [edge(1, 2), edge(1, 3), edge(2, 4), Edge(id(4), id(1))];
        assert_eq!(retiring(&tree, &held, yes, not_yet), [edge(1, 4)]);
        // A tree that is as it was has nothing to let go.
        assert_eq!(retiring(&tree, &tree, yes, no), []);
    }

    #[test]
    fn a_move_takes_someone_at_the_edge_to_another_with_room() {
        // 1 in the middle of 2, 3 and 4; 5 hangs from 2.
        let tree = [edge(1, 2), edge(1, 3), edge(1, 4), edge(2, 5)];
        let any = |_: &ParticipantId, _: &ParticipantId| true;
        let mut seen = BTreeSet::new();
        for turn in 0..20 {
            let (who, from, to) = a_move(&tree, &id(1), any, turn).unwrap();
            // Someone at the edge, never the root, to somewhere they were not.
            assert!([id(3), id(4), id(5)].contains(&who), "{who:?}");
            let held = |e: &Edge| (e.0 == who && e.1 == from) || (e.0 == from && e.1 == who);
            assert!(tree.iter().any(held));
            assert!(to != who && to != from);
            seen.insert((who, to));
        }
        // Each turn makes the next of them, round and round.
        assert_eq!(seen.len(), 9);
        // Where they cannot be joined, there is no such move.
        let only_two = |_: &ParticipantId, to: &ParticipantId| *to == id(2);
        let (who, _, to) = a_move(&tree, &id(1), only_two, 0).unwrap();
        assert_eq!((who, to), (id(3), id(2)));
        // Nor to one that has all the links of the tree it may.
        let full = [edge(1, 2), edge(1, 3), edge(1, 4), edge(1, 5), edge(5, 6)];
        for turn in 0..9 {
            assert!(a_move(&full, &id(1), any, turn).is_some_and(|m| m.2 != id(1)));
        }
        // Two have nowhere else to go; nor has anyone when nobody can be joined.
        assert_eq!(a_move(&[edge(1, 2)], &id(1), any, 0), None);
        assert_eq!(a_move(&tree, &id(1), |_, _| false, 0), None);
    }
}
