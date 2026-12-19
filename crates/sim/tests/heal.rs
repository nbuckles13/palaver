//! A meeting that came apart comes together again: its pieces find each other, and
//! one conductor has them all.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test may stop where it stands"
)]

use palaver_sim::meeting::Meeting;
use std::fmt::Write as _;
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

/// Nothing passes between any of `piece` and anyone else, or does again.
fn part(m: &mut Meeting, piece: &[u32], apart: bool) {
    for inside in piece {
        for outside in m.live() {
            if !piece.contains(&outside) {
                if apart {
                    m.cut(*inside, outside);
                } else {
                    m.mend(*inside, outside);
                }
            }
        }
    }
}

#[test]
fn two_halves_cut_apart_are_two_meetings_and_one_again_when_they_can_be() {
    for seed in [41, 42, 43] {
        let mut m = gathered(8, seed);
        part(&mut m, &[0, 1, 2, 3], true);
        m.run_for(6 * SECOND);
        // Each half has its own conductor and a roster of four.
        let (one, other) = (m.conductor_of(0).unwrap(), m.conductor_of(4).unwrap());
        assert_ne!(one, other, "seed {seed}");
        assert_eq!(m.plan_of(0).unwrap().roster.len(), 4, "seed {seed}");
        assert_eq!(m.plan_of(4).unwrap().roster.len(), 4, "seed {seed}");
        // And those who conduct are looking for the other half.
        assert_eq!(m.sought_by(one).len(), 4, "seed {seed}");
        part(&mut m, &[0, 1, 2, 3], false);
        let took = settle(&mut m, 20 * SECOND);
        assert_eq!(m.settled().unwrap().roster.len(), 8, "seed {seed}");
        assert!(m.sought_by(one).is_empty(), "seed {seed}");
        println!("seed {seed}: one meeting again after {took:?}");
        // And it stays one.
        let stamp = m.settled().unwrap().stamp;
        m.run_for(10 * SECOND);
        assert_eq!(m.settled().unwrap().stamp.term, stamp.term, "seed {seed}");
    }
}

#[test]
fn those_cut_off_together_with_no_link_between_them_find_each_other_at_once() {
    for seed in [61, 62, 63] {
        let mut m = gathered(16, seed);
        // A dial nobody answers is long in giving up, as on a real network.
        m.dial_timeout = 10 * SECOND;
        // Four of whom no two hold a link to each other are cut off together: each
        // is alone, and none of them conducts or is looked for by one who does.
        let mut piece: Vec<u32> = Vec::new();
        for node in 1..16 {
            let links = m.links_of(node);
            if piece.len() < 4 && piece.iter().all(|other| !links.contains(other)) {
                piece.push(node);
            }
        }
        assert_eq!(piece.len(), 4, "seed {seed}");
        part(&mut m, &piece, true);
        // Each dials those it knew of, most of whom cannot answer. One at a time, it
        // would be at its first or second by now.
        m.run_for(4 * SECOND);
        for node in &piece {
            let mut roster = m.roster_of(*node);
            roster.sort_unstable();
            assert_eq!(roster, piece, "seed {seed}, {node}: {}", described(&m));
        }
    }
}

#[test]
fn one_left_holding_a_plan_that_lists_nobody_still_here_conducts_whoever_joins() {
    let mut m = gathered(3, 71);
    // 1 is cut off, and dropped. It finds 2 again, and is cut off once more just as
    // the plan that left it out has reached it, before the one that takes it back.
    part(&mut m, &[1], true);
    m.run_for(3 * SECOND);
    m.mend(1, 2);
    let mut left_out = false;
    for _ in 0..12_000 {
        m.run_for(Duration::from_millis(5));
        if !m.links_of(1).is_empty() && !m.roster_of(1).contains(&1) {
            left_out = true;
            break;
        }
    }
    assert!(left_out, "{}", described(&m));
    // Everyone that plan lists goes for good; someone new joins through 1.
    m.crash(0);
    m.crash(2);
    assert!(m.join(3, 1));
    settle(&mut m, 12 * SECOND);
    assert_eq!(m.settled().unwrap().roster.len(), 2);
}

