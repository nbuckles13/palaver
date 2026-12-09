//! Meetings forming and re-forming: the real control logic, flood and wiring rule on every
//! node, over simulated links.
#![expect(clippy::unwrap_used, reason = "a test may stop where it stands")]

use palaver_proto::{Edge, ParticipantId, Plan, PlanStamp, Timestamp};
use palaver_sim::meeting::Meeting;
use palaver_topology::{Input, Wiring, wire};
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);

fn meeting(seed: u64) -> Meeting {
    Meeting::new(seed).unwrap()
}

/// A meeting created by node 0 that nodes `1..nodes` join through it, 100 ms apart.
fn gathered(nodes: u32, seed: u64) -> Meeting {
    gathered_every(Duration::from_millis(100), nodes, seed)
}

fn gathered_every(spacing: Duration, nodes: u32, seed: u64) -> Meeting {
    let mut m = meeting(seed);
    assert!(m.create(0));
    for node in 1..nodes {
        m.run_for(spacing);
        assert!(m.join(node, 0));
    }
    m
}

fn edge(a: u32, b: u32) -> Edge {
    let (a, b) = (Meeting::id_of(a), Meeting::id_of(b));
    if a < b { Edge(a, b) } else { Edge(b, a) }
}

/// The time the meeting takes to settle from now, checked every 50 ms, up to `limit`.
fn settle(m: &mut Meeting, limit: Duration) -> Duration {
    let start = m.now();
    loop {
        if m.settled().is_ok() {
            assert_eq!(
                m.stats().sessions_closed,
                0,
                "a session met a protocol error"
            );
            return m.now().saturating_since(start);
        }
        let waited = m.now().saturating_since(start);
        assert!(
            waited < limit,
            "not settled after {waited:?}: {}",
            m.settled().unwrap_err()
        );
        m.run_for(Duration::from_millis(50));
    }
}

#[test]
fn the_creator_alone_holds_a_plan_of_one() {
    let mut m = meeting(1);
    m.create(0);
    m.run_for(SECOND);
    let plan = m.settled().unwrap();
    assert_eq!(
        plan.stamp,
        PlanStamp {
            term: 1,
            generation: 0
        }
    );
    assert_eq!(plan.conductor, Meeting::id_of(0));
    assert_eq!(m.stats().plans_issued, 1);
}

#[test]
fn a_second_node_joins_and_both_follow_the_same_plan() {
    let mut m = meeting(1);
    m.create(0);
    m.run_for(SECOND);
    m.join(1, 0);
    let took = settle(&mut m, SECOND);
    assert!(took <= Duration::from_millis(150), "took {took:?}");
    let plan = m.settled().unwrap();
    assert_eq!(plan.audio_overlay, [edge(0, 1)]);
    assert_eq!(m.links_of(1), [0]);
}

#[test]
fn six_nodes_gather_through_the_creator() {
    let mut m = gathered(6, 7);
    let took = settle(&mut m, 2 * SECOND);
    assert!(took <= Duration::from_millis(500), "took {took:?}");
    let plan = m.settled().unwrap();
    assert_eq!(plan.roster.len(), 6);
    assert_eq!(plan.audio_overlay.len(), 5);
    // And it stays settled, with no further plans, while nothing changes.
    let plans = m.stats().plans_issued;
    m.run_for(10 * SECOND);
    m.settled().unwrap();
    assert_eq!(m.stats().plans_issued, plans);
}

#[test]
fn a_node_can_join_through_any_member() {
    let mut m = gathered(4, 3);
    settle(&mut m, 2 * SECOND);
    m.join(9, 3);
    settle(&mut m, 2 * SECOND);
    let plan = m.settled().unwrap();
    assert!(
        plan.audio_overlay.contains(&edge(3, 9)),
        "the joiner is attached by the link it came in on"
    );
}

