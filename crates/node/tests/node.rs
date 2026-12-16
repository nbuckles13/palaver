//! What a node does that needs no bytes to cross a link. Whole meetings of nodes, joined by
//! simulated links, are in `palaver-sim`.
#![expect(clippy::unwrap_used, reason = "a test may stop where it stands")]

use palaver_khef_core::{LinkWatchConfig, Role};
use palaver_moq_wire::Setup;
use palaver_node::{Config, Node, Output, Phase};
use palaver_proto::sign::fake::{FakeIdentity, FakeVerifier};
use palaver_proto::{
    MediaTrack, MeetingTag, ParticipantId, Redacted, Signer, Source, Timestamp, Verifier,
};
use std::time::Duration;

const fn at(ms: u64) -> Timestamp {
    Timestamp::from_millis(ms)
}

fn id_of(seed: u8) -> ParticipantId {
    FakeVerifier.participant_id(&FakeIdentity(seed).public_key())
}

fn node(seed: u8) -> Node<FakeIdentity, FakeVerifier> {
    let config = Config {
        meeting: MeetingTag::new(b"m-7f3a").unwrap(),
        name: Redacted::new(format!("node {seed}")),
        first_sequence: 1,
        setup: Setup::default(),
        link_watch: LinkWatchConfig::default(),
        tracks: vec![MediaTrack {
            audio: true,
            source: Source::Main,
            rendition: b"opus".to_vec(),
            shape: None,
        }],
        addresses: vec![],
    };
    Node::new(config, FakeIdentity(seed), FakeVerifier)
}

fn outputs(node: &mut Node<FakeIdentity, FakeVerifier>) -> Vec<Output> {
    core::iter::from_fn(|| node.poll_output()).collect()
}

fn dial(seed: u8) -> Output {
    Output::Dial { peer: id_of(seed) }
}

#[test]
fn the_creator_is_conductor_with_a_plan_of_one_and_an_alias_for_its_microphone() {
    let mut n = node(1);
    assert_eq!(n.next_wake(at(0)), None, "nothing to do before it starts");
    n.create_meeting(at(0));
    assert!(n.is_conductor());
    let plan = n.plan().unwrap();
    assert_eq!(plan.roster.len(), 1);
    assert_eq!(plan.roster[0].tracks.len(), 1);
    assert_eq!(outputs(&mut n), [], "nobody to send anything to");
    // It can speak, to nobody.
    let mut datagram = vec![];
    let out = n
        .local_audio(0, 60, &[1; 80], &mut datagram, at(0))
        .unwrap();
    assert!(out.forward_to.is_empty() && !out.for_client);
    assert!(n.next_wake(at(0)).is_some());
}

#[test]
fn a_joiner_says_nothing_and_cannot_speak_until_it_is_connected() {
    let mut n = node(2);
    n.join(vec![id_of(1)], at(0));
    assert_eq!(outputs(&mut n), [dial(1)]);
    n.poll(at(5000));
    assert_eq!(outputs(&mut n), []);
    assert_eq!(n.plan(), None);
    let mut datagram = vec![];
    assert_eq!(n.local_audio(0, 60, &[1; 80], &mut datagram, at(0)), None);
    assert!(datagram.is_empty());
    assert_eq!(n.next_wake(at(5000)), None);
}

#[test]
fn a_joiner_dials_its_entry_points_together_sixteen_at_a_time() {
    let mut n = node(5);
    n.join(vec![id_of(1), id_of(2), id_of(3)], at(0));
    assert_eq!(outputs(&mut n), [dial(1), dial(2), dial(3)], "at once");
    for (peer, ms) in [(1, 500), (2, 1000), (3, 1500)] {
        n.dial_failed(&id_of(peer), at(ms));
        assert_eq!(outputs(&mut n), [], "nowhere left to try");
    }
    // With more than sixteen, the next is dialled as one gives up.
    let mut n = node(5);
    n.join((10..30).map(id_of).collect(), at(0));
    let first: Vec<Output> = (10..26).map(dial).collect();
    assert_eq!(outputs(&mut n), first);
    n.dial_failed(&id_of(12), at(500));
    assert_eq!(outputs(&mut n), [dial(26)]);
    // A failure it did not ask about changes nothing.
    n.dial_failed(&id_of(9), at(1600));
    assert_eq!(outputs(&mut n), []);
}

#[test]
fn once_connected_a_joiner_opens_a_session_and_stops_dialling() {
    let mut n = node(5);
    n.join(vec![id_of(1), id_of(2)], at(0));
    outputs(&mut n);
    n.link_up(
        id_of(1),
        Role::Client,
        Duration::from_millis(4),
        None,
        at(30),
    );
    let out = outputs(&mut n);
    assert!(
        out.iter()
            .all(|o| matches!(o, Output::Stream { peer, .. } if *peer == id_of(1))),
        "{out:?}"
    );
    assert!(!out.is_empty());
    assert_eq!(n.links().collect::<Vec<_>>(), [&id_of(1)]);
    // The same link again, or a link to itself, is ignored.
    n.link_up(id_of(1), Role::Client, Duration::ZERO, None, at(31));
    n.link_up(id_of(5), Role::Client, Duration::ZERO, None, at(31));
    assert_eq!(n.links().count(), 1);
}

#[test]
fn a_joiner_whose_only_link_goes_silent_hangs_up() {
    let mut n = node(5);
    n.join(vec![id_of(1)], at(0));
    n.link_up(
        id_of(1),
        Role::Client,
        Duration::from_millis(4),
        None,
        at(0),
    );
    outputs(&mut n);
    // Nothing is ever heard from node 1.
    let mut seen = vec![];
    for ms in (50..=800).step_by(50) {
        n.poll(at(ms));
        seen.extend(outputs(&mut n));
    }
    let fillers = seen
        .iter()
        .filter(|o| matches!(o, Output::Datagram { .. }))
        .count();
    assert_eq!(fillers, 3, "at 200, 400 and 600 ms");
    let rest: Vec<&Output> = seen
        .iter()
        .filter(|o| !matches!(o, Output::Datagram { .. }))
        .collect();
    assert_eq!(rest, [&Output::Hangup { peer: id_of(1) }]);
    assert_eq!(n.links().count(), 0);
}

