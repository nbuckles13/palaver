//! What a node can send more of, link by link: for its word to each neighbour.
//!
//! A node is held to the lower of two limits. One it is given: the most it is to
//! upload in all. The other it finds: what it was sending when the network showed it
//! could carry no more, which is known only then and for a while after. The network
//! shows so link by link. Signs on one link are that link's limit, most likely the
//! other end's download; signs on every link at once are the node's own upload.
//!
//! What is told is how much more can be sent on a link, which is the lesser of what
//! is spare in all and what is spare on it; nothing spare while the node is full; and
//! less than nothing when it sends more than it can, the excess shared among its links
//! as each carries pictures, for each neighbour to take that much elsewhere.

use crate::node::room;
use palaver_proto::{ParticipantId, Room, Timestamp};
use std::collections::BTreeMap;
use std::time::Duration;

/// How long a limit that was found is held to, after the last sign of it: short
/// enough to find that things got better, long enough that whoever left does not
/// come straight back.
pub const FOUND_FOR: Duration = Duration::from_secs(30);
/// Of the last three takings, how many have to show signs for them to be more than
/// a passing loss, which is nothing to go by: then no more is to be sent.
const LASTING: u32 = 2;
/// And how many for less to be sent: every one of them.
const STAYING: u32 = 3;
/// What of the rate it was sent at a link is held to carry while the signs stay, in
/// hundredths.
const STAYING_SHARE: u64 = 85;
/// What is spare is told in steps of so many bit/s, and no more of it than this:
/// whoever is told takes any more than nought alike.
const STEP: u64 = 100_000;
const MOST: u64 = 2_000_000;
/// By how much of a limit it may be passed before less is asked to be taken, in
/// hundredths: a key frame is not a reason to send pictures another way.
const OVER: u64 = 5;

/// What one link carries, as it was last measured.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LinkLoad {
    /// Everything sent on it, and the pictures among that, in bit/s.
    pub sending: u64,
    pub video: u64,
    /// The transport showed signs that no more gets through: loss it slowed for, or
    /// packets that wait on the way.
    pub congested: bool,
}

/// A limit that was found, and the signs that led to it.
#[derive(Debug, Clone, Copy, Default)]
struct Found {
    /// The rate no more than which is carried, and until when that is held to.
    most: Option<(u64, Timestamp)>,
    /// Whether each of the last three takings showed signs, the latest lowest.
    signs: u8,
}

impl Found {
    fn note(&mut self, congested: bool, rate: u64, now: Timestamp) {
        self.signs = ((self.signs << 1) | u8::from(congested)) & 0b111;
        self.most = self.most.filter(|(_, until)| *until > now);
        let signs = self.signs.count_ones();
        if !congested || rate == 0 || signs < LASTING {
            return;
        }
        let carried = if signs >= STAYING {
            rate.saturating_mul(STAYING_SHARE) / 100
        } else {
            rate
        };
        let most = self.most.map_or(carried, |(most, _)| most.min(carried));
        self.most = Some((most, now.saturating_add(FOUND_FOR)));
    }

    fn most(&self) -> Option<u64> {
        self.most.map(|(most, _)| most)
    }
}

/// How much more than `rate` a limit of `most` lets through; or, once it is well
/// passed, how much less, below nought.
fn spare_under(most: u64, rate: u64) -> i64 {
    let signed = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
    if rate > most.saturating_add(most.saturating_mul(OVER) / 100) {
        -signed(rate - most)
    } else {
        signed(most.saturating_sub(rate))
    }
}

/// What is spare as it is told: in steps, no more than the most that is told of; a
/// part of a step spare is none, and a part of one too much is a whole one.
fn told(spare: i64) -> i64 {
    let step = i64::try_from(STEP).unwrap_or(i64::MAX);
    if spare >= 0 {
        spare.min(i64::try_from(MOST).unwrap_or(i64::MAX)) / step * step
    } else {
        let less = spare.unsigned_abs().div_ceil(STEP).saturating_mul(STEP);
        -i64::try_from(less).unwrap_or(i64::MAX)
    }
}

/// What a node sends against what it can: see the module.
#[derive(Debug, Clone, Default)]
pub struct Uplink {
    /// The most the node is to send in all, in bit/s: nothing for no limit.
    upload: u64,
    /// What it sends in all now.
    sending: u64,
    links: BTreeMap<ParticipantId, (LinkLoad, Found)>,
    all: Found,
    room: Room,
}

impl Uplink {
    pub const fn set_upload(&mut self, upload: u64) {
        self.upload = upload;
    }

    /// The node now sends `sending` in all, its links carrying as before.
    pub fn set_sending(&mut self, sending: u64, now: Timestamp) {
        self.sending = sending;
        self.all.note(false, sending, now);
        self.say();
    }