#[test]
fn the_three_node_line_with_no_link_between_the_ends() {
    // 0 conducts, 2 can reach only 1. The plan first hopes for a 0-2 peering; the dial
    // fails, 0 reports 2 unreachable (or 2 reports 0), and the next plan drops it.
    let mut m = meeting(5);
    m.block(0, 2);
    m.create(0);
    m.run_for(SECOND);
    m.join(1, 0);
    m.run_for(SECOND);
    m.join(2, 1);
    let took = settle(&mut m, 3 * SECOND);
    let plan = m.settled().unwrap();
    assert_eq!(plan.roster.len(), 3);
    let mut line = vec![edge(0, 1), edge(1, 2)];
    line.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    assert_eq!(plan.audio_overlay, line);
    assert_eq!(plan.peerings, line);
    assert_eq!(m.links_of(1), [0, 2]);
    assert_eq!(m.stats().dials_failed, 1);
    // Audio was wired over the working link at once; only the spare peering took a timeout.
    assert!(took <= Duration::from_millis(900), "took {took:?}");
}

#[test]
fn a_node_that_crashes_is_dropped_within_a_second_and_a_half_with_one_plan() {
    let mut m = gathered(6, 11);
    settle(&mut m, 2 * SECOND);
    let before = m.settled().unwrap().clone();
    // Pick a leaf of the audio tree that is not the conductor.
    let leaf = (1..6)
        .find(|n| {
            let id = Meeting::id_of(*n);
            before
                .audio_overlay
                .iter()
                .filter(|e| e.0 == id || e.1 == id)
                .count()
                == 1
        })
        .unwrap();
    let plans = m.stats().plans_issued;
    m.crash(leaf);
    let took = settle(&mut m, 5 * SECOND);
    // 700 ms for its neighbours to notice the silence, 500 ms of hold, and the flood.
    assert!(took <= Duration::from_millis(1400), "took {took:?}");
    m.run_for(3 * SECOND);
    assert_eq!(m.stats().plans_issued, plans + 1);
    let after = m.settled().unwrap();
    assert_eq!(after.roster.len(), 5);
    assert!(before.may_replace(after) || before.stamp < after.stamp);
    // Nobody else's audio link moved.
    let gone = Meeting::id_of(leaf);
    for e in &before.audio_overlay {
        if e.0 != gone && e.1 != gone {
            assert!(after.audio_overlay.contains(e), "{e:?} was dropped");
        }
    }
}

#[test]
fn when_a_node_in_the_middle_of_the_tree_crashes_the_tree_is_rejoined() {
    let mut m = gathered(20, 13);
    settle(&mut m, 3 * SECOND);
    let before = m.settled().unwrap().clone();
    // A node other than the conductor with more than one audio link.
    let middle = (1..20)
        .find(|n| {
            let id = Meeting::id_of(*n);
            before
                .audio_overlay
                .iter()
                .filter(|e| e.0 == id || e.1 == id)
                .count()
                > 1
        })
        .expect("a tree of 20 with degree 4 has inner nodes");
    m.crash(middle);
    let plans = m.stats().plans_issued;
    let took = settle(&mut m, 6 * SECOND);
    assert!(took <= Duration::from_millis(1500), "took {took:?}");
    m.run_for(3 * SECOND);
    assert_eq!(
        m.stats().plans_issued,
        plans + 1,
        "one plan repairs the tree"
    );
    assert_eq!(m.settled().unwrap().roster.len(), 19);
}

#[test]
fn two_nodes_crashing_together_are_both_dropped() {
    let mut m = gathered(10, 17);
    settle(&mut m, 3 * SECOND);
    m.crash(4);
    m.crash(7);
    settle(&mut m, 6 * SECOND);
    assert_eq!(m.settled().unwrap().roster.len(), 8);
}

#[test]
fn nodes_joining_while_others_leave_still_settle() {
    let mut m = gathered(8, 19);
    m.run_for(Duration::from_millis(300));
    m.crash(3);
    m.join(20, 5);
    m.run_for(Duration::from_millis(700));
    m.join(21, 20);
    m.crash(6);
    settle(&mut m, 6 * SECOND);
    assert_eq!(m.live(), [0, 1, 2, 4, 5, 7, 20, 21]);
}

