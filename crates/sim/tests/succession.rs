//! Who conducts when the conductor hands over, or is gone: the real control logic on
//! every node, over simulated links.
#![expect(clippy::unwrap_used, reason = "a test may stop where it stands")]

use palaver_sim::meeting::Meeting;
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);

/// A meeting created by node 0 that nodes `1..nodes` join through it, 100 ms apart,
/// and settled.
fn gathered(nodes: u32, seed: u64) -> Meeting {
    let mut m = Meeting::new(seed).unwrap();
    assert!(m.create(0));
    for node in 1..nodes {
        m.run_for(Duration::from_millis(100));
        assert!(m.join(node, 0));
    }
    settle(&mut m, 3 * SECOND);
    m
}

/// The time the meeting takes to settle from now, checked every 50 ms, up to `limit`.
fn settle(m: &mut Meeting, limit: Duration) -> Duration {
    let start = m.now();
    loop {
        if m.settled().is_ok() {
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

/// The successors of the plan `node` holds, as nodes.
fn successors(m: &Meeting, node: u32) -> Vec<u32> {
    let plan = m.plan_of(node).unwrap();
    plan.successors
        .iter()
        .map(|id| m.node_of(id).unwrap())
        .collect()
}

fn heard(m: &Meeting, listener: u32, speaker: u32) -> usize {
    let alias = m.microphone_alias(listener, speaker).unwrap();
    m.heard_by(listener)
        .iter()
        .filter(|(a, _)| *a == alias)
        .count()
}

#[test]
fn the_second_to_join_is_the_first_successor_and_the_third_the_second() {
    let mut m = Meeting::new(3).unwrap();
    assert!(m.create(0));
    settle(&mut m, SECOND);
    assert!(successors(&m, 0).is_empty());
    assert!(m.join(4, 0));
    settle(&mut m, 2 * SECOND);
    assert_eq!(successors(&m, 0), [4]);
    assert!(m.join(2, 0));
    settle(&mut m, 2 * SECOND);
    assert_eq!(successors(&m, 0), [4, 2]);
    assert!(m.join(7, 0));
    settle(&mut m, 2 * SECOND);
    assert_eq!(successors(&m, 0), [4, 2]);
}

#[test]
fn a_conductor_hands_over_and_the_wiring_stands_and_no_voice_loses_a_frame() {
    for seed in [5, 6, 7] {
        let mut m = gathered(6, seed);
        let before = m.settled().unwrap().clone();
        let heir = successors(&m, 0)[0];
        assert_eq!(m.hand_over(3), None, "only the conductor can");
        let mut frame = 0;
        let mut talk = |m: &mut Meeting, frames: u64| {
            for _ in 0..frames {
                assert!(m.speak(2, frame, 100));
                frame += 1;
                m.run_for(Duration::from_millis(20));
            }
        };
        talk(&mut m, 25);
        assert_eq!(m.hand_over(0), Some(heir), "seed {seed}");
        talk(&mut m, 50);
        let after = m.settled().unwrap().clone();
        assert_eq!(m.conductor_of(0), Some(heir), "seed {seed}");
        assert_eq!(after.stamp.term, before.stamp.term + 1);
        assert!(!after.handing_over);
        // Nothing but who conducts, and who would next, has changed.
        assert_eq!(after.roster, before.roster);
        assert_eq!(after.peerings, before.peerings);
        assert_eq!(after.audio_overlay, before.audio_overlay);
        assert!(!successors(&m, 0).contains(&heir));
        m.run_for(Duration::from_millis(200));
        for listener in (0..6).filter(|listener| *listener != 2) {
            assert_eq!(
                heard(&m, listener, 2) as u64,
                frame,
                "seed {seed}: {listener}"
            );
        }
        assert_eq!(m.stats().sessions_closed, 0);
        // And the one that conducts now can hand over in its turn.
        let next = successors(&m, 0)[0];
        assert_eq!(m.hand_over(heir), Some(next));
        m.run_for(SECOND);
        assert_eq!(m.conductor_of(3), Some(next), "seed {seed}");
        assert_eq!(m.settled().unwrap().stamp.term, before.stamp.term + 2);
    }
}

#[test]
fn a_conductor_that_crashes_is_followed_by_its_first_successor() {
    for seed in [11, 12, 13] {
        let mut m = gathered(8, seed);
        let term = m.settled().unwrap().stamp.term;
        let first = successors(&m, 0)[0];
        m.crash(0);
        let took = settle(&mut m, 5 * SECOND);
        // 700 ms for its neighbours to notice the silence, 500 ms of wait, the flood,
        // and the wiring round where it was.
        assert!(
            took <= Duration::from_millis(2500),
            "seed {seed}: took {took:?}"
        );
        let plan = m.settled().unwrap();
        assert_eq!(m.conductor_of(first), Some(first), "seed {seed}");
        assert_eq!(plan.stamp.term, term + 1, "seed {seed}");
        assert_eq!(plan.roster.len(), 7);
        // Nobody else claimed after it.
        m.run_for(5 * SECOND);
        assert_eq!(m.settled().unwrap().stamp.term, term + 1, "seed {seed}");
    }
}

#[test]
fn with_the_conductor_and_its_successors_gone_together_someone_still_conducts() {
    for seed in [21, 22, 23] {
        let mut m = gathered(8, seed);
        let listed = successors(&m, 0);
        assert_eq!(listed.len(), 2);
        // The conductor and its first successor: the second takes over.
        let mut one = gathered(8, seed);
        one.crash(0);
        one.crash(listed[0]);
        settle(&mut one, 8 * SECOND);
        assert_eq!(one.conductor_of(listed[1]), Some(listed[1]), "seed {seed}");
        // All three: whoever is next of the roster.
        m.crash(0);
        m.crash(listed[0]);
        m.crash(listed[1]);
        settle(&mut m, 10 * SECOND);
        let plan = m.settled().unwrap();
        assert_eq!(plan.roster.len(), 5, "seed {seed}");
        m.run_for(5 * SECOND);
        assert!(m.settled().is_ok(), "seed {seed}");
    }
}

#[test]
fn a_meeting_of_two_whose_conductor_goes_is_conducted_again_when_someone_joins() {
    let mut m = gathered(2, 31);
    m.crash(0);
    m.run_for(3 * SECOND);
    // Alone, it has no meeting to conduct.
    assert_eq!(m.conductor_of(1), Some(0));
    assert!(m.join(2, 1));
    settle(&mut m, 5 * SECOND);
    let conductor = m.conductor_of(1).unwrap();
    assert!(conductor == 1 || conductor == 2);
    assert_eq!(m.settled().unwrap().roster.len(), 2);
}
