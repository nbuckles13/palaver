//! A meeting wired as a graph with loops: sound is passed on once by everyone and
//! reaches everyone once, pictures take the shortest way, and whoever goes without a
//! word takes nobody's sound with it.
#![expect(clippy::unwrap_used, reason = "a test may stop where it stands")]

use palaver_sim::meeting::Meeting;
use std::collections::BTreeSet;
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);
const FRAME: Duration = Duration::from_millis(20);

/// A meeting wired as a graph, created by node 0, that nodes `1..nodes` join through
/// it 100 ms apart, and settled.
fn gathered(nodes: u32, seed: u64) -> Meeting {
    let mut m = Meeting::new(seed).unwrap();
    m.looped();
    assert!(m.create(0));
    for node in 1..nodes {
        m.run_for(Duration::from_millis(100));
        assert!(m.join(node, 0));
    }
    settle(&mut m, 20 * SECOND);
    m
}

/// Run until the meeting has been settled for a second on end, up to `limit`.
fn settle(m: &mut Meeting, limit: Duration) {
    let start = m.now();
    let mut still = Duration::ZERO;
    while still < SECOND {
        let waited = m.now().saturating_since(start);
        assert!(waited < limit, "not settled: {:?}", m.settled().err());
        m.run_for(Duration::from_millis(50));
        still = match m.settled() {
            Ok(_) => still + Duration::from_millis(50),
            Err(_) => Duration::ZERO,
        };
    }
}

/// The frames of `speaker`'s voice that `listener` was given, in order.
fn heard(m: &Meeting, listener: u32, speaker: u32) -> Vec<u64> {
    let alias = m.microphone_alias(listener, speaker).unwrap();
    let frames = m.heard_by(listener).iter();
    frames
        .filter(|(a, _)| *a == alias)
        .map(|(_, f)| *f)
        .collect()
}

/// `speaker` talks for `frames` frames, numbered from `*frame` on.
fn talk(m: &mut Meeting, speaker: u32, frame: &mut u64, frames: u64) {
    for _ in 0..frames {
        assert!(m.speak(speaker, *frame, 100));
        *frame += 1;
        m.run_for(FRAME);
    }
}

/// How many links of the plan settled on `node` has.
fn links(m: &Meeting, node: u32) -> usize {
    let id = Meeting::id_of(node);
    let graph = &m.settled().unwrap().audio_overlay;
    graph.iter().filter(|e| e.0 == id || e.1 == id).count()
}

#[test]
fn six_are_everyone_linked_to_everyone_and_sound_goes_straight() {
    let mut m = gathered(6, 1);
    assert_eq!(m.settled().unwrap().audio_overlay.len(), 15);
    let mut frame = 0;
    talk(&mut m, 2, &mut frame, 50);
    m.run_for(Duration::from_millis(200));
    for node in [0, 1, 3, 4, 5] {
        assert_eq!(heard(&m, node, 2), (0..50).collect::<Vec<_>>(), "{node}");
    }
}

#[test]
fn everyone_hears_each_frame_once_though_it_comes_by_many_ways() {
    let mut m = gathered(12, 2);
    let plan = m.settled().unwrap();
    assert!(plan.audio_overlay.len() > 11, "a graph with loops");
    for node in 0..12 {
        let has = links(&m, node);
        assert!((2..=5).contains(&has), "{node} has {has} links");
    }
    let mut frame = 0;
    talk(&mut m, 7, &mut frame, 100);
    m.run_for(Duration::from_millis(300));
    for node in (0..12).filter(|node| *node != 7) {
        assert_eq!(heard(&m, node, 7), (0..100).collect::<Vec<_>>(), "{node}");
    }
}

#[test]
fn each_passes_a_frame_on_once_to_every_link_but_the_one_it_came_by() {
    let mut m = gathered(12, 2);
    let mut frame = 0;
    talk(&mut m, 7, &mut frame, 100);
    m.run_for(Duration::from_millis(300));
    for node in 0..12 {
        let (has, sent) = (links(&m, node) as u64, m.sent(node));
        if node == 7 {
            assert_eq!(sent.own.audio_packets, 100 * has, "its own, on every link");
            assert_eq!(sent.others.audio_packets, 0);
        } else {
            assert_eq!(sent.own.audio_packets, 0, "{node} said nothing");
            assert_eq!(sent.others.audio_packets, 100 * (has - 1), "{node}");
            // What comes again is at most a copy by each other link: none by a link
            // to whoever had the frame from this node first.
            assert!(m.twice(node).audio_packets <= 100 * (has - 1), "{node}");
        }
    }
}

#[test]
fn whoever_goes_without_a_word_takes_nobodys_sound_with_it() {
    for gone in [0, 3, 9] {
        let mut m = gathered(12, 3);
        let speaker = 7;
        let mut frame = 0;
        talk(&mut m, speaker, &mut frame, 25);
        m.crash(gone);
        // No new plan can have been made yet for most of this: nobody knows.
        talk(&mut m, speaker, &mut frame, 100);
        m.run_for(Duration::from_millis(300));
        for node in m.live().into_iter().filter(|node| *node != speaker) {
            assert_eq!(
                heard(&m, node, speaker),
                (0..125).collect::<Vec<_>>(),
                "{gone} went: {node}"
            );
        }
    }
}

#[test]
fn pictures_come_whole_from_someone_hops_away() {
    let mut m = gathered(12, 4);
    // Someone 0 has no link to.
    let beside: BTreeSet<u32> = m.links_of(0).into_iter().collect();
    let far = (1..12).find(|node| !beside.contains(node)).unwrap();
    assert!(m.watch(0, far, true));
    m.run_for(Duration::from_millis(300));
    assert!(m.filming(far));
    for group in 0..5 {
        assert!(m.film(far, group, &[b"key", b"then", b"more"], true));
        m.run_for(Duration::from_millis(100));
    }
    let alias = m.camera_alias(0, far).unwrap();
    let seen: Vec<u64> = m
        .seen_by(0)
        .iter()
        .filter(|(a, ..)| *a == alias)
        .map(|(_, group, _)| *group)
        .collect();
    assert_eq!(
        seen.len(),
        15,
        "three frames of each of five groups: {seen:?}"
    );
    assert_eq!(m.twice(0).video_bytes, 0);
    // Whoever films sends its own; someone between passes it on; nobody else sends any.
    let sending: Vec<u32> = (0..12)
        .filter(|node| m.sent(*node).others.video_bytes > 0)
        .collect();
    assert!(!sending.is_empty() && !sending.contains(&0) && !sending.contains(&far));
    assert!(sending.len() <= 3, "only those on the one way: {sending:?}");
    assert!(m.sent(far).own.video_bytes > 0);
    assert_eq!(m.sent(far).others.video_bytes, 0);
    assert_eq!(m.sent(0).own.video_bytes, 0);
}