#[test]
fn a_node_cut_off_by_the_crash_of_all_its_neighbours_finds_its_way_back() {
    let mut m = gathered(20, 37);
    settle(&mut m, 3 * SECOND);
    // A node with no link to the conductor, so the conductor does not see it happen.
    let alone = (1..20).find(|n| !m.links_of(*n).contains(&0)).unwrap();
    let neighbours = m.links_of(alone);
    for n in &neighbours {
        m.crash(*n);
    }
    let took = settle(&mut m, 8 * SECOND);
    assert!(m.live().contains(&alone));
    assert_eq!(m.settled().unwrap().roster.len(), 20 - neighbours.len());
    // It notices at 700 ms, dials members of the last plan it saw (a failed dial costs
    // 500 ms), and is back before or soon after the dead have left the roster.
    assert!(took <= Duration::from_millis(2500), "took {took:?}");
}

#[test]
fn a_joiner_keeps_its_entry_link_until_its_planned_links_are_up() {
    // 9 joins through 3 but can reach nobody else for a while: whatever the plan says, the
    // entry link must stay, or 9 would be cut off from the plan that is meant to wire it.
    let mut m = gathered(4, 41);
    settle(&mut m, 2 * SECOND);
    for other in 0..3 {
        m.block(9, other);
    }
    m.join(9, 3);
    for _ in 0..40 {
        m.run_for(Duration::from_millis(50));
        assert!(
            m.links_of(9).contains(&3) || m.now() < Timestamp::from_millis(2400),
            "the entry link was dropped at {:?}",
            m.now()
        );
    }
    let plan = m.settled().unwrap();
    assert!(plan.audio_overlay.contains(&edge(3, 9)));
}

#[test]
fn fifty_nodes_form_a_meeting() {
    let mut m = gathered_every(Duration::from_millis(40), 50, 23);
    let took = settle(&mut m, 5 * SECOND);
    assert!(took <= SECOND, "took {took:?}");
    let plan = m.settled().unwrap();
    assert_eq!(plan.roster.len(), 50);
    assert_eq!(plan.audio_overlay.len(), 49);
    // One plan per join, plus the first: nothing made the conductor plan twice.
    assert_eq!(m.stats().plans_issued, 50);
}

#[test]
fn while_nothing_changes_almost_nothing_is_sent() {
    // Each node repeats its report every 30 s, and idle links carry a filler every 200 ms
    // each way. Nothing else.
    let mut m = gathered(20, 43);
    settle(&mut m, 3 * SECOND);
    let links = m.settled().unwrap().peerings.len() as u64;
    m.run_for(35 * SECOND);
    let before = m.stats();
    m.run_for(30 * SECOND);
    m.settled().unwrap();
    let after = m.stats();
    assert_eq!(after.plans_issued, before.plans_issued);
    assert_eq!(after.reports_published - before.reports_published, 20);
    // Each of the 20 reports crosses each link at most once each way, over 30 s.
    let objects = after.objects_sent - before.objects_sent;
    assert!(
        (20 * links..=20 * 2 * links).contains(&objects),
        "{objects} objects over {links} links"
    );
    let fillers_a_second = (after.fillers_sent - before.fillers_sent) / 30;
    assert!(
        (4 * 2 * links..=5 * 2 * links).contains(&fillers_a_second),
        "{fillers_a_second} fillers a second over {links} links"
    );
}

#[test]
fn a_join_makes_only_the_nodes_it_touches_report_at_once() {
    let mut m = gathered_every(Duration::from_millis(40), 50, 23);
    settle(&mut m, 5 * SECOND);
    m.run_for(2 * SECOND);
    let before = m.stats();
    m.join(100, 7);
    m.run_for(Duration::from_millis(150));
    m.settled().unwrap();
    let reports = m.stats().reports_published - before.reports_published;
    // The joiner and the few nodes it was wired to. If every node reported the new plan at
    // once there would be more than 50.
    assert!(reports <= 6, "{reports} reports in the 150 ms after a join");
}

#[test]
fn everyone_joining_in_the_same_instant_settles() {
    let mut m = meeting(29);
    m.create(0);
    for node in 1..30 {
        m.join(node, 0);
    }
    settle(&mut m, 3 * SECOND);
    assert_eq!(m.settled().unwrap().roster.len(), 30);
}