#[test]
fn one_cut_off_alone_goes_on_trying_and_is_back_when_it_can_be() {
    let mut m = gathered(6, 51);
    part(&mut m, &[4], true);
    // Long enough for it to have tried everyone of the plan it holds, and again.
    m.run_for(10 * SECOND);
    assert_eq!(m.plan_of(0).unwrap().roster.len(), 5);
    assert_eq!(m.links_of(4), []);
    part(&mut m, &[4], false);
    settle(&mut m, 35 * SECOND);
    assert_eq!(m.settled().unwrap().roster.len(), 6);
}

#[test]
fn a_conductor_cut_off_alone_follows_whoever_took_over_when_it_is_back() {
    let mut m = gathered(6, 52);
    assert_eq!(m.conductor_of(3), Some(0));
    part(&mut m, &[0], true);
    m.run_for(6 * SECOND);
    let took_over = m.conductor_of(3).unwrap();
    assert_ne!(took_over, 0);
    part(&mut m, &[0], false);
    settle(&mut m, 35 * SECOND);
    assert_eq!(m.settled().unwrap().roster.len(), 6);
    // The five outnumber the one: it is theirs that conducts.
    assert_eq!(m.conductor_of(0), Some(took_over));
}

#[test]
fn three_pieces_become_one_meeting() {
    for seed in [53, 54] {
        let mut m = gathered(9, seed);
        part(&mut m, &[0, 1, 2], true);
        part(&mut m, &[3, 4, 5], true);
        m.run_for(6 * SECOND);
        let conductors = [0, 3, 6].map(|node| m.conductor_of(node).unwrap());
        assert!(conductors[0] != conductors[1] && conductors[1] != conductors[2]);
        part(&mut m, &[0, 1, 2], false);
        part(&mut m, &[3, 4, 5], false);
        settle(&mut m, 30 * SECOND);
        assert_eq!(m.settled().unwrap().roster.len(), 9, "seed {seed}");
    }
}

#[test]
fn with_the_conductor_and_both_successors_gone_at_once_the_rest_are_one_meeting() {
    // In a meeting of nine or more this could leave the rest in two pieces with no
    // link between them, each with its conductor, for good.
    for seed in 0..20 {
        let mut m = gathered(9, seed);
        let plan = m.plan_of(0).unwrap().clone();
        m.crash(0);
        for successor in &plan.successors {
            m.crash(m.node_of(successor).unwrap());
        }
        settle(&mut m, 30 * SECOND);
        assert_eq!(m.settled().unwrap().roster.len(), 6, "seed {seed}");
    }
}

#[test]
fn two_halves_that_only_two_of_the_rank_and_file_can_cross_between_are_joined_by_them() {
    let mut m = gathered(8, 55);
    part(&mut m, &[0, 1, 2, 3], true);
    m.run_for(3 * SECOND);
    // In each half, one that neither conducts nor would next.
    let ordinary = |m: &Meeting, half: [u32; 4]| {
        let plan = m.plan_of(half[0]).unwrap();
        let leads: Vec<u32> = std::iter::once(&plan.conductor)
            .chain(&plan.successors)
            .map(|id| m.node_of(id).unwrap())
            .collect();
        half.into_iter().find(|node| !leads.contains(node)).unwrap()
    };
    let (one, other) = (ordinary(&m, [0, 1, 2, 3]), ordinary(&m, [4, 5, 6, 7]));
    // Those two can connect, and no other pair across.
    m.mend(one, other);
    settle(&mut m, 40 * SECOND);
    assert_eq!(m.settled().unwrap().roster.len(), 8);
    assert!(m.links_of(one).contains(&other));
}

