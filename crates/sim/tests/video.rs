//! Video across a whole meeting: the real nodes, the conductor's plan, simulated links.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test may stop where it stands"
)]

use palaver_node::{LinkLoad, MOVE_EVERY};
use palaver_sim::NodeId;
use palaver_sim::meeting::Meeting;
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);

/// A settled meeting of `nodes`, created by node 0 and joined through it.
fn gathered(nodes: u32, seed: u64) -> Meeting {
    let mut m = Meeting::new(seed).unwrap();
    assert!(m.create(0));
    for node in 1..nodes {
        m.run_for(Duration::from_millis(100));
        assert!(m.join(node, 0));
    }
    settle(&mut m);
    m
}

fn settle(m: &mut Meeting) {
    for _ in 0..400 {
        if m.settled().is_ok() {
            return;
        }
        m.run_for(Duration::from_millis(50));
    }
    panic!("not settled: {}", m.settled().unwrap_err());
}

/// The frames `node` was shown of `of`'s camera: (group, frame).
fn shown(m: &Meeting, node: NodeId, of: NodeId) -> Vec<(u64, Vec<u8>)> {
    let alias = m.camera_alias(node, of).unwrap();
    m.seen_by(node)
        .iter()
        .filter(|(a, _, _)| *a == alias)
        .map(|(_, group, frame)| (*group, frame.clone()))
        .collect()
}

/// The nodes joined to `node` by the audio tree, in the plan it follows.
fn beside(m: &Meeting, node: NodeId) -> Vec<NodeId> {
    let me = Meeting::id_of(node);
    m.plan_of(node)
        .unwrap()
        .audio_overlay
        .iter()
        .filter_map(|edge| {
            if edge.0 == me {
                m.node_of(&edge.1)
            } else if edge.1 == me {
                m.node_of(&edge.0)
            } else {
                None
            }
        })
        .collect()
}

#[test]
fn a_camera_is_made_only_while_someone_in_the_meeting_watches_it() {
    let mut m = gathered(6, 11);
    m.run_for(SECOND);
    assert!((0..6).all(|node| !m.filming(node)), "nobody watches yet");
    assert!(m.watch(5, 2, true));
    m.run_for(SECOND);
    let filming: Vec<NodeId> = (0..6).filter(|node| m.filming(*node)).collect();
    assert_eq!(filming, [2]);
    assert!(m.watch(5, 2, false));
    m.run_for(SECOND);
    assert!(!m.filming(2));
}

#[test]
fn every_node_can_watch_every_other_and_sees_whole_frames_in_order() {
    let mut m = gathered(6, 12);
    for watcher in 0..6 {
        for of in (0..6).filter(|of| *of != watcher) {
            assert!(m.watch(watcher, of, true));
        }
    }
    m.run_for(SECOND);
    assert!((0..6).all(|node| m.filming(node)));
    for of in 0..6 {
        let big = vec![u8::try_from(of).unwrap(); 30_000];
        assert!(m.film(of, 0, &[&big, b"delta one"], false));
        m.run_for(Duration::from_millis(33));
        assert!(m.film(of, 0, &[b"delta two"], true));
    }
    m.run_for(SECOND);
    for watcher in 0..6 {
        for of in (0..6).filter(|of| *of != watcher) {
            let got = shown(&m, watcher, of);
            let big = vec![u8::try_from(of).unwrap(); 30_000];
            assert_eq!(
                got,
                [
                    (0, big),
                    (0, b"delta one".to_vec()),
                    (0, b"delta two".to_vec())
                ],
                "{watcher} watching {of}"
            );
        }
        assert_eq!(m.seen_by(watcher).len(), 15, "and nothing of its own");
    }
    assert_eq!(m.stats().sessions_closed, 0);
}