#[test]
fn a_node_number_cannot_be_used_twice() {
    let mut m = meeting(1);
    assert!(m.create(0));
    assert!(!m.join(0, 0));
    assert!(!m.create(0));
    assert!(!m.join(256, 0), "beyond the stand-in identities");
}

/// A busy run whose trace depends on jitter, ordering and timeouts.
fn busy(seed: u64) -> (u64, palaver_sim::meeting::Stats, Timestamp) {
    let mut m = gathered(16, seed);
    m.block(3, 9);
    m.run_for(SECOND);
    m.crash(5);
    m.join(40, 9);
    m.run_for(5 * SECOND);
    m.settled().unwrap();
    (m.trace(), m.stats(), m.now())
}

#[test]
fn the_same_seed_gives_the_same_run() {
    let first = busy(31);
    assert_eq!(first, busy(31));
    assert_ne!(first.0, busy(32).0);
}

// --- Audio, over the tree the plan lays out ---

/// `speaker` talks for `frames` frames, 20 ms apart, at `level`, starting at frame `first`.
fn talk(m: &mut Meeting, speaker: u32, first: u64, frames: u64, level: u8) {
    for frame in first..first + frames {
        assert!(
            m.speak(speaker, frame, level),
            "node {speaker} has no alias"
        );
        m.run_for(Duration::from_millis(20));
    }
}

/// How many frames of `speaker` node `listener` was given to play.
fn heard(m: &Meeting, listener: u32, speaker: u32) -> usize {
    let alias = m.microphone_alias(listener, speaker).unwrap();
    m.heard_by(listener)
        .iter()
        .filter(|(a, _)| *a == alias)
        .count()
}

#[test]
fn a_speaker_is_heard_by_everyone_else_over_the_plans_tree() {
    let mut m = gathered(8, 47);
    settle(&mut m, 3 * SECOND);
    let before = m.stats().audio_sent;
    talk(&mut m, 3, 0, 50, 100);
    m.run_for(Duration::from_millis(200));
    for listener in [0, 1, 2, 4, 5, 6, 7] {
        assert_eq!(heard(&m, listener, 3), 50, "node {listener}");
    }
    assert_eq!(m.heard_by(3), [], "nobody hears themselves");
    // Each frame crossed each of the seven tree links once.
    assert_eq!(m.stats().audio_sent - before, 50 * 7);
    // Everyone agrees on the alias, and it is four bytes in a packet at the most.
    let alias = m.microphone_alias(0, 3).unwrap();
    assert!(alias < palaver_proto::MEDIA_ALIAS_END);
    assert!((0..8).all(|node| m.microphone_alias(node, 3) == Some(alias)));
    assert_eq!(m.stats().sessions_closed, 0);
}

#[test]
fn audio_crosses_the_three_node_line_through_the_middle() {
    let mut m = meeting(5);
    m.block(0, 2);
    m.create(0);
    m.run_for(SECOND);
    m.join(1, 0);
    m.run_for(SECOND);
    m.join(2, 1);
    settle(&mut m, 3 * SECOND);
    talk(&mut m, 0, 0, 25, 100);
    talk(&mut m, 2, 0, 25, 100);
    m.run_for(Duration::from_millis(200));
    assert_eq!(heard(&m, 2, 0), 25);
    assert_eq!(heard(&m, 0, 2), 25);
    assert_eq!(heard(&m, 1, 0) + heard(&m, 1, 2), 50);
}

#[test]
fn a_node_cannot_speak_before_the_plan_lists_it_and_can_soon_after_joining() {
    let mut m = gathered(4, 53);
    settle(&mut m, 3 * SECOND);
    m.join(9, 2);
    assert!(!m.speak(9, 0, 70), "not in any plan yet");
    let took = settle(&mut m, 2 * SECOND);
    assert!(took <= Duration::from_millis(300), "took {took:?}");
    talk(&mut m, 9, 1, 10, 100);
    m.run_for(Duration::from_millis(200));
    for listener in 0..4 {
        assert_eq!(heard(&m, listener, 9), 10, "node {listener}");
    }
    // And the joiner hears the others.
    talk(&mut m, 0, 0, 10, 100);
    m.run_for(Duration::from_millis(200));
    assert_eq!(heard(&m, 9, 0), 10);
}