#[test]
fn someone_gone_for_good_is_looked_for_two_minutes_and_no_plan_changes_for_it() {
    let mut m = gathered(5, 56);
    m.crash(3);
    settle(&mut m, 5 * SECOND);
    let stamp = m.settled().unwrap().stamp;
    let conductor = m.conductor_of(0).unwrap();
    assert_eq!(m.sought_by(conductor), [3]);
    m.run_for(60 * SECOND);
    let dialled = m.stats().dials_failed;
    // The conductor and its two successors, less and less often; the fourth once.
    assert!((10..=30).contains(&dialled), "{dialled} dials");
    assert_eq!(m.sought_by(conductor), [3]);
    m.run_for(65 * SECOND);
    for node in m.live() {
        assert_eq!(m.sought_by(node), [], "node {node}");
    }
    let dialled = m.stats().dials_failed;
    m.run_for(60 * SECOND);
    assert_eq!(m.stats().dials_failed, dialled, "nobody dials it any more");
    assert_eq!(m.settled().unwrap().stamp, stamp);
}

#[test]
fn both_halves_take_someone_in_while_apart_and_everyone_hears_them_after() {
    let mut m = gathered(6, 57);
    part(&mut m, &[0, 1, 2], true);
    m.run_for(3 * SECOND);
    assert!(m.join(6, 0));
    assert!(m.join(7, 5));
    m.run_for(4 * SECOND);
    assert_eq!(m.plan_of(6).unwrap().roster.len(), 4);
    assert_eq!(m.plan_of(7).unwrap().roster.len(), 4);
    part(&mut m, &[0, 1, 2], false);
    settle(&mut m, 30 * SECOND);
    assert_eq!(m.settled().unwrap().roster.len(), 8);
    m.run_for(Duration::from_millis(500));
    for speaker in [6, 7, 1] {
        for frame in 0..10 {
            assert!(m.speak(speaker, frame, 100));
            m.run_for(Duration::from_millis(20));
        }
        m.run_for(Duration::from_millis(300));
        for listener in m.live() {
            if listener != speaker {
                let alias = m.microphone_alias(listener, speaker).unwrap();
                let heard = m.heard_by(listener).iter();
                let heard = heard.filter(|(a, _)| *a == alias).count();
                assert_eq!(heard, 10, "{listener} of {speaker}");
            }
        }
    }
    assert_eq!(m.stats().sessions_closed, 0, "{:?}", m.closed());
}

#[test]
fn while_two_halves_join_nobody_loses_a_frame_of_anyone_in_their_own_half() {
    for seed in [61, 62, 63, 64, 65] {
        let mut m = gathered(8, seed);
        let halves = [[0, 1, 2, 3], [4, 5, 6, 7]];
        part(&mut m, &halves[0], true);
        m.run_for(6 * SECOND);
        // Someone in each half talks, from before the halves can connect again until
        // long after they are one meeting.
        let speakers = [1, 5];
        part(&mut m, &halves[0], false);
        for frame in 0..750 {
            for speaker in speakers {
                assert!(m.speak(speaker, frame, 100), "seed {seed}");
            }
            m.run_for(Duration::from_millis(20));
        }
        m.run_for(Duration::from_millis(300));
        assert_eq!(m.settled().unwrap().roster.len(), 8, "seed {seed}");
        let heard = |m: &Meeting, listener: u32, speaker: u32| {
            let alias = m.microphone_alias(listener, speaker).unwrap();
            let frames = m.heard_by(listener).iter();
            frames.filter(|(a, _)| *a == alias).count()
        };
        for (half, speaker) in halves.iter().zip(speakers) {
            for listener in half.iter().filter(|node| **node != speaker) {
                let got = heard(&m, *listener, speaker);
                assert_eq!(got, 750, "seed {seed}: {listener} of {speaker}");
            }
        }
        // And by the end each half hears the other.
        assert!(heard(&m, 0, 5) > 300, "seed {seed}");
        assert!(heard(&m, 7, 1) > 300, "seed {seed}");
        assert_eq!(m.stats().sessions_closed, 0, "{:?}", m.closed());
    }
}

