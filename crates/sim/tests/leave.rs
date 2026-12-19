//! Leaving a meeting: the node says so, stays as a khef while the meeting is wired
//! round it, and goes. Nobody who stays loses a frame of anyone's voice, and nobody
//! looks for whoever left.
#![expect(clippy::unwrap_used, reason = "a test may stop where it stands")]

use palaver_sim::meeting::Meeting;
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);
const FRAME: Duration = Duration::from_millis(20);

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

/// How many frames of `speaker`'s voice `listener` was given.
fn heard(m: &Meeting, listener: u32, speaker: u32) -> u64 {
    let alias = m.microphone_alias(listener, speaker).unwrap();
    let frames = m.heard_by(listener).iter();
    frames.filter(|(a, _)| *a == alias).count() as u64
}

/// How many links of the audio tree `node` has, by the plan the meeting has settled on.
fn tree_links(m: &Meeting, node: u32) -> usize {
    let id = Meeting::id_of(node);
    let tree = &m.settled().unwrap().audio_overlay;
    tree.iter().filter(|e| e.0 == id || e.1 == id).count()
}

/// `speaker` talks for `frames` frames, numbered from `*frame` on.
fn talk(m: &mut Meeting, speaker: u32, frame: &mut u64, frames: u64) {
    for _ in 0..frames {
        assert!(m.speak(speaker, *frame, 100));
        *frame += 1;
        m.run_for(FRAME);
    }
}

/// `leaver` leaves a meeting of `nodes` while `speaker` talks. Everyone who stays
/// hears every frame, nobody looks for the leaver, and nothing is asked for afresh.
fn leaves_unmissed(m: &mut Meeting, nodes: u32, leaver: u32, speaker: u32, what: &str) {
    let mut frame = 0;
    talk(m, speaker, &mut frame, 25);
    m.leave(leaver);
    assert!(m.leaving(leaver), "{what}: it stays a while");
    talk(m, speaker, &mut frame, 150);
    assert!(!m.live().contains(&leaver), "{what}: {leaver} is gone");
    assert!(m.settled().is_ok(), "{what}: {:?}", m.settled().err());
    assert_eq!(m.live().len(), nodes as usize - 1, "{what}");
    m.run_for(Duration::from_millis(200));
    for node in m.live() {
        if node != speaker {
            assert_eq!(heard(m, node, speaker), frame, "{what}: {node}");
        }
        assert!(m.sought_by(node).is_empty(), "{what}: {node} looks for it");
        let (control, audio, _) = m.asked_afresh(node);
        assert_eq!((control, audio), (0, 0), "{what}: {node} asked afresh");
    }
    assert!(m.closed().is_empty(), "{what}: {:?}", m.closed());
    assert!(m.faults().is_empty(), "{what}: {:?}", m.faults());
}

#[test]
fn someone_in_the_middle_of_the_tree_leaves_and_nobody_loses_a_frame() {
    for seed in [1, 2, 3] {
        let mut m = gathered(8, seed);
        // Whoever holds the most links of the tree, other than the conductor, with
        // someone who talks from behind it.
        let conductor = m.conductor_of(0).unwrap();
        let leaver = (0..8)
            .filter(|node| *node != conductor)
            .max_by_key(|node| tree_links(&m, *node))
            .unwrap();
        assert!(tree_links(&m, leaver) > 1, "seed {seed}: someone is inside");
        let speaker = (0..8).find(|n| *n != leaver && *n != conductor).unwrap();
        leaves_unmissed(&mut m, 8, leaver, speaker, &format!("seed {seed}"));
    }
}

#[test]
fn whoever_nothing_crosses_goes_as_soon_as_its_word_is_out() {
    // Six are linked each to each: the rest are joined without whoever leaves, and
    // nobody's pictures go by it.
    let mut m = gathered(6, 4);
    let conductor = m.conductor_of(0).unwrap();
    let leaver = (0..6).find(|node| *node != conductor).unwrap();
    let before = m.now();
    m.leave(leaver);
    while m.live().contains(&leaver) {
        m.run_for(Duration::from_millis(50));
    }
    assert!(m.now().saturating_since(before) < SECOND);
    settle(&mut m, SECOND);
    for node in m.live() {
        assert!(m.sought_by(node).is_empty(), "{node} looks for it");
    }
}

#[test]
fn whoever_alone_joins_two_others_stays_until_a_plan_has_no_more_use_for_it() {
    // Three in a line, the ends unable to connect: all that joins them is the one
    // between, and it is the one that leaves.
    let mut m = Meeting::new(9).unwrap();
    assert!(m.create(0));
    m.block(0, 2);
    assert!(m.join(1, 0));
    m.run_for(Duration::from_millis(200));
    assert!(m.join(2, 1));
    settle(&mut m, 3 * SECOND);
    let before = m.now();
    m.leave(1);
    while m.live().contains(&1) {
        m.run_for(Duration::from_millis(50));
    }
    let took = m.now().saturating_since(before);
    assert!(took >= SECOND && took <= 3 * SECOND, "took {took:?}");
}

#[test]
fn the_conductor_leaves_by_handing_over_first() {
    for seed in [5, 6] {
        let mut m = gathered(6, seed);
        let conductor = m.conductor_of(0).unwrap();
        let heir = {
            let plan = m.settled().unwrap();
            m.node_of(&plan.successors[0]).unwrap()
        };
        let speaker = (0..6).find(|n| *n != conductor && *n != heir).unwrap();
        leaves_unmissed(&mut m, 6, conductor, speaker, &format!("seed {seed}"));
        assert_eq!(m.conductor_of(heir), Some(heir), "seed {seed}");
    }
}

#[test]
fn the_last_of_a_meeting_and_one_of_two_leave_at_once() {
    let mut m = gathered(2, 7);
    m.leave(1);
    m.run_for(3 * SECOND);
    assert_eq!(m.live(), [0]);
    assert!(m.sought_by(0).is_empty());
    assert_eq!(m.settled().unwrap().roster.len(), 1);
    m.leave(0);
    m.run_for(Duration::from_millis(10));
    assert!(m.live().is_empty());
}

#[test]
fn whoever_leaves_while_cut_off_from_everyone_goes_in_the_end() {
    // Someone inside the tree, whom the plan has a use for until its links fall
    // silent: with none left it looks for nobody, and goes.
    let mut m = gathered(8, 8);
    let conductor = m.conductor_of(0).unwrap();
    let leaver = (0..8)
        .filter(|node| *node != conductor)
        .max_by_key(|node| tree_links(&m, *node))
        .unwrap();
    assert!(tree_links(&m, leaver) > 1);
    for other in 0..8 {
        m.cut(leaver, other);
    }
    m.leave(leaver);
    m.run_for(4 * SECOND);
    assert!(!m.live().contains(&leaver));
    assert!(m.faults().is_empty(), "{:?}", m.faults());
}
