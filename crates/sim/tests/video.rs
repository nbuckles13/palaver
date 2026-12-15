//! Video across a whole meeting: the real nodes, the conductor's plan, simulated links.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test may stop where it stands"
)]

use palaver_khef_core::{Twice, VideoConfig};
use palaver_proto::Edge;
use palaver_sim::NodeId;
use palaver_sim::meeting::Meeting;
use palaver_topology::{Input, Wiring, wire};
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

fn edge(a: NodeId, b: NodeId) -> Edge {
    let (a, b) = (Meeting::id_of(a), Meeting::id_of(b));
    if a < b { Edge(a, b) } else { Edge(b, a) }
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
fn the_way_to_a_camera_changes_under_those_watching_and_no_frame_is_lost() {
    // However the packets happen to fall: links differ in delay from one seed to the next.
    for seed in [15, 3, 44, 90] {
        rerouted_with_nothing_lost(seed);
    }
}

fn rerouted_with_nothing_lost(seed: u64) {
    let mut m = gathered(5, seed);
    assert!(m.plan_of(0).unwrap().audio_overlay.contains(&edge(0, 4)));
    // The one who is moved watches and is watched; so is one who is not.
    let watching = [(4, 2), (0, 4), (3, 4), (3, 2)];
    for (watcher, of) in watching {
        assert!(m.watch(watcher, of, true));
    }
    m.run_for(SECOND);
    let mut cameras = [Camera::of(2), Camera::of(4)];
    let mut groups_before = [0, 0];
    for tick in 0..150 {
        if tick == 30 {
            groups_before = [cameras[0].group, cameras[1].group];
            m.rule(four_under_one);
        }
        for camera in &mut cameras {
            camera.roll(&mut m);
        }
        m.run_for(Duration::from_millis(33));
    }
    m.run_for(SECOND);
    settle(&mut m);
    let after = m.plan_of(0).unwrap();
    assert!(
        after.audio_overlay.contains(&edge(1, 4)) && !after.audio_overlay.contains(&edge(0, 4))
    );
    // A way that changes by the plan costs no key frame: every group goes on, taken
    // up by the new way between two frames.
    assert_eq!(
        [cameras[0].group, cameras[1].group],
        groups_before,
        "seed {seed}: a key frame was asked for"
    );

    // Each saw every frame once. (Two groups may reach a watcher a little out of step
    // while the way changes; within a group the frames are in order.)
    for (watcher, of) in watching {
        let camera = cameras.iter().find(|camera| camera.node == of).unwrap();
        let mut got = shown(&m, watcher, of);
        let in_order = got.clone();
        got.sort();
        let mut filmed = camera.filmed.clone();
        filmed.sort();
        assert_eq!(
            got.len(),
            filmed.len(),
            "seed {seed}: {watcher} watching {of}"
        );
        assert!(got == filmed, "seed {seed}: {watcher} watching {of}");
        for group in 0..=camera.group {
            let of_group = |frames: &[(u64, Vec<u8>)]| -> Vec<Vec<u8>> {
                let own = frames.iter().filter(|(g, _)| *g == group);
                own.map(|(_, frame)| frame.clone()).collect()
            };
            assert_eq!(
                of_group(&in_order),
                of_group(&camera.filmed),
                "group {group}"
            );
        }
    }
    assert_eq!(m.stats().sessions_closed, 0);
}

#[test]
fn the_conductor_moves_someone_when_asked_and_neither_sound_nor_picture_is_lost() {
    for seed in [27, 5, 62] {
        moved_about_with_nothing_lost(seed);
    }
}

/// How long between two frames of a camera, and two packets of a talker, in these tests.
const TICK: Duration = Duration::from_millis(33);

fn moved_about_with_nothing_lost(seed: u64) {
    let mut m = gathered(6, seed);
    // Only the conductor can; and it moves one after another, round the meeting.
    assert_eq!(m.move_someone(3), None);
    let watching = [(1, 2), (2, 1), (3, 5), (5, 4), (4, 0), (0, 3)];
    for (watcher, of) in watching {
        assert!(m.watch(watcher, of, true));
    }
    m.run_for(SECOND);
    let mut cameras: Vec<Camera> = (0..6).map(Camera::of).collect();
    let mut moved = Vec::new();
    // What a move costs: while the old way and the new both carry, a khef is given
    // some of the sound and the pictures twice. How much is bounded by how long the
    // two overlap, which is how long the news that the new way carries takes to
    // reach the conductor and its plan to come back.
    let overlap = palaver_control::REPORT_MIN_GAP + Duration::from_millis(200);
    let ticks = |time: Duration| u64::try_from(time.as_millis() / TICK.as_millis()).unwrap() + 1;
    // A picture's way may turn a little later: a khef asked for a track it is still
    // being sent by the asker says not yet, and is asked again in a moment; so for
    // each khef along the way that turns about.
    let turned = overlap + VideoConfig::default().not_yet * 4;
    // Of sound: what two talkers say in that time, a packet each a tick.
    let most_sound = 2 * ticks(overlap);
    // Of pictures: the start of a group or two, for each of the two tracks a khef
    // may have turning at once. A frame here is a dozen bytes with what wraps it.
    let most_pictures = 4 * 12;
    let twice = |m: &Meeting| -> Vec<Twice> { (0..6).map(|node| m.twice(node)).collect() };
    let mut before = twice(&m);
    let mut groups_before = Vec::new();
    for tick in 0..450u64 {
        if tick == 29 {
            groups_before = cameras.iter().map(|camera| camera.group).collect();
        }
        // A move every three seconds.
        let since = tick % 90;
        if since == 30 {
            // While the wiring stood still, nothing came twice.
            assert_eq!(twice(&m), before, "seed {seed}, before the move at {tick}");
            let [who, from, to] = m.move_someone(0).unwrap();
            assert!(who != 0 && to != from);
            moved.push(who);
        }
        if since == 30 + ticks(overlap) {
            // The old link is let go.
            let plan = m.plan_of(0).unwrap();
            assert!(
                plan.audio_retiring.is_empty(),
                "seed {seed}: still retiring"
            );
        }
        if since == 30 + ticks(turned) {
            // The move is over, and what came twice is little.
            let after = twice(&m);
            for (node, (was, is)) in before.iter().zip(&after).enumerate() {
                let sound = is.audio_packets - was.audio_packets;
                let pictures = is.video_bytes - was.video_bytes;
                assert!(
                    sound <= most_sound,
                    "seed {seed}: {sound} packets twice at {node}"
                );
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
    assert_eq!(moved.len(), 5);
    assert_eq!(twice(&m), before, "seed {seed}, after the last move");
    // And no move cost a key frame.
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
            "{watcher} watching {of}: {} of {}",
            got.len(),
            filmed.len()
        );
    }
    for listener in 0..6 {
        for speaker in [1, 4] {
            if listener != speaker {
                let alias = m.microphone_alias(listener, speaker).unwrap();
                let heard = m.heard_by(listener).iter().filter(|(a, _)| *a == alias);
                assert_eq!(heard.count(), 450, "{listener} of {speaker}");
            }
        }
    }
    assert_eq!(m.stats().sessions_closed, 0);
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