#[test]
fn two_who_only_ever_heard_of_each_other_through_someone_now_gone_do_not_meet() {
    // The limit of all this. 1 was cut off before 2 came in through 0, and 0 is gone:
    // each of the two left has heard of 0 and never of the other. No rule can bring
    // them together; someone has to be invited again.
    let mut m = gathered(2, 58);
    part(&mut m, &[1], true);
    m.run_for(2 * SECOND);
    assert!(m.join(2, 0));
    m.run_for(2 * SECOND);
    assert_eq!(m.roster_of(2), [2, 0]);
    m.crash(0);
    m.mend(0, 1);
    m.run_for(60 * SECOND);
    assert_eq!(m.links_of(1), []);
    assert_eq!(m.links_of(2), []);
    assert!(!m.roster_of(1).contains(&2) && !m.roster_of(2).contains(&1));
}

/// What every node holds, for whoever has to find out why a run went wrong.
fn described(m: &Meeting) -> String {
    let mut out = String::new();
    for node in m.live() {
        let plan = m.plan_of(node);
        let stamp = plan.map(|plan| (plan.stamp.term, plan.stamp.generation));
        let roster = m.roster_of(node);
        let _ = writeln!(
            out,
            "  node {node}: follows {:?} at {stamp:?}, roster {roster:?}, links {:?}, seeks {:?}",
            m.conductor_of(node),
            m.links_of(node),
            m.sought_by(node),
        );
    }
    out
}

/// Numbers that follow from a seed and nothing else.
struct Dice(u64);

impl Dice {
    const fn roll(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.roll() % n.max(1)
    }

    fn pick(&mut self, of: &[u32]) -> Option<u32> {
        let at = usize::try_from(self.below(of.len() as u64)).unwrap();
        of.get(at).copied()
    }
}

/// A meeting that things happen to at random, and all that happened.
struct Run {
    seed: u64,
    m: Meeting,
    dice: Dice,
    log: Vec<String>,
    apart: Vec<(u32, u32)>,
    joined: u32,
    /// Who watches whose camera, as each was last told to.
    watching: std::collections::BTreeSet<(u32, u32)>,
    /// The plan each node was last seen to hold, where they are said.
    held: std::collections::BTreeMap<u32, (u32, u32)>,
    /// How often each node was last seen to have asked afresh, where that is said.
    afresh: std::collections::BTreeMap<u32, (u64, u64, u64)>,
}

impl Run {
    fn new(seed: u64) -> Self {
        let mut dice = Dice(seed);
        let nodes = 3 + u32::try_from(dice.below(8)).unwrap();
        let m = gathered(nodes, seed);
        let mut run = Self {
            seed,
            m,
            dice,
            log: Vec::new(),
            apart: Vec::new(),
            joined: nodes,
            watching: std::collections::BTreeSet::new(),
            held: std::collections::BTreeMap::new(),
            afresh: std::collections::BTreeMap::new(),
        };
        run.note(&format!("{nodes} gathered"));
        run
    }

    fn note(&mut self, what: &str) {
        let line = format!("{:>7} ms  {what}", self.m.now().as_micros() / 1000);
        if std::env::var_os(ONE_SEED).is_some() {
            println!("{line}");
        }
        self.log.push(line);
    }

    fn cut(&mut self, a: u32, b: u32) {
        self.m.cut(a, b);
        self.apart.push((a, b));
    }