#[test]
fn with_more_talkers_than_n_a_listener_hears_the_loudest_three() {
    let mut m = gathered(8, 59);
    settle(&mut m, 3 * SECOND);
    assert_eq!(m.settled().unwrap().audio_top_n, 3);
    // Four talk at once for two seconds; node 4 is the quietest.
    for frame in 0..100 {
        for (speaker, level) in [(1, 110), (2, 105), (3, 100), (4, 85)] {
            assert!(m.speak(speaker, frame, level));
        }
        m.run_for(Duration::from_millis(20));
    }
    m.run_for(Duration::from_millis(200));
    // In the second half every listener hears exactly the loudest three, whole.
    let in_second_half = |m: &Meeting, listener: u32, speaker: u32| {
        let alias = m.microphone_alias(listener, speaker).unwrap();
        m.heard_by(listener)
            .iter()
            .filter(|(a, frame)| *a == alias && *frame >= 50)
            .count()
    };
    for listener in [0, 5, 6, 7] {
        for speaker in [1, 2, 3] {
            assert_eq!(
                in_second_half(&m, listener, speaker),
                50,
                "{listener} of {speaker}"
            );
        }
        assert_eq!(
            in_second_half(&m, listener, 4),
            0,
            "{listener} of the quiet one"
        );
    }
    // Getting there takes time when all four start at the same instant: slots go to whoever
    // is heard first, and a khef holds a selection for 250 ms before giving it up. How the
    // wait adds up along the tree is top-N's business and is tested with it.
    let lost: Vec<usize> = [0, 5, 6, 7]
        .iter()
        .map(|listener| 100 - heard(&m, *listener, 3))
        .collect();
    assert!(lost.iter().all(|frames| *frames <= 40), "{lost:?}");
}

#[test]
fn when_a_node_in_the_middle_crashes_audio_resumes_once_the_tree_is_rejoined() {
    let mut m = gathered(12, 61);
    settle(&mut m, 3 * SECOND);
    let plan = m.settled().unwrap().clone();
    let degree = |node: u32| {
        let id = Meeting::id_of(node);
        plan.audio_overlay
            .iter()
            .filter(|e| e.0 == id || e.1 == id)
            .count()
    };
    // A node other than the conductor and the speaker with more than one audio link.
    let middle = (2..12).find(|n| degree(*n) > 1).unwrap();
    let speaker = 1;
    // The speaker talks throughout: one second before, and four after.
    talk(&mut m, speaker, 0, 50, 100);
    m.crash(middle);
    talk(&mut m, speaker, 50, 200, 100);
    m.run_for(Duration::from_millis(200));
    m.settled().unwrap();
    assert_eq!(m.stats().sessions_closed, 0);
    for listener in (0..12).filter(|n| *n != speaker && *n != middle) {
        let got = heard(&m, listener, speaker);
        // Nobody lost more than the time it took to notice and re-plan: about 1.3 s, 65
        // frames. Those not behind the crashed node lost nothing.
        assert!(got >= 250 - 75, "node {listener} heard {got} of 250 frames");
    }
    // And the last second was heard by all, whole.
    let alias = m.microphone_alias(0, speaker).unwrap();
    for listener in (0..12).filter(|n| *n != speaker && *n != middle) {
        let late = m
            .heard_by(listener)
            .iter()
            .filter(|(a, frame)| *a == alias && *frame >= 200)
            .count();
        assert_eq!(late, 50, "node {listener}");
    }
}

/// The usual wiring, but with node 4 hung from node 1 in place of node 0.
fn four_under_one(input: &Input) -> Wiring {
    let mut wiring = wire(input);
    let (from, to) = (edge(0, 4), edge(1, 4));
    if wiring.audio_overlay.contains(&from) {
        wiring.audio_overlay.retain(|edge| *edge != from);
        wiring.audio_overlay.push(to.clone());
    }
    if wiring.audio_overlay.contains(&to) && !wiring.peerings.contains(&to) {
        wiring.peerings.push(to);
    }
    wiring
}