    /// The node now sends `sending` in all, and each of `links` carries this.
    pub fn measured(
        &mut self,
        sending: u64,
        links: &BTreeMap<ParticipantId, LinkLoad>,
        now: Timestamp,
    ) {
        self.sending = sending;
        self.links.retain(|peer, _| links.contains_key(peer));
        for (peer, load) in links {
            let (held, found) = self.links.entry(peer.clone()).or_default();
            *held = *load;
            found.note(load.congested, load.sending, now);
        }
        // Signs on every link at once are of what they share: the way out of here.
        let every = links.len() >= 2 && links.values().all(|load| load.congested);
        self.all.note(every, sending, now);
        self.say();
    }

    fn say(&mut self) {
        self.room = room(self.limit().unwrap_or(0), self.sending, self.room);
    }

    /// What the node sends in all, as it was last told.
    #[must_use]
    pub const fn sending(&self) -> u64 {
        self.sending
    }

    /// The most the node can send in all: the lower of what it is to and what it was
    /// found to. `None` while it knows of neither.
    #[must_use]
    pub fn limit(&self) -> Option<u64> {
        let given = (self.upload > 0).then_some(self.upload);
        match (given, self.all.most()) {
            (Some(given), Some(found)) => Some(given.min(found)),
            (given, found) => given.or(found),
        }
    }

    /// What it was found to carry in all, while that is held to.
    #[must_use]
    pub fn found(&self) -> Option<u64> {
        self.all.most()
    }

    /// How much room the node has in all: see [`room`].
    #[must_use]
    pub const fn room(&self) -> Room {
        self.room
    }