    /// Time passes. Where one seed was asked for, every plan anyone takes is said as
    /// it is taken: who conducts it, who is in it and how they are joined.
    fn pass(&mut self, span: Duration) {
        if std::env::var_os(ONE_SEED).is_none() {
            return self.m.run_for(span);
        }
        let until = self.m.now().saturating_add(span);
        while self.m.now() < until {
            let left = until.saturating_since(self.m.now());
            self.m.run_for(left.min(Duration::from_millis(10)));
            for node in self.m.live() {
                let afresh = self.m.asked_afresh(node);
                if self
                    .afresh
                    .insert(node, afresh)
                    .is_some_and(|was| was != afresh)
                {
                    self.note(&format!(
                        "{node} asks afresh (control, audio, video): {afresh:?}"
                    ));
                }
                let Some(plan) = self.m.plan_of(node) else {
                    continue;
                };
                let stamp = (plan.stamp.term, plan.stamp.generation);
                if self.held.insert(node, stamp) == Some(stamp) {
                    continue;
                }
                let pairs = |edges: &[palaver_proto::Edge]| -> Vec<(u32, u32)> {
                    let ends = edges.iter().filter_map(|edge| {
                        Some((self.m.node_of(&edge.0)?, self.m.node_of(&edge.1)?))
                    });
                    ends.collect()
                };
                let line = format!(
                    "    {node} takes plan {stamp:?} of {:?}: roster {:?}, links {:?}, sound on {:?}, \
                     leaving {:?}; it holds links {:?}",
                    self.m.conductor_of(node),
                    self.m.roster_of(node),
                    pairs(&plan.peerings),
                    pairs(&plan.audio_overlay),
                    pairs(&plan.audio_retiring),
                    self.m.links_of(node),
                );
                self.note(&line);
            }
        }
    }

    /// Now and then someone begins to watch someone's camera, or stops.
    fn look(&mut self) {
        let live = self.m.live();
        match self.dice.below(6) {
            0 | 1 => {
                let (Some(watcher), Some(of)) = (self.dice.pick(&live), self.dice.pick(&live))
                else {
                    return;
                };
                if watcher != of && self.m.watch(watcher, of, true) {
                    self.note(&format!("{watcher} begins to watch {of}"));
                    self.watching.insert((watcher, of));
                }
            }
            2 => {
                let pairs: Vec<(u32, u32)> = self.watching.iter().copied().collect();
                if !pairs.is_empty() {
                    let at = usize::try_from(self.dice.below(pairs.len() as u64)).unwrap();
                    let (watcher, of) = pairs[at];
                    self.watching.remove(&(watcher, of));
                    if self.m.watch(watcher, of, false) {
                        self.note(&format!("{watcher} stops watching {of}"));
                    }
                }
            }
            _ => {}
        }
    }

    /// One thing happens, whichever the dice say.
    fn happen(&mut self) {
        let live = self.m.live();
        let someone = self.dice.pick(&live).unwrap();
        // Those who are not on their way out: nobody goes who would leave fewer
        // than two of them.
        let staying = live.iter().filter(|node| !self.m.leaving(**node)).count();
        match self.dice.below(9) {
            0 => {
                if let Some(peer) = self.dice.pick(&self.m.links_of(someone)) {
                    self.note(&format!("the link between {someone} and {peer} is cut"));
                    self.cut(someone, peer);
                }
            }
            1 | 2 => {
                let size = 1 + self.dice.below(live.len() as u64 - 1);
                let mut piece = Vec::new();
                while (piece.len() as u64) < size {
                    let next = self.dice.pick(&live).unwrap();
                    if !piece.contains(&next) {
                        piece.push(next);
                    }
                }
                piece.sort_unstable();
                self.note(&format!("{piece:?} are cut off from the rest"));
                for inside in &piece {
                    for outside in live.iter().filter(|node| !piece.contains(node)) {
                        self.cut(*inside, *outside);
                    }
                }
            }
            3 => {
                if staying > 2 {
                    self.note(&format!("{someone} crashes"));
                    self.m.crash(someone);
                }
            }
            4 => {
                let node = self.joined;
                self.joined += 1;
                self.note(&format!("{node} joins through {someone}"));
                assert!(self.m.join(node, someone));
            }
            5 => {
                if let Some(conductor) = self.m.conductor_of(someone) {
                    let heir = self.m.hand_over(conductor);
                    self.note(&format!("{conductor} hands over: to {heir:?}"));
                }
            }
            7 => {
                if staying > 2 && !self.m.leaving(someone) {
                    self.note(&format!("{someone} leaves"));
                    self.m.leave(someone);
                }
            }
            6 => {
                if let Some(conductor) = self.m.conductor_of(someone) {
                    let moved = self.m.rewire(conductor);
                    self.note(&format!("{conductor} rewires a link: {moved:?}"));
                }
            }
            _ => {
                if !self.apart.is_empty() {
                    let at = usize::try_from(self.dice.below(self.apart.len() as u64)).unwrap();
                    let (a, b) = self.apart.swap_remove(at);
                    self.note(&format!("{a} and {b} can connect again"));
                    self.m.mend(a, b);
                }
            }
        }
    }