#[test]
fn a_link_of_the_tree_is_replaced_under_a_working_meeting_and_no_voice_loses_a_frame() {
    // However the packets happen to fall: links differ in delay from one seed to the next.
    for seed in [61, 7, 19, 83] {
        replaced_with_nothing_lost(seed);
    }
}

fn replaced_with_nothing_lost(seed: u64) {
    let mut m = gathered(5, seed);
    settle(&mut m, 3 * SECOND);
    let before = m.plan_of(0).unwrap().clone();
    assert!(before.audio_overlay.contains(&edge(0, 4)));
    assert!(before.audio_retiring.is_empty());

    // Two talk the whole while: the one who is moved, and one who is not. The tree is
    // changed under them a little way in.
    let mut going = false;
    for frame in 0..150 {
        if frame == 20 {
            m.rule(four_under_one);
        }
        assert!(m.speak(4, frame, 100) && m.speak(2, frame, 90));
        m.run_for(Duration::from_millis(20));
        // On the way, the old link carries audio beside the new tree.
        let plan = m.plan_of(0).unwrap();
        going |= plan.audio_retiring == [edge(0, 4)] && plan.audio_overlay.contains(&edge(1, 4));
    }
    m.run_for(Duration::from_millis(200));
    assert!(going, "the old link was never kept beside the new");

    // The tree is the new one, and the old link is out of it.
    settle(&mut m, SECOND);
    let after = m.plan_of(0).unwrap();
    assert!(after.audio_overlay.contains(&edge(1, 4)));
    assert!(!after.audio_overlay.contains(&edge(0, 4)));
    assert!(after.audio_retiring.is_empty());

    // Everyone heard every frame of both, once.
    for listener in 0..5 {
        for speaker in [2, 4] {
            if listener != speaker {
                assert_eq!(heard(&m, listener, speaker), 150, "{listener} of {speaker}");
            }
        }
    }
    assert_eq!(m.stats().sessions_closed, 0);
}

/// The most links between any two nodes of the audio tree.
fn longest_way(plan: &Plan) -> usize {
    let ends = |edge: &Edge| {
        [
            (edge.0.clone(), edge.1.clone()),
            (edge.1.clone(), edge.0.clone()),
        ]
    };
    let next: Vec<(ParticipantId, ParticipantId)> =
        plan.audio_overlay.iter().flat_map(ends).collect();
    let farthest_from = |start: &ParticipantId| {
        let mut seen = vec![start.clone()];
        let (mut edge, mut far) = (vec![start.clone()], 0);
        loop {
            let beyond: Vec<ParticipantId> = next
                .iter()
                .filter(|(from, to)| edge.contains(from) && !seen.contains(to))
                .map(|(_, to)| to.clone())
                .collect();
            if beyond.is_empty() {
                return far;
            }
            seen.extend(beyond.iter().cloned());
            edge = beyond;
            far += 1;
        }
    };
    let nodes = next.iter().map(|(from, _)| from);
    nodes.map(farthest_from).max().unwrap_or(0)
}

#[test]
fn a_meeting_that_grows_as_a_chain_ends_up_shallow_and_no_voice_loses_a_frame() {
    for seed in [31, 8, 54] {
        grown_as_a_chain(seed);
    }
}