#[test]
fn a_later_watcher_costs_one_key_frame_and_then_sees_the_picture() {
    let mut m = gathered(5, 13);
    assert!(m.watch(1, 0, true));
    m.run_for(SECOND);
    assert!(m.film(0, 0, &[b"key"], false));
    m.run_for(SECOND);
    assert_eq!(m.key_frames_asked(0), 0);
    assert!(m.watch(2, 0, true));
    assert!(m.watch(3, 0, true));
    m.run_for(SECOND);
    assert_eq!(m.key_frames_asked(0), 1, "one for the two of them");
    assert_eq!(shown(&m, 2, 0), [], "the group under way is not theirs");
    assert!(m.film(0, 1, &[b"key again"], true));
    m.run_for(SECOND);
    for watcher in [1, 2, 3] {
        assert_eq!(
            shown(&m, watcher, 0).last(),
            Some(&(1, b"key again".to_vec())),
            "{watcher}"
        );
    }
}

#[test]
fn when_a_node_on_the_way_crashes_the_picture_returns_by_the_new_plan() {
    let mut m = gathered(6, 14);
    let conductor = m.node_of(&m.plan_of(0).unwrap().conductor).unwrap();
    // A node in the middle of the tree that is not the conductor, and two it joins.
    let middle = (0..6)
        .find(|node| *node != conductor && beside(&m, *node).len() >= 2)
        .unwrap();
    let ends = beside(&m, middle);
    let (watcher, of) = (ends[0], ends[1]);
    assert!(m.watch(watcher, of, true));
    m.run_for(SECOND);
    assert!(m.film(of, 0, &[b"before"], true));
    m.run_for(SECOND);
    assert_eq!(shown(&m, watcher, of), [(0, b"before".to_vec())]);

    m.crash(middle);
    m.run_for(5 * SECOND);
    settle(&mut m);
    m.run_for(2 * SECOND);
    assert!(m.filming(of), "the watching is taken up again by itself");
    assert!(m.film(of, 1, &[b"after"], true));
    m.run_for(SECOND);
    assert_eq!(shown(&m, watcher, of).last(), Some(&(1, b"after".to_vec())));
}

/// A camera that films a frame at a time, and begins a new group when one is asked for.
struct Camera {
    node: NodeId,
    group: u64,
    keys: u64,
    filmed: Vec<(u64, Vec<u8>)>,
}

impl Camera {
    const fn of(node: NodeId) -> Self {
        Self {
            node,
            group: 0,
            keys: 0,
            filmed: Vec::new(),
        }
    }

    /// Film the next frame. A key frame that was asked for ends the group with this
    /// frame, so that the next begins one.
    fn roll(&mut self, m: &mut Meeting) {
        let frame = format!("{} {}", self.node, self.filmed.len()).into_bytes();
        let asked = m.key_frames_asked(self.node);
        let ends = asked > self.keys;
        self.keys = asked;
        assert!(m.film(self.node, self.group, &[&frame], ends));
        self.filmed.push((self.group, frame));
        if ends {
            self.group += 1;
        }
    }
}

#[test]
fn the_conductor_rewires_links_when_asked_and_neither_sound_nor_picture_is_lost() {
    // However the packets happen to fall: links differ in delay from one seed to the next.
    for seed in [27, 5, 62] {
        rewired_with_nothing_lost(seed);
    }
}

/// How long between two frames of a camera, and two packets of a talker, in these tests.
const TICK: Duration = Duration::from_millis(33);