    /// Everything that went wrong, with all that is needed to see it again.
    fn fail(&self, why: &str) -> ! {
        panic!(
            "seed {}: {why}\n\nwhat happened:\n{}\n\nwhere it ended, at {} ms:\n{}\n\
             sessions closed for a protocol error: {:?}\n\n\
             to see it again: {ONE_SEED}={} cargo nextest run -p palaver-sim --test heal \
             a_seed_asked_for --no-capture",
            self.seed,
            self.log.join("\n"),
            self.m.now().as_micros() / 1000,
            described(&self.m),
            self.m.closed(),
            self.seed,
        );
    }

    /// Things happen for a while; then everyone can connect again, and the meeting
    /// must become one, carry a voice to everyone, and stay as it is.
    fn through(mut self) {
        let events = 3 + self.dice.below(8);
        for _ in 0..events {
            let wait = 200 + self.dice.below(2800);
            self.pass(Duration::from_millis(wait));
            self.look();
            self.happen();
        }
        let wait = self.dice.below(5000);
        self.pass(Duration::from_millis(wait));
        self.note("everyone can connect again");
        for (a, b) in std::mem::take(&mut self.apart) {
            self.m.mend(a, b);
        }
        // Whoever is on their way out goes first: someone who knew the rest only
        // through them knows nobody then.
        while self.m.live().iter().any(|node| self.m.leaving(*node)) {
            self.pass(Duration::from_millis(50));
        }
        self.those_nobody_knows_join_again();
        let mended = self.m.now();
        while let Err(why) = self.one_meeting() {
            if self.m.now().saturating_since(mended) >= HEALED_WITHIN {
                self.fail(&format!("not one meeting {HEALED_WITHIN:?} on: {why}"));
            }
            self.pass(Duration::from_millis(50));
        }
        let took = self.m.now().saturating_since(mended);
        self.note(&format!("one meeting again, {took:?} on"));
        self.a_voice_reaches_everyone();
        self.pictures_reach_whoever_watches();
        let stamp = self.settled_soon().unwrap().stamp;
        self.pass(10 * SECOND);
        match self.settled_soon().map(|plan| plan.stamp) {
            Ok(now) if now.term == stamp.term => {}
            Ok(now) => self.fail(&format!("the term went from {stamp:?} to {now:?}")),
            Err(why) => self.fail(&format!("it did not stay one meeting: {why}")),
        }
        // Asking afresh is a net: with every message delivered, nothing falls into it
        // but by a fault. (Pictures do here: these cameras make nothing unless told.)
        let asked: Vec<(u32, (u64, u64, u64))> = (self.m.live().into_iter())
            .map(|node| (node, self.m.asked_afresh(node)))
            .filter(|(_, (control, audio, _))| (*control, *audio) != (0, 0))
            .collect();
        if !asked.is_empty() {
            self.fail(&format!(
                "asked afresh, by node (control, audio, video): {asked:?}"
            ));
        }
        if !self.m.faults().is_empty() {
            let faults = self.m.faults().join("; ");
            self.fail(&format!("asked for out of its phase: {faults}"));
        }
        if self.m.stats().sessions_closed != 0 {
            let closed = self.m.closed().join("; ");
            self.fail(&format!(
                "a session was closed for a protocol error: {closed}"
            ));
        }
    }