fn grown_as_a_chain(seed: u64) {
    let mut m = meeting(seed);
    assert!(m.create(0));
    // Whoever started talks the whole while.
    let mut frame = 0;
    let mut talk = |m: &mut Meeting, frames: u64| {
        for _ in 0..frames {
            assert!(m.speak(0, frame, 100));
            frame += 1;
            m.run_for(Duration::from_millis(20));
        }
    };
    // Each comes in through the one before: every newcomer's one link is to the far
    // end of the line.
    let mut deepest = 0;
    for node in 1..7 {
        assert!(m.join(node, node - 1));
        talk(&mut m, 100);
        deepest = deepest.max(longest_way(m.plan_of(0).unwrap()));
    }
    talk(&mut m, 100);
    settle(&mut m, 3 * SECOND);

    // Each was hung from the one that let it in, and then, once, nearer the middle:
    // seven in a line would be six links end to end.
    let plan = m.plan_of(0).unwrap();
    assert_eq!(plan.roster.len(), 7);
    assert!(plan.audio_placing.is_empty() && plan.audio_retiring.is_empty());
    assert!(longest_way(plan) <= 4, "seed {seed}: {}", longest_way(plan));
    assert!(
        deepest <= 5,
        "seed {seed}: never a line of seven, {deepest}"
    );

    // From the first frame each heard, it heard every one after, once.
    for listener in 1..7 {
        let alias = m.microphone_alias(listener, 0).unwrap();
        let heard = m.heard_by(listener).iter().filter(|(a, _)| *a == alias);
        let frames: Vec<u64> = heard.map(|(_, frame)| *frame).collect();
        assert!(frames.len() > 100, "seed {seed}: {listener} heard little");
        assert!(
            frames.windows(2).all(|pair| pair[1] == pair[0] + 1),
            "seed {seed}: {listener} missed a frame or heard one twice"
        );
        assert_eq!(frames.last(), Some(&(frame - 1)), "seed {seed}: {listener}");
    }
    assert_eq!(m.stats().sessions_closed, 0);
}

#[test]
fn a_tree_moved_out_of_shape_is_rebalanced_when_asked_and_no_voice_loses_a_frame() {
    for seed in [12, 77, 40] {
        rebalanced(seed);
    }
}

fn rebalanced(seed: u64) {
    let mut m = gathered(6, seed);
    settle(&mut m, 3 * SECOND);
    assert_eq!(m.rebalance(3), None, "only the conductor can");
    let mut frame = 0;
    let mut talk = |m: &mut Meeting, frames: u64| {
        for _ in 0..frames {
            assert!(m.speak(2, frame, 100));
            frame += 1;
            m.run_for(Duration::from_millis(20));
        }
    };
    // Moved about for the sake of it, the tree grows long.
    let mut longest = 0;
    for _ in 0..8 {
        assert!(m.move_someone(0).is_some());
        talk(&mut m, 60);
        longest = longest.max(longest_way(m.plan_of(0).unwrap()));
    }
    assert!(
        longest >= 4,
        "seed {seed}: the moves made no line, {longest}"
    );
    // Asked, whoever is at the edge is hung nearer the middle: a layer at each asking,
    // until there is nobody left to move.
    let mut asked = 0;
    loop {
        let before = m.plan_of(0).unwrap().audio_overlay.clone();
        let moved = m.rebalance(0).unwrap_or_default();
        if m.plan_of(0).unwrap().audio_overlay == before && moved.is_empty() {
            break;
        }
        talk(&mut m, 60);
        // Whoever was said to be moved was at the edge, and hangs elsewhere now.
        let after = &m.plan_of(0).unwrap().audio_overlay;
        for who in moved {
            let id = Meeting::id_of(who);
            let of = |edge: &&Edge| edge.0 == id || edge.1 == id;
            let was: Vec<&Edge> = before.iter().filter(of).collect();
            assert_eq!(was.len(), 1, "seed {seed}: {who} was not at the edge");
            assert!(!after.contains(was[0]), "seed {seed}: {who} did not move");
        }
        asked += 1;
        assert!(asked < 10, "seed {seed}: never done");
    }
    let plan = m.plan_of(0).unwrap();
    assert!(plan.audio_placing.is_empty() && plan.audio_retiring.is_empty());
    // Six about a middle with room for four are three links from end to end.
    assert_eq!(longest_way(plan), 3, "seed {seed}");
    talk(&mut m, 10);
    m.run_for(Duration::from_millis(200));
    for listener in (0..6).filter(|listener| *listener != 2) {
        assert_eq!(
            heard(&m, listener, 2) as u64,
            frame,
            "seed {seed}: {listener}"
        );
    }
    assert_eq!(m.stats().sessions_closed, 0);
}