fn rewired_with_nothing_lost(seed: u64) {
    // Too many to be all linked to each other: pictures go by others, and there are
    // links to rewire.
    let mut m = gathered(10, seed);
    // Only the conductor can; and it rewires one link after another, round the meeting.
    assert_eq!(m.rewire(3), None);
    let watching = [
        (1, 2),
        (2, 1),
        (3, 5),
        (5, 4),
        (4, 0),
        (0, 3),
        (6, 9),
        (9, 7),
        (8, 6),
        (7, 8),
    ];
    for (watcher, of) in watching {
        assert!(m.watch(watcher, of, true));
    }
    m.run_for(SECOND);
    let mut cameras: Vec<Camera> = (0..10).map(Camera::of).collect();
    let mut rewired = 0;
    // What a change costs in pictures: while the old way and the new both carry, a
    // khef is given the start of a group or two twice, for each of the tracks it may
    // have turning at once. A frame here is a dozen bytes with what wraps it.
    let most_pictures = 8 * 12;
    let twice =
        |m: &Meeting| -> Vec<u64> { (0..10).map(|node| m.twice(node).video_bytes).collect() };
    let mut before = twice(&m);
    let mut groups_before = Vec::new();
    for tick in 0..450u64 {
        if tick == 29 {
            groups_before = cameras.iter().map(|camera| camera.group).collect();
        }
        // A change every three seconds.
        let since = tick % 90;
        if since == 30
            && let Some([who, from, to]) = m.rewire(0)
        {
            assert!(who != to && to != from);
            rewired += 1;
        }
        if since == 89 {
            // The change is over, and the pictures that came twice are few.
            let after = twice(&m);
            for (node, (was, is)) in before.iter().zip(&after).enumerate() {
                let pictures = is - was;
                assert!(
                    pictures <= most_pictures,
                    "seed {seed}: {pictures} bytes twice at {node}"
                );
            }
            before = after;
        }
        for camera in &mut cameras {
            camera.roll(&mut m);
        }
        for speaker in [1, 4] {
            assert!(m.speak(speaker, tick, 100));
        }
        m.run_for(TICK);
    }
    m.run_for(SECOND);
    settle(&mut m);
    assert!(rewired >= 3, "seed {seed}: rewired {rewired} times");
    // And no change cost a key frame.
    let groups: Vec<u64> = cameras.iter().map(|camera| camera.group).collect();
    assert_eq!(
        groups, groups_before,
        "seed {seed}: a key frame was asked for"
    );
    assert!(m.plan_of(0).unwrap().audio_retiring.is_empty());

    for (watcher, of) in watching {
        let camera = cameras.iter().find(|camera| camera.node == of).unwrap();
        let mut got = shown(&m, watcher, of);
        got.sort();
        let mut filmed = camera.filmed.clone();
        filmed.sort();
        assert!(
            got == filmed,
            "seed {seed}: {watcher} watching {of}: {} of {}",
            got.len(),
            filmed.len()
        );
    }
    for listener in 0..10 {
        for speaker in [1, 4] {
            if listener != speaker {
                let alias = m.microphone_alias(listener, speaker).unwrap();
                let heard = m.heard_by(listener).iter().filter(|(a, _)| *a == alias);
                assert_eq!(heard.count(), 450, "seed {seed}: {listener} of {speaker}");
            }
        }
    }
}

#[test]
fn someone_the_pictures_cross_leaves_and_no_frame_is_lost_nor_a_key_frame_asked() {
    for seed in [21, 22, 23] {
        let mut m = gathered(8, seed);
        // Whoever has most links of the tree, other than the conductor, leaves; two
        // of its neighbours watch each other across it.
        let leaver = (1..8).max_by_key(|node| beside(&m, *node).len()).unwrap();
        let near = beside(&m, leaver);
        assert!(near.len() > 1, "seed {seed}: someone is inside the tree");
        let (a, b) = (near[0], near[1]);
        for (watcher, of) in [(a, b), (b, a)] {
            assert!(m.watch(watcher, of, true));
        }
        m.run_for(SECOND);
        let mut cameras = [Camera::of(a), Camera::of(b)];
        let mut groups_before = Vec::new();
        for tick in 0..240u64 {
            if tick == 29 {
                groups_before = cameras.iter().map(|camera| camera.group).collect();
            }
            if tick == 30 {
                m.leave(leaver);
            }
            for camera in &mut cameras {
                camera.roll(&mut m);
            }
            m.run_for(TICK);
        }
        m.run_for(SECOND);
        settle(&mut m);
        assert!(!m.live().contains(&leaver), "seed {seed}");
        let groups: Vec<u64> = cameras.iter().map(|camera| camera.group).collect();
        assert_eq!(groups, groups_before, "seed {seed}: a key frame was asked");
        for (watcher, of) in [(a, b), (b, a)] {
            let camera = cameras.iter().find(|camera| camera.node == of).unwrap();
            let mut got = shown(&m, watcher, of);
            got.sort();
            let mut filmed = camera.filmed.clone();
            filmed.sort();
            assert!(
                got == filmed,
                "seed {seed}: {watcher} watching {of}: {} of {}",
                got.len(),
                filmed.len()
            );
        }
        assert_eq!(m.stats().sessions_closed, 0);
    }
}