    /// Whether the meeting has settled, with nobody still on their way out of it.
    /// The plan the meeting is settled on, now or within a few seconds: a meeting that
    /// is one goes on being rewired a link at a time, and between a plan and the links
    /// it asks for there is a moment.
    fn settled_soon(&mut self) -> Result<palaver_proto::Plan, String> {
        for _ in 0..100 {
            if let Ok(plan) = self.m.settled() {
                return Ok(plan.clone());
            }
            self.pass(Duration::from_millis(50));
        }
        self.m.settled().cloned()
    }

    fn one_meeting(&self) -> Result<(), String> {
        let live = self.m.live();
        if let Some(node) = live.into_iter().find(|node| self.m.leaving(*node)) {
            return Err(format!("{node} is still leaving"));
        }
        self.m.settled().map(|_| ())
    }

    /// Whoever is left knowing nobody else that is left, and known to none of them,
    /// cannot be found and cannot find: the others were only ever heard of through
    /// someone now gone. No rule could bring such a one back. The person at that
    /// machine sees a meeting of one, asks for an invitation and comes in again, as
    /// someone new: here, it goes and another joins through one of the rest.
    fn those_nobody_knows_join_again(&mut self) {
        let live = self.m.live();
        let knows =
            |a: u32, b: u32| self.m.roster_of(a).contains(&b) || self.m.sought_by(a).contains(&b);
        // The pieces of those who know of each other, one way or the other.
        let mut piece_of: Vec<usize> = (0..live.len()).collect();
        loop {
            let mut changed = false;
            for (i, a) in live.iter().enumerate() {
                for (j, b) in live.iter().enumerate() {
                    let either = knows(*a, *b) || knows(*b, *a);
                    if either && piece_of[i] != piece_of[j] {
                        let low = piece_of[i].min(piece_of[j]);
                        (piece_of[i], piece_of[j]) = (low, low);
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        // The largest stays (the first of them, among equals).
        let size = |piece: usize| piece_of.iter().filter(|of| **of == piece).count();
        let stays = (0..live.len()).max_by_key(|piece| (size(*piece), live.len() - piece));
        let Some(stays) = stays else {
            return;
        };
        let entry = live[stays];
        for (node, piece) in live.iter().zip(&piece_of) {
            if *piece != stays {
                let again = self.joined;
                self.joined += 1;
                self.note(&format!(
                    "{node} knows none of the rest, nor they it: it comes in again as \
                     {again}, through {entry}"
                ));
                self.m.crash(*node);
                assert!(self.m.join(again, entry));
            }
        }
    }

    /// Whoever was watching a camera, and is still here with whoever's it is, is shown
    /// what the camera makes now: the watching went on through all that happened.
    fn pictures_reach_whoever_watches(&mut self) {
        let live = self.m.live();
        let here = |(watcher, of): &(u32, u32)| live.contains(watcher) && live.contains(of);
        let watching = self.watching.clone().into_iter().filter(here);
        for (number, (watcher, of)) in watching.enumerate() {
            // The camera is told somebody watches: by itself, in the time a khef
            // gives a neighbour before it asks afresh.
            let start = self.m.now();
            while !self.m.filming(of) {
                if self.m.now().saturating_since(start) >= WATCHED_WITHIN {
                    self.fail(&format!(
                        "{watcher} watches {of}, whose camera is not told so"
                    ));
                }
                self.m.run_for(Duration::from_millis(50));
            }
            let picture = format!("a picture of {of} for {watcher}");
            // A camera begins a group whenever it is asked for a key frame: here,
            // one after another until one is seen.
            let start = self.m.now();
            for turn in 0_u64..1000 {
                let group = 1_000_000 + 1000 * number as u64 + turn;
                if !self.m.film(of, group, &[picture.as_bytes()], true) {
                    self.fail(&format!("{of} has no camera in the plan"));
                }
                self.m.run_for(Duration::from_millis(200));
                let alias = self.m.camera_alias(watcher, of);
                let shown = self.m.seen_by(watcher).iter().any(|(a, g, bytes)| {
                    Some(*a) == alias && *g == group && bytes == picture.as_bytes()
                });
                if shown {
                    break;
                }
                if self.m.now().saturating_since(start) >= WATCHED_WITHIN {
                    self.fail(&format!("{watcher} watches {of} and is shown nothing"));
                }
            }
        }
    }

    fn a_voice_reaches_everyone(&mut self) {
        // The links are as the plan has them; a moment more, and sound is asked for
        // and offered along each.
        self.m.run_for(Duration::from_millis(500));
        let live = self.m.live();
        let speaker = live[0];
        let heard = |m: &Meeting, listener: u32| {
            let alias = m.microphone_alias(listener, speaker);
            let frames = m.heard_by(listener).iter();
            frames.filter(|(a, _)| Some(*a) == alias).count()
        };
        let before: Vec<usize> = live.iter().map(|node| heard(&self.m, *node)).collect();
        for frame in 0..20 {
            if !self.m.speak(speaker, 1_000_000 + frame, 100) {
                self.fail(&format!("{speaker} has no microphone in the plan"));
            }
            self.m.run_for(Duration::from_millis(20));
        }
        self.m.run_for(Duration::from_millis(300));
        for (listener, before) in live.iter().zip(before).skip(1) {
            let got = heard(&self.m, *listener) - before;
            if got != 20 {
                self.fail(&format!("{listener} heard {got} of 20 frames of {speaker}"));
            }
        }
    }
}

/// How long after everyone can connect again a meeting may take to be one: the
/// longest wait between two dials for someone looked for, and the claim after it.
const HEALED_WITHIN: Duration = Duration::from_secs(45);

/// How long a camera may take to be told it is watched, and a picture to be shown to
/// whoever watches: the longest a khef gives a neighbour before it asks afresh, twice.
const WATCHED_WITHIN: Duration = Duration::from_secs(8);

/// The name of the variable that asks for one seed, or `from..to` for many.
const ONE_SEED: &str = "PALAVER_HEAL_SEED";

fn random_meetings(seeds: std::ops::Range<u64>) {
    for seed in seeds {
        Run::new(seed).through();
    }
}

// A hundred of them at every run of the tests, in ten lots that run side by side:
// few enough in each to be done well inside the time a test is given, on the slowest
// machine the tests run on.
macro_rules! random_lots {
    ($($name:ident: $seeds:expr,)*) => {
        $(
            #[test]
            fn $name() {
                random_meetings($seeds);
            }
        )*
    };
}

random_lots! {
    random_meetings_come_together_again_0: 0..10,
    random_meetings_come_together_again_1: 10..20,
    random_meetings_come_together_again_2: 20..30,
    random_meetings_come_together_again_3: 30..40,
    random_meetings_come_together_again_4: 40..50,
    random_meetings_come_together_again_5: 50..60,
    random_meetings_come_together_again_6: 60..70,
    random_meetings_come_together_again_7: 70..80,
    random_meetings_come_together_again_8: 80..90,
    random_meetings_come_together_again_9: 90..100,
}

/// For whoever has a seed that failed, or wants many more tried: `PALAVER_HEAL_SEED=7`
/// runs that one and says what happens as it does; `PALAVER_HEAL_SEED=1000..5000`
/// runs all of those.
#[test]
fn a_seed_asked_for_comes_together_again() {
    let Ok(asked) = std::env::var(ONE_SEED) else {
        return;
    };
    let (from, to) = asked.split_once("..").map_or_else(
        || {
            let seed: u64 = asked.parse().unwrap();
            (seed, seed + 1)
        },
        |(from, to)| (from.parse().unwrap(), to.parse().unwrap()),
    );
    random_meetings(from..to);
}
