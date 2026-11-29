//! Who is on which page of the grid.
//!
//! When there are more people than tiles to a page, the first page is for whoever has
//! spoken most recently. Places are kept: someone who begins to speak from another page
//! takes the place of whoever on the first has been quiet longest, and nobody else
//! moves. While another page than the first is being looked at nothing moves at all, so
//! that the person looking is not chasing tiles; it is put right on coming back.
//!
//! Plain logic: it is told who is here and who is speaking, and how long the meeting
//! has run, and keeps time by that alone.

use palaver_proto::ParticipantId;
use std::collections::BTreeMap;
use std::time::Duration;

/// How long someone on another page must have been speaking before they are brought to
/// the first, unless told otherwise: a cough does not move anyone.
pub const SPEAKS_FOR: Duration = Duration::from_secs(2);
/// A pause shorter than this is part of the same speaking.
pub const PAUSE: Duration = Duration::from_secs(1);
/// The most tiles a page may have.
pub const MOST: usize = 25;

/// When someone began to speak and when they were last heard.
#[derive(Debug, Clone, Copy)]
struct Spoke {
    since: Duration,
    last: Duration,
}

/// Everyone else in the meeting, in their places.
#[derive(Debug, Clone)]
pub struct Pages {
    /// Everyone, in the order of their places: the first page's first.
    order: Vec<ParticipantId>,
    /// The page being looked at, counted from nought.
    page: usize,
    spoke: BTreeMap<ParticipantId, Spoke>,
    /// How long someone on another page must have been speaking to be brought over.
    speaks_for: Duration,
}

impl Default for Pages {
    fn default() -> Self {
        Self {
            order: Vec::new(),
            page: 0,
            spoke: BTreeMap::new(),
            speaks_for: SPEAKS_FOR,
        }
    }
}

impl Pages {
    /// What is so `at` this long into the meeting: who is here, and whether each is
    /// speaking; with `to_a_page` tiles to a page.
    pub fn note(&mut self, at: Duration, people: &[(ParticipantId, bool)], to_a_page: usize) {
        // Whoever has gone gives up their place; whoever is new takes the next.
        self.order
            .retain(|id| people.iter().any(|(here, _)| here == id));
        self.spoke
            .retain(|id, _| people.iter().any(|(here, _)| here == id));
        for (id, speaking) in people {
            if !self.order.contains(id) {
                self.order.push(id.clone());
            }
            if *speaking {
                let spoke = self.spoke.entry(id.clone()).or_insert(Spoke {
                    since: at,
                    last: at,
                });
                if at.saturating_sub(spoke.last) > PAUSE {
                    spoke.since = at;
                }
                spoke.last = at;
            }
        }
        self.page = self.page.min(self.count(to_a_page).saturating_sub(1));
        if self.page == 0 {
            self.bring_speakers(at, to_a_page.max(1));
        }
    }

    /// Give whoever is speaking from another page the place of whoever on the first
    /// has been quiet longest.
    fn bring_speakers(&mut self, at: Duration, to_a_page: usize) {
        let speaking_now = |spoke: &Spoke| at.saturating_sub(spoke.last) <= PAUSE;
        for place in to_a_page..self.order.len() {
            let Some(spoke) = self.order.get(place).and_then(|id| self.spoke.get(id)) else {
                continue;
            };
            if !speaking_now(spoke) || spoke.last.saturating_sub(spoke.since) < self.speaks_for {
                continue;
            }
            // Of those on the first page not speaking, the one last heard longest ago;
            // someone never heard before anyone who was.
            let quietest = self
                .order
                .iter()
                .take(to_a_page)
                .enumerate()
                .filter(|(_, id)| !self.spoke.get(*id).is_some_and(speaking_now))
                .min_by_key(|(first, id)| {
                    let last = self.spoke.get(*id).map(|spoke| spoke.last);
                    // Among the equally quiet, the one furthest down the page.
                    (last, std::cmp::Reverse(*first))
                })
                .map(|(first, _)| first);
            if let Some(first) = quietest {
                self.order.swap(first, place);
            }
        }
    }