// --- Where a node stands with its meeting ---

type TestNode = Node<FakeIdentity, FakeVerifier>;

/// A node joining through node 1.
fn joining() -> TestNode {
    let mut n = node(5);
    n.join(vec![id_of(1)], at(0));
    assert_eq!(outputs(&mut n), [dial(1)]);
    n
}

/// A node in a meeting, with a link to node 1.
fn inside() -> TestNode {
    let mut n = joining();
    let rtt = Duration::from_millis(4);
    n.link_up(id_of(1), Role::Client, rtt, None, at(10));
    outputs(&mut n);
    n
}

/// A node that is leaving, its link to node 1 still up.
fn leaving() -> TestNode {
    let mut n = inside();
    n.leave(at(20));
    outputs(&mut n);
    assert_eq!(n.phase(), Phase::Leaving);
    n
}

/// A node that has left.
fn gone() -> TestNode {
    let mut n = leaving();
    n.poll(at(1100));
    let hung_up = Output::Hangup { peer: id_of(1) };
    assert!(
        outputs(&mut n).contains(&hung_up),
        "it closes its own links"
    );
    assert_eq!((n.phase(), n.links().count()), (Phase::Left, 0));
    n
}

fn dials(outputs: &[Output]) -> Vec<&Output> {
    let dials = outputs.iter();
    dials.filter(|o| matches!(o, Output::Dial { .. })).collect()
}

#[test]
fn a_node_goes_through_its_phases_one_way() {
    let mut n = node(5);
    assert_eq!(n.phase(), Phase::Idle);
    n.create_meeting(at(0));
    assert_eq!(n.phase(), Phase::In, "whoever creates is in");

    assert_eq!(joining().phase(), Phase::Joining);
    assert_eq!(inside().phase(), Phase::In, "with its first link");
    gone();

    // Whoever was never in has nobody to stay for.
    for mut never_in in [node(5), joining()] {
        never_in.leave(at(5));
        assert_eq!(never_in.phase(), Phase::Left);
        assert_eq!(outputs(&mut never_in), []);
    }
    // And nothing brings a node back from leaving, or from having left.
    for (mut n, phase) in [(leaving(), Phase::Leaving), (gone(), Phase::Left)] {
        n.create_meeting(at(30));
        n.join(vec![id_of(2)], at(30));
        n.leave(at(30));
        assert_eq!(n.phase(), phase);
        assert_eq!(dials(&outputs(&mut n)), Vec::<&Output>::new());
    }
    // Nor does a node that joins create, or one that is in.
    for mut n in [joining(), inside()] {
        n.create_meeting(at(30));
        assert!(!n.is_conductor());
    }
}

#[test]
fn only_a_node_on_its_way_in_or_in_ever_dials() {
    // Everything that makes a node that may dial do so.
    let provoke = |n: &mut TestNode| {
        let rtt = Duration::from_millis(4);
        n.join(vec![id_of(2)], at(35));
        n.dial_failed(&id_of(1), at(40));
        n.dial_failed(&id_of(2), at(40));
        n.link_up(id_of(3), Role::Server, rtt, None, at(50));
        n.link_down(&id_of(3), at(60));
        n.link_down(&id_of(1), at(70));
        for ms in (100..=5000).step_by(100) {
            n.poll(at(ms));
        }
    };
    for (mut n, phase) in [(leaving(), Phase::Leaving), (gone(), Phase::Left)] {
        provoke(&mut n);
        let out = outputs(&mut n);
        assert_eq!(dials(&out), Vec::<&Output>::new(), "{phase:?}");
    }
    // The same makes a node that is in dial: it has lost its links, and knows a way.
    let mut n = inside();
    provoke(&mut n);
    assert_eq!(dials(&outputs(&mut n)), [&dial(2)]);
}

#[test]
fn a_node_that_is_leaving_has_left_as_soon_as_its_last_link_goes() {
    let mut n = leaving();
    n.link_down(&id_of(1), at(30));
    assert_eq!(n.phase(), Phase::Left);
    assert_eq!(outputs(&mut n), []);
}

#[test]
fn a_node_that_is_leaving_takes_a_link_and_offers_and_watches_nothing() {
    let mut n = leaving();
    let rtt = Duration::from_millis(4);
    n.link_up(id_of(3), Role::Server, rtt, None, at(30));
    assert_eq!(n.links().count(), 2, "whoever dialled still counts on it");
    n.watch(16_384, at(30));
    let mut datagram = Vec::new();
    assert!(
        n.local_audio(0, 100, &[0; 80], &mut datagram, at(30))
            .is_none()
    );
    assert_eq!(n.hand_over(at(30)), None);
}

#[test]
fn a_node_that_has_left_hangs_up_whoever_reaches_it_and_does_nothing_more() {
    let mut n = gone();
    let rtt = Duration::from_millis(4);
    n.link_up(id_of(3), Role::Server, rtt, None, at(2000));
    assert_eq!(outputs(&mut n), [Output::Hangup { peer: id_of(3) }]);
    assert_eq!(n.links().count(), 0);
    assert!(n.on_datagram(&id_of(1), &[0; 8], at(2000)).is_none());
    n.poll(at(9000));
    assert_eq!(outputs(&mut n), []);
    assert_eq!(n.next_wake(at(9000)), None);
}