#[test]
fn the_links_each_is_given_change_while_everyone_watches_everyone_and_no_frame_is_lost() {
    for seed in [31, 32, 33] {
        ceiling_changed_with_nothing_lost(seed);
    }
}

fn ceiling_changed_with_nothing_lost(seed: u64) {
    // Few enough to be all linked to each other, until they are given fewer links.
    let mut m = gathered(6, seed);
    let watching: Vec<(NodeId, NodeId)> = (0..6)
        .flat_map(|watcher| (0..6).map(move |of| (watcher, of)))
        .filter(|(watcher, of)| watcher != of)
        .collect();
    for (watcher, of) in &watching {
        assert!(m.watch(*watcher, *of, true));
    }
    m.run_for(SECOND);
    let mut cameras: Vec<Camera> = (0..6).map(Camera::of).collect();
    let mut groups_before = Vec::new();
    let asked = [4, 3, 4, 5];
    for tick in 0..600u64 {
        if tick == 29 {
            groups_before = cameras.iter().map(|camera| camera.group).collect();
        }
        if tick % 150 == 30 {
            let links = asked[usize::try_from(tick / 150).unwrap()];
            assert_eq!(m.link_ceiling(0, links), Some(links));
        }
        for camera in &mut cameras {
            camera.roll(&mut m);
        }
        m.run_for(TICK);
    }
    m.run_for(SECOND);
    settle(&mut m);
    let groups: Vec<u64> = cameras.iter().map(|camera| camera.group).collect();
    assert_eq!(
        groups, groups_before,
        "seed {seed}: a key frame was asked for"
    );
    for (watcher, of) in watching {
        let camera = cameras.iter().find(|camera| camera.node == of).unwrap();
        let mut got = shown(&m, watcher, of);
        got.sort();
        let mut filmed = camera.filmed.clone();
        filmed.sort();
        assert!(
            got == filmed,
            "seed {seed}: {watcher} watching {of}: {} of {}",
            got.len(),
            filmed.len()
        );
    }
}

#[test]
fn a_watcher_takes_a_picture_by_another_neighbour_when_asked_and_loses_no_frame() {
    // Twelve at five links each: some are two links apart, by more than one way.
    let mut m = gathered(12, 9);
    m.run_for(2 * SECOND);
    settle(&mut m);
    // A watcher and a camera with two neighbours of the watcher's as near to it.
    let mut found = None;
    'pairs: for watcher in 0..12 {
        for of in (0..12).filter(|of| *of != watcher) {
            assert!(m.watch(watcher, of, true));
            m.run_for(Duration::from_millis(300));
            // Whether there is another is known before it is asked for.
            let could = m.could_turn(watcher, of);
            let turned = m.another_way(watcher, of);
            assert_eq!(could, turned.is_some(), "{watcher} of {of}");
            if let Some([was, is]) = turned {
                found = Some((watcher, of, was, is));
                break 'pairs;
            }
            assert!(m.watch(watcher, of, false));
        }
    }
    let (watcher, of, was, is) = found.unwrap();
    assert_ne!(was, is);
    let alias = m.camera_alias(watcher, of).unwrap();
    let mut camera = Camera::of(of);
    for tick in 0..120u64 {
        // Turned again and again while the camera rolls.
        if tick % 30 == 15 {
            assert!(m.another_way(watcher, of).is_some(), "tick {tick}");
        }
        camera.roll(&mut m);
        m.run_for(TICK);
    }
    m.run_for(SECOND);
    assert_eq!(camera.group, 0, "no key frame was asked for");
    let mut got = shown(&m, watcher, of);
    got.sort();
    let mut filmed = camera.filmed.clone();
    filmed.sort();
    assert!(got == filmed, "{} of {}", got.len(), filmed.len());
    // It is asked of one neighbour, and that one passes it on here.
    let mine = m.video_ways(watcher);
    let (_, from, _) = mine.iter().find(|(a, ..)| *a == alias).unwrap();
    let from = from.unwrap();
    let theirs = m.video_ways(from);
    let (_, _, to) = theirs.iter().find(|(a, ..)| *a == alias).unwrap();
    assert!(to.contains(&watcher), "{theirs:?}");
}