    /// Someone on another page is brought to the first once they have been speaking
    /// for `speaks_for`, from now on.
    pub const fn set_speaks_for(&mut self, speaks_for: Duration) {
        self.speaks_for = speaks_for;
    }

    /// How many pages there are, with `to_a_page` tiles to each: one at the least.
    #[must_use]
    pub fn count(&self, to_a_page: usize) -> usize {
        self.order.len().div_ceil(to_a_page.max(1)).max(1)
    }

    /// The page being looked at, counted from nought.
    #[must_use]
    pub const fn page(&self) -> usize {
        self.page
    }

    /// Turn to the page after, or the one before, if there is one.
    pub fn turn(&mut self, forward: bool, to_a_page: usize) {
        let last = self.count(to_a_page).saturating_sub(1);
        self.page = if forward {
            self.page.saturating_add(1).min(last)
        } else {
            self.page.saturating_sub(1)
        };
    }

    /// Whether `who` has been heard in the last `within`, `at` this long into the
    /// meeting.
    #[must_use]
    pub fn heard_within(&self, who: &ParticipantId, at: Duration, within: Duration) -> bool {
        self.spoke
            .get(who)
            .is_some_and(|spoke| at.saturating_sub(spoke.last) <= within)
    }

    /// Who is on the page being looked at, in their places.
    #[must_use]
    pub fn shown(&self, to_a_page: usize) -> &[ParticipantId] {
        let to_a_page = to_a_page.max(1);
        let from = self.page.saturating_mul(to_a_page).min(self.order.len());
        let to = from.saturating_add(to_a_page).min(self.order.len());
        self.order.get(from..to).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u8) -> ParticipantId {
        ParticipantId::from_key_hash([n; 16])
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    /// Six people, of whom `speaking` speak.
    fn six(speaking: &[u8]) -> Vec<(ParticipantId, bool)> {
        (1..=6).map(|n| (id(n), speaking.contains(&n))).collect()
    }

    fn shown(pages: &Pages, to_a_page: usize) -> Vec<u8> {
        pages
            .shown(to_a_page)
            .iter()
            .map(|id| id.as_bytes()[0])
            .collect()
    }

    #[test]
    fn people_keep_the_places_they_came_to() {
        let mut pages = Pages::default();
        pages.note(secs(0), &six(&[]), 4);
        assert_eq!(pages.count(4), 2);
        assert_eq!(shown(&pages, 4), [1, 2, 3, 4]);
        pages.turn(true, 4);
        assert_eq!(shown(&pages, 4), [5, 6]);
        // There is no page after the last, nor before the first.
        pages.turn(true, 4);
        assert_eq!(pages.page(), 1);
        pages.turn(false, 4);
        pages.turn(false, 4);
        assert_eq!(pages.page(), 0);
        // Everyone on one page is one page, and nobody at all is still one.
        assert_eq!(pages.count(25), 1);
        assert_eq!(Pages::default().count(4), 1);
    }

    #[test]
    fn someone_who_speaks_from_another_page_takes_the_quietest_place_on_the_first() {
        let mut pages = Pages::default();
        // 2 spoke a while ago, 1 just now; 3 and 4 have never been heard.
        pages.note(secs(0), &six(&[2]), 4);
        pages.note(secs(5), &six(&[1]), 4);
        // 6 begins to speak: a moment of it moves nobody.
        pages.note(secs(10), &six(&[6]), 4);
        pages.note(secs(11), &six(&[6]), 4);
        assert_eq!(shown(&pages, 4), [1, 2, 3, 4]);
        // After two seconds 6 takes the place of 4: never heard, and furthest down.
        pages.note(secs(12), &six(&[6]), 4);
        assert_eq!(shown(&pages, 4), [1, 2, 3, 6]);
        // Then 5, and the place is 3's; then 4 again, and it is 2's, heard longest ago.
        for at in 20..=22 {
            pages.note(secs(at), &six(&[5]), 4);
        }
        assert_eq!(shown(&pages, 4), [1, 2, 5, 6]);
        for at in 30..=32 {
            pages.note(secs(at), &six(&[4]), 4);
        }
        assert_eq!(shown(&pages, 4), [1, 4, 5, 6]);
    }

    #[test]
    fn a_pause_between_words_is_the_same_speaking_and_a_long_one_is_not() {
        let mut pages = Pages::default();
        let half = Duration::from_millis(500);
        // 5 speaks with half-second gaps: two seconds of it brings 5 over.
        for step in 0..=4u32 {
            let speaking: &[u8] = if step % 2 == 0 { &[5] } else { &[] };
            pages.note(half * step, &six(speaking), 4);
        }
        assert_eq!(shown(&pages, 4), [1, 2, 3, 5]);
        // 6 says a word every three seconds: never two seconds of speaking.
        for at in [10, 13, 16, 19] {
            pages.note(secs(at), &six(&[6]), 4);
        }
        assert_eq!(shown(&pages, 4), [1, 2, 3, 5]);
    }

    #[test]
    fn who_was_heard_lately_is_told_from_who_was_not() {
        let mut pages = Pages::default();
        pages.note(secs(0), &six(&[2]), 3);
        pages.note(secs(10), &six(&[]), 3);
        assert!(pages.heard_within(&id(2), secs(10), secs(20)));
        assert!(!pages.heard_within(&id(2), secs(30), secs(20)));
        assert!(
            !pages.heard_within(&id(1), secs(10), secs(20)),
            "never heard"
        );
    }

    #[test]
    fn how_long_someone_must_speak_to_be_brought_over_can_be_changed() {
        let mut pages = Pages::default();
        pages.set_speaks_for(secs(5));
        for at in 0..=4 {
            pages.note(secs(at), &six(&[6]), 4);
        }
        assert_eq!(shown(&pages, 4), [1, 2, 3, 4], "four seconds is not five");
        pages.note(secs(5), &six(&[6]), 4);
        assert_eq!(shown(&pages, 4), [1, 2, 3, 6]);
        // At once, with no wait at all.
        pages.set_speaks_for(Duration::ZERO);
        pages.note(secs(20), &six(&[5]), 4);
        assert_eq!(shown(&pages, 4), [1, 2, 5, 6]);
    }

    #[test]
    fn nothing_moves_while_another_page_is_looked_at() {
        let mut pages = Pages::default();
        pages.note(secs(0), &six(&[]), 4);
        pages.turn(true, 4);
        // 6 speaks at length, on the page being looked at: and stays there.
        for at in 1..=5 {
            pages.note(secs(at), &six(&[6]), 4);
        }
        assert_eq!(shown(&pages, 4), [5, 6]);
        // Back on the first page, 6 is still speaking and is brought over.
        pages.turn(false, 4);
        pages.note(secs(6), &six(&[6]), 4);
        assert_eq!(shown(&pages, 4), [1, 2, 3, 6]);
    }

    #[test]
    fn nobody_speaking_on_the_first_page_is_moved_off_it() {
        let mut pages = Pages::default();
        // Both on the first page speak all the while, and so does 3 from the second.
        let people = |speaking: &[u8]| -> Vec<(ParticipantId, bool)> {
            (1..=3).map(|n| (id(n), speaking.contains(&n))).collect()
        };
        for at in 0..=5 {
            pages.note(secs(at), &people(&[1, 2, 3]), 2);
        }
        assert_eq!(shown(&pages, 2), [1, 2]);
        // 2 stops; 3 is still speaking, and takes that place.
        for at in 6..=8 {
            pages.note(secs(at), &people(&[1, 3]), 2);
        }
        assert_eq!(shown(&pages, 2), [1, 3]);
    }

    #[test]
    fn someone_who_leaves_gives_up_their_place_and_the_page_follows() {
        let mut pages = Pages::default();
        pages.note(secs(0), &six(&[]), 4);
        pages.turn(true, 4);
        // 5 and 6 leave: the second page is gone, and the first is looked at.
        let four: Vec<(ParticipantId, bool)> = (1..=4).map(|n| (id(n), false)).collect();
        pages.note(secs(1), &four, 4);
        assert_eq!((pages.count(4), pages.page()), (1, 0));
        assert_eq!(shown(&pages, 4), [1, 2, 3, 4]);
        // Fewer tiles to a page is more pages, with everyone where they were.
        assert_eq!(pages.count(3), 2);
        assert_eq!(shown(&pages, 3), [1, 2, 3]);
    }
}
