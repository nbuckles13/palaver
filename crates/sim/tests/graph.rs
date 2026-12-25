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
    rest(&mut m, 30 * SECOND);
    let mut frame = 0;
    talk(&mut m, 7, &mut frame, 100);
    m.run_for(Duration::from_millis(300));
    for node in 0..12 {
        let (has, sent) = (links(&m, node) as u64, m.sent(node));
        if node == 7 {
            assert_eq!(sent.own.audio_packets, 100 * has, "its own, on every link");
            assert_eq!(sent.others.audio_packets, 0);
            assert_eq!(sent.taken_on, 0, "nothing of another's came to pass on");
        } else {
            assert_eq!(sent.own.audio_packets, 0, "{node} said nothing");
            assert_eq!(sent.others.audio_packets, 100 * (has - 1), "{node}");
            // What comes again is at most a copy by each other link: none by a link
            // to whoever had the frame from this node first.
            assert!(m.twice(node).audio_packets <= 100 * (has - 1), "{node}");
            // What it took in to pass on is counted once, however many it went to.
            let (taken, passed) = (sent.taken_on, sent.others.audio_bytes);
            assert_eq!(taken * (has - 1), passed, "{node}");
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
    rest(&mut m, 30 * SECOND);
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
    // What each between took in to pass on is what it passed on, to the one beyond.
    for node in sending {
        let sent = m.sent(node);
        assert_eq!(sent.taken_on, sent.others.video_bytes, "{node}");
    }
    assert_eq!((m.sent(far).taken_on, m.sent(0).taken_on), (0, 0));
    assert_eq!(m.sent(0).own.video_bytes, 0);
}

/// Run until no plan has been made for two seconds, up to `limit`.
fn rest(m: &mut Meeting, limit: Duration) {
    let start = m.now();
    let (mut plans, mut since) = (m.stats().plans_issued, m.now());
    while m.now().saturating_since(since) < 2 * SECOND {
        m.run_for(Duration::from_millis(50));
        let now = m.stats().plans_issued;
        if now != plans || m.settled().is_err() {
            (plans, since) = (now, m.now());
        }
        assert!(m.now().saturating_since(start) < limit, "never at rest");
    }
}

/// The fewest and the most links anyone has, by the plan settled on.
fn spread(m: &Meeting) -> (usize, usize) {
    let all = m.live().into_iter().map(|node| links(m, node));
    (all.clone().min().unwrap(), all.max().unwrap())
}

#[test]
fn the_conductor_changes_how_many_links_each_is_given_and_nobody_loses_a_frame() {
    let mut m = gathered(12, 5);
    rest(&mut m, 30 * SECOND);
    assert_eq!(m.settled().unwrap().link_ceiling, 5);
    assert_eq!(m.link_ceiling(4, 3), None, "only the conductor can");
    let mut frame = 0;
    talk(&mut m, 7, &mut frame, 25);
    // Fewer: links are given up, never so that anyone is cut off.
    assert_eq!(m.link_ceiling(0, 3), Some(3));
    talk(&mut m, 7, &mut frame, 100);
    rest(&mut m, 30 * SECOND);
    assert_eq!(m.settled().unwrap().link_ceiling, 3);
    let (fewest, most) = spread(&m);
    assert!(fewest >= 2 && most <= 3, "{fewest} to {most} links");
    // More: links are added.
    talk(&mut m, 7, &mut frame, 25);
    assert_eq!(m.link_ceiling(0, 7), Some(7));
    talk(&mut m, 7, &mut frame, 100);
    rest(&mut m, 30 * SECOND);
    assert!(spread(&m).1 > 3, "{:?}", spread(&m));
    // What is asked is held within what a node can be given.
    assert_eq!(m.link_ceiling(0, 1), Some(2));
    assert_eq!(m.link_ceiling(0, 99), Some(12));
    m.run_for(Duration::from_millis(300));
    for node in (0..12).filter(|node| *node != 7) {
        assert_eq!(heard(&m, node, 7), (0..250).collect::<Vec<_>>(), "{node}");
    }
}

#[test]
fn whoever_conducts_next_keeps_to_the_links_the_plan_says() {
    let mut m = gathered(10, 6);
    rest(&mut m, 30 * SECOND);
    assert_eq!(m.link_ceiling(0, 3), Some(3));
    rest(&mut m, 30 * SECOND);
    // The conductor is lost; another takes its place, and someone joins.
    m.crash(0);
    rest(&mut m, 30 * SECOND);
    let next = m.conductor_of(1).unwrap();
    assert_ne!(next, 0);
    assert!(m.join(20, next));
    rest(&mut m, 30 * SECOND);
    let plan = m.settled().unwrap();
    assert_eq!(plan.link_ceiling, 3);
    assert_eq!(plan.roster.len(), 10);
    let (fewest, most) = spread(&m);
    assert!(fewest >= 2 && most <= 3, "{fewest} to {most} links");
}

#[test]
fn a_khef_tells_its_neighbours_how_much_room_it_has_and_nobody_farther() {
    use palaver_proto::Room;
    // Twelve at five links each: not everyone is linked to everyone.
    let mut m = gathered(12, 5);
    rest(&mut m, 10 * SECOND);
    // Every neighbour has said, and that it has plenty: nobody has a limit.
    for node in 0..12 {
        let rooms = m.rooms(node);
        let mut said: Vec<u32> = rooms.iter().map(|(peer, _)| *peer).collect();
        said.sort_unstable();
        let mut linked = m.links_of(node);
        linked.sort_unstable();
        assert_eq!(said, linked, "node {node}");
        assert!(rooms.iter().all(|(_, room)| *room == Room::Ample));
    }
    // One that sends nearly all it may says so to those linked to it, and they alone
    // hear of it.
    let short = |m: &Meeting, room: Room| {
        for node in (0..12).filter(|node| *node != 3) {
            let rooms = m.rooms(node).into_iter();
            let said: Vec<(u32, Room)> = rooms.filter(|(_, room)| *room != Room::Ample).collect();
            let linked = m.links_of(node).contains(&3);
            let expected = if linked { vec![(3, room)] } else { Vec::new() };
            assert_eq!(said, expected, "node {node}");
        }
    };
    assert!((0..12).any(|node| node != 3 && !m.links_of(node).contains(&3)));
    m.sending(3, 1_000, 950);
    m.run_for(Duration::from_millis(200));
    short(&m, Room::Full);
    // And says so again when it has some.
    m.sending(3, 1_000, 700);
    m.run_for(Duration::from_millis(200));
    short(&m, Room::Tight);
}

#[test]
fn a_meeting_rewired_by_hand_is_wired_afresh_when_asked_and_nobody_loses_a_frame() {
    let mut m = gathered(12, 5);
    rest(&mut m, 30 * SECOND);
    let wiring = |m: &Meeting| -> BTreeSet<(u32, u32)> {
        let links = (0..12).flat_map(|node| m.links_of(node).into_iter().map(move |to| (node, to)));
        links.filter(|(a, b)| a < b).collect()
    };
    assert!(!m.wire_afresh(4), "only the conductor can");
    // Rewired by hand a few times.
    let mut frame = 0;
    for _ in 0..3 {
        talk(&mut m, 7, &mut frame, 25);
        assert!(m.rewire(0).is_some());
        talk(&mut m, 7, &mut frame, 50);
        rest(&mut m, 30 * SECOND);
    }
    // Each plan keeps what it can of the last, so it stays as it was left: until it
    // is wired afresh, which draws the graph the rule would for these twelve from
    // nothing (by how near each is to each as measured now, so not always the same
    // one), within the links each may have.
    let by_hand = wiring(&m);
    talk(&mut m, 7, &mut frame, 25);
    assert!(m.wire_afresh(0));
    talk(&mut m, 7, &mut frame, 100);
    rest(&mut m, 30 * SECOND);
    assert_ne!(wiring(&m), by_hand);
    let (fewest, most) = spread(&m);
    assert!(fewest >= 2 && most <= 5, "{fewest} to {most} links");
    m.run_for(Duration::from_millis(300));
    let all: Vec<u64> = (0..frame).collect();
    for node in (0..12).filter(|node| *node != 7) {
        assert_eq!(heard(&m, node, 7), all, "{node}");
    }
}