#[test]
fn whoever_watches_knows_every_node_a_picture_has_passed_through_and_is_told_when_that_changes() {
    // Twelve at four links each: some are three links apart, by more than one way.
    let mut m = gathered(12, 9);
    assert_eq!(m.link_ceiling(0, 4), Some(4));
    m.run_for(3 * SECOND);
    settle(&mut m);
    // The way is the camera's node, then each it is taken from in turn, to here:
    // each linked to the next, and each knowing the same way as far as itself.
    let sound = |m: &Meeting, watcher: NodeId, of: NodeId, alias: u64| {
        let way = m.way_of(watcher, alias).unwrap();
        assert_eq!((way.first(), way.last()), (Some(&of), Some(&watcher)));
        for (place, pair) in way.windows(2).enumerate() {
            assert!(m.links_of(pair[0]).contains(&pair[1]), "{way:?}");
            assert_eq!(m.way_of(pair[0], alias).unwrap(), way[..=place]);
        }
        way
    };
    // Somebody watches a camera three links off, and the node it takes it from has
    // another way as near.
    let mut found = None;
    'pairs: for watcher in 0..12 {
        for of in (0..12).filter(|of| *of != watcher) {
            assert!(m.watch(watcher, of, true));
            m.run_for(Duration::from_millis(300));
            let alias = m.camera_alias(watcher, of).unwrap();
            let way = sound(&m, watcher, of, alias);
            if way.len() > 3 && m.another_way(way[way.len() - 2], of).is_some() {
                found = Some((watcher, of, alias, way));
                break 'pairs;
            }
            assert!(m.watch(watcher, of, false));
        }
    }
    // That node turned, the watcher is told the new way without asking.
    let (watcher, of, alias, was) = found.unwrap();
    m.run_for(SECOND);
    let is = sound(&m, watcher, of, alias);
    assert_ne!(was, is);
    assert_eq!(was[was.len() - 2..], is[is.len() - 2..]);
}