    /// How much more can be sent on each link, as its neighbour is told: see
    /// [`palaver_proto::Word::spare`]. `None` where no limit is known for it.
    #[must_use]
    pub fn spares(&self) -> BTreeMap<ParticipantId, Option<i64>> {
        let in_all = self.limit().map(|most| spare_under(most, self.sending));
        // Full, it has nothing spare though it is not at its limit quite.
        let in_all = in_all.map(|spare| {
            if self.room == Room::Full {
                spare.min(0)
            } else {
                spare
            }
        });
        let video: u64 = self.links.values().map(|(load, _)| load.video).sum();
        let count = u64::try_from(self.links.len()).unwrap_or(u64::MAX).max(1);
        let spares = self.links.iter().map(|(peer, (load, found))| {
            // Of too much in all, each link's part is as it carries pictures: those
            // are what can go another way.
            let shared = in_all.map(|spare| {
                if spare >= 0 {
                    return spare;
                }
                let over = spare.unsigned_abs();
                let part = match video {
                    0 => over / count,
                    video => over.saturating_mul(load.video) / video,
                };
                -i64::try_from(part).unwrap_or(i64::MAX)
            });
            let own = found.most().map(|most| spare_under(most, load.sending));
            let spare = match (shared, own) {
                (Some(shared), Some(own)) => Some(shared.min(own)),
                (shared, own) => shared.or(own),
            };
            (peer.clone(), spare.map(told))
        });
        spares.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(seed: u8) -> ParticipantId {
        ParticipantId::from_key_hash([seed; 16])
    }

    fn at(seconds: u64) -> Timestamp {
        Timestamp::from_micros(seconds * 1_000_000)
    }

    fn load(sending: u64, video: u64, congested: bool) -> LinkLoad {
        LinkLoad {
            sending,
            video,
            congested,
        }
    }

    fn links(loads: &[(u8, LinkLoad)]) -> BTreeMap<ParticipantId, LinkLoad> {
        loads
            .iter()
            .map(|(seed, load)| (id(*seed), *load))
            .collect()
    }

    #[test]
    fn with_no_limit_given_or_found_nothing_is_told() {
        let mut uplink = Uplink::default();
        let carried = links(&[(1, load(900_000, 800_000, false))]);
        uplink.measured(900_000, &carried, at(1));
        assert_eq!((uplink.limit(), uplink.room()), (None, Room::Ample));
        assert_eq!(uplink.spares(), BTreeMap::from([(id(1), None)]));
    }

    #[test]
    fn under_a_limit_given_what_is_spare_is_told_in_steps_and_none_when_full() {
        let mut uplink = Uplink::default();
        uplink.set_upload(3_000_000);
        let carried =
            |each: u64| links(&[(1, load(each, each, false)), (2, load(each, each, false))]);
        // Plenty is told as no more than the most that is told of.
        uplink.measured(400_000, &carried(200_000), at(1));
        assert_eq!(uplink.spares()[&id(1)], Some(2_000_000));
        // Less than that, in whole steps, the same to each: it is spare in all.
        uplink.measured(1_650_000, &carried(825_000), at(2));
        assert_eq!(uplink.spares()[&id(1)], Some(1_300_000));
        assert_eq!(uplink.spares()[&id(2)], Some(1_300_000));
        // Full from nine tenths: nothing spare, though a little short of the limit.
        uplink.measured(2_800_000, &carried(1_400_000), at(3));
        assert_eq!(
            (uplink.room(), uplink.spares()[&id(1)]),
            (Room::Full, Some(0))
        );
        // And it stays so till it is well under again.
        uplink.measured(2_500_000, &carried(1_250_000), at(4));
        assert_eq!(uplink.spares()[&id(1)], Some(0));
        uplink.measured(2_300_000, &carried(1_150_000), at(5));
        assert_eq!(uplink.spares()[&id(1)], Some(700_000));
    }

    #[test]
    fn over_a_limit_each_link_is_asked_to_take_less_as_it_carries_pictures() {
        let mut uplink = Uplink::default();
        uplink.set_upload(2_000_000);
        // A little over is not yet a reason to move anything.
        let carried = links(&[
            (1, load(1_500_000, 1_500_000, false)),
            (2, load(550_000, 500_000, false)),
            (3, load(40_000, 0, false)),
        ]);
        uplink.measured(2_090_000, &carried, at(1));
        assert!(uplink.spares().values().all(|spare| *spare == Some(0)));
        // Well over by 600 000: three parts to the first and one to the second, a
        // part of a step being a whole one; and none to one that carries no pictures.
        let carried = links(&[
            (1, load(1_950_000, 1_800_000, false)),
            (2, load(610_000, 600_000, false)),
            (3, load(40_000, 0, false)),
        ]);
        uplink.measured(2_600_000, &carried, at(2));
        let spares = uplink.spares();
        assert_eq!(spares[&id(1)], Some(-500_000));
        assert_eq!(spares[&id(2)], Some(-200_000));
        assert_eq!(spares[&id(3)], Some(0));
    }

    #[test]
    fn signs_on_one_link_are_its_own_limit_and_are_forgotten_in_time() {
        let mut uplink = Uplink::default();
        let carried = |signs: bool| {
            links(&[
                (1, load(1_000_000, 900_000, signs)),
                (2, load(500_000, 400_000, false)),
            ])
        };
        // One sign is a passing loss: nothing is made of it.
        uplink.measured(1_500_000, &carried(true), at(1));
        assert_eq!(uplink.spares()[&id(1)], None);
        // Signs that last: no more on that link, and nothing said of the other.
        uplink.measured(1_500_000, &carried(true), at(2));
        assert_eq!(uplink.spares()[&id(1)], Some(0));
        assert_eq!((uplink.spares()[&id(2)], uplink.limit()), (None, None));
        // Signs that stay: less is to be taken, by what is over the share kept.
        uplink.measured(1_500_000, &carried(true), at(3));
        assert_eq!(uplink.spares()[&id(1)], Some(-200_000));
        // Once less is sent there and the signs are gone, it is no more than that.
        let eased = links(&[
            (1, load(800_000, 700_000, false)),
            (2, load(500_000, 400_000, false)),
        ]);
        uplink.measured(1_300_000, &eased, at(4));
        assert_eq!(uplink.spares()[&id(1)], Some(0));
        // And after a while with no sign, nothing is known of a limit again.
        uplink.measured(1_300_000, &eased, at(3 + FOUND_FOR.as_secs()));
        assert_eq!(uplink.spares()[&id(1)], None);
    }

    #[test]
    fn signs_on_every_link_at_once_are_the_limit_of_all_of_them() {
        let mut uplink = Uplink::default();
        uplink.set_upload(5_000_000);
        let carried = links(&[
            (1, load(1_200_000, 1_000_000, true)),
            (2, load(800_000, 600_000, true)),
        ]);
        uplink.measured(2_000_000, &carried, at(1));
        assert_eq!((uplink.found(), uplink.limit()), (None, Some(5_000_000)));
        uplink.measured(2_000_000, &carried, at(2));
        // What it sent then is what it can: lower than what it was given.
        assert_eq!(
            (uplink.found(), uplink.limit()),
            (Some(2_000_000), Some(2_000_000))
        );
        assert_eq!(uplink.room(), Room::Full);
        assert!(uplink.spares().values().all(|spare| *spare == Some(0)));
        // A single link cannot tell its own limit from the node's: it is the link's.
        let mut uplink = Uplink::default();
        for second in 1..=2 {
            let carried = links(&[(1, load(900_000, 800_000, true))]);
            uplink.measured(900_000, &carried, at(second));
        }
        assert_eq!((uplink.found(), uplink.spares()[&id(1)]), (None, Some(0)));
    }
}