#[test]
fn when_every_nearer_neighbour_says_no_the_picture_comes_a_longer_way_round() {
    // Twelve at four links each: some are three links apart.
    let mut m = gathered(12, 9);
    assert_eq!(m.link_ceiling(0, 4), Some(4));
    m.run_for(3 * SECOND);
    settle(&mut m);
    // Somebody watches a camera that is not beside it.
    let mut found = None;
    for (watcher, of) in (0..12).flat_map(|w| (0..12).map(move |of| (w, of))) {
        if watcher == of || found.is_some() {
            continue;
        }
        assert!(m.watch(watcher, of, true));
        m.run_for(Duration::from_millis(300));
        let alias = m.camera_alias(watcher, of).unwrap();
        let way = m.way_of(watcher, alias).unwrap();
        assert!(m.watch(watcher, of, false));
        m.run_for(Duration::from_millis(300));
        if way.len() > 2 {
            found = Some((watcher, of, alias, way.len()));
        }
    }
    let (watcher, of, alias, shortest) = found.unwrap();
    // Whoever it is taken from is made to refuse, and it is watched afresh: it comes
    // by another, and when every nearer one has refused, by one that is no nearer.
    let (mut longest, mut group) = (shortest, 0);
    let mut refusing = Vec::new();
    for _ in 0..4 {
        assert!(m.watch(watcher, of, true));
        m.run_for(SECOND);
        let Some(way) = m.way_of(watcher, alias) else {
            break;
        };
        let by = way[way.len() - 2];
        assert!(
            !refusing.contains(&by),
            "{way:?} though {refusing:?} refuse"
        );
        let mut once = way.clone();
        once.sort_unstable();
        once.dedup();
        assert_eq!(once.len(), way.len(), "{way:?} comes round to itself");
        longest = longest.max(way.len());
        // And the pictures come by it.
        let frame = format!("by {by}").into_bytes();
        assert!(m.film(of, group, &[&frame], true));
        m.run_for(SECOND);
        assert_eq!(shown(&m, watcher, of).last(), Some(&(group, frame)));
        group += 1;
        assert!(m.watch(watcher, of, false));
        m.run_for(Duration::from_millis(300));
        if by == of {
            break;
        }
        m.refuse(by, true);
        refusing.push(by);
    }
    assert!(longest > shortest, "{longest} after {refusing:?} refused");
}

#[test]
fn when_everyone_says_no_it_is_counted_and_the_picture_comes_once_someone_will_send_it() {
    // Three, each linked to the others. 2 watches 1's camera, which 1 then sends
    // nobody else; and 2 will pass nothing on.
    let mut m = gathered(3, 4);
    assert!(m.watch(2, 1, true));
    m.run_for(SECOND);
    m.refuse(1, true);
    m.refuse(2, true);
    assert_eq!(m.refusals(0), (0, 0));
    // 0 asks the camera, then the only other there is, and is left with nobody.
    assert!(m.watch(0, 1, true));
    m.run_for(SECOND);
    let (refused, nowhere) = m.refusals(0);
    assert!(
        refused >= 2 && nowhere >= 1,
        "{refused} refused, {nowhere} nowhere"
    );
    assert!(m.film(1, 0, &[b"for 2 alone"], true));
    m.run_for(SECOND);
    assert_eq!(shown(&m, 0, 1), []);
    // It goes on asking; and once 2 will pass it on, and its no is forgotten, the
    // picture comes that way.
    m.refuse(2, false);
    m.run_for(12 * SECOND);
    assert!(m.film(1, 1, &[b"for both"], true));
    m.run_for(SECOND);
    assert_eq!(shown(&m, 0, 1).last(), Some(&(1, b"for both".to_vec())));
    let alias = m.camera_alias(0, 1).unwrap();
    assert_eq!(m.way_of(0, alias), Some(vec![1, 2, 0]));
}

/// What a link carries, for a node to be told.
const fn carries(sending: u64, congested: bool) -> LinkLoad {
    LinkLoad {
        sending,
        video: sending,
        congested,
    }
}

#[test]
fn a_node_that_sends_more_than_it_may_is_taken_less_from_and_no_picture_stops() {
    // Three, each linked to the others; 0 and 2 both watch 1's camera, from 1.
    let mut m = gathered(3, 4);
    assert!(m.watch(0, 1, true) && m.watch(2, 1, true));
    m.run_for(SECOND);
    let alias = m.camera_alias(0, 1).unwrap();
    assert_eq!(m.way_of(0, alias), Some(vec![1, 0]));
    assert_eq!(m.way_of(2, alias), Some(vec![1, 2]));
    assert!(m.film(1, 0, &[b"to both"], true));
    m.run_for(SECOND);
    // 1 may send a megabit and sends two: each is told to take half a megabit less.
    let over = [
        (0, carries(1_000_000, false)),
        (2, carries(1_000_000, false)),
    ];
    m.loads(1, 1_000_000, &over);
    m.run_for(Duration::from_millis(200));
    assert_eq!(m.spares(0), [(1, Some(-500_000)), (2, None)]);
    assert_eq!(m.spares(2), [(0, None), (1, Some(-500_000))]);
    // One of them takes the camera through the other, which has it from 1 still:
    // not both, for then it would come to each through the other.
    m.run_for(2 * MOVE_EVERY);
    let ways = [m.way_of(0, alias).unwrap(), m.way_of(2, alias).unwrap()];
    assert!(
        ways == [vec![1, 2, 0], vec![1, 2]] || ways == [vec![1, 0], vec![1, 0, 2]],
        "{ways:?}"
    );
    assert_eq!(m.moved(0) + m.moved(2), 1, "one was enough");
    assert_eq!((m.refusals(0), m.refusals(2)), ((0, 0), (0, 0)));
    // The pictures never stopped: the old way carried till the new one did.
    assert!(m.film(1, 1, &[b"by the new way"], true));
    m.run_for(SECOND);
    for watcher in [0, 2] {
        let seen = shown(&m, watcher, 1);
        let groups: Vec<u64> = seen.iter().map(|(group, _)| *group).collect();
        assert_eq!(groups, [0, 1], "{watcher}");
    }
    // 1 now sends one of them and is within what it may: nothing more is moved, and
    // the way that was taken holds.
    let (to_0, to_2) = if ways[0].len() == 2 {
        (1_000_000, 0)
    } else {
        (0, 1_000_000)
    };
    let within = [(0, carries(to_0, false)), (2, carries(to_2, false))];
    m.loads(1, 1_000_000, &within);
    m.run_for(3 * MOVE_EVERY);
    assert_eq!(m.moved(0) + m.moved(2), 1);
    assert_eq!(
        [m.way_of(0, alias).unwrap(), m.way_of(2, alias).unwrap()],
        ways
    );
}

#[test]
fn signs_that_one_link_carries_no_more_move_what_comes_by_it_and_nothing_else() {
    // Three, each linked to the others; 0 and 2 both watch 1's camera, from 1,
    // which has been given no limit.
    let mut m = gathered(3, 4);
    assert!(m.watch(0, 1, true) && m.watch(2, 1, true));
    m.run_for(SECOND);
    let alias = m.camera_alias(0, 1).unwrap();
    assert!(m.film(1, 0, &[b"to both"], true));
    m.run_for(SECOND);
    // The link from 1 to 0 shows signs once, which is nothing to go by; and again:
    // 0 is to ask for no more, and stays.
    let signs = [
        (0, carries(1_000_000, true)),
        (2, carries(1_000_000, false)),
    ];
    m.loads(1, 0, &signs);
    m.run_for(SECOND);
    assert_eq!(m.spares(0), [(1, None), (2, None)]);
    m.loads(1, 0, &signs);
    m.run_for(MOVE_EVERY);
    assert_eq!(m.spares(0), [(1, Some(0)), (2, None)]);
    assert_eq!((m.moved(0), m.way_of(0, alias)), (0, Some(vec![1, 0])));
    // They stay: 0 is to take less, and takes the camera through 2. 2, on whose
    // link there was no sign, is told nothing and goes on as it was.
    m.loads(1, 0, &signs);
    m.run_for(Duration::from_millis(200));
    assert_eq!(m.spares(0), [(1, Some(-200_000)), (2, None)]);
    assert_eq!(m.spares(2), [(0, None), (1, None)]);
    m.run_for(MOVE_EVERY);
    assert_eq!((m.moved(0), m.moved(2)), (1, 0));
    assert_eq!(m.way_of(0, alias), Some(vec![1, 2, 0]));
    assert_eq!(m.way_of(2, alias), Some(vec![1, 2]));
    assert_eq!((m.refusals(0), m.refusals(2)), ((0, 0), (0, 0)));
    assert!(m.film(1, 1, &[b"round by 2"], true));
    m.run_for(SECOND);
    assert_eq!(shown(&m, 0, 1).last(), Some(&(1, b"round by 2".to_vec())));
}
