//! What a link has carried over the last minute: the least, the mean and the most of
//! its bit rates in bit/s, from its byte counts taken a second apart.

use palaver_proto::{LinkRates, Span};
use std::collections::VecDeque;
use std::time::Duration;

/// How many takings are remembered: a minute of them, a second apart.
pub const REMEMBERED: usize = 60;

/// One link's byte counts as they stand: each since the link came up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    /// Bytes sent as they are on the wire, and received.
    pub sent: u64,
    pub received: u64,
    /// Of the bytes sent, other people's sound and pictures, passed on.
    pub passed_on: u64,
    /// Of the bytes sent, pictures: this node's own and other people's.
    pub video: u64,
}

/// One link's byte counts as they were last taken, and its rates since.
#[derive(Debug, Clone, Default)]
pub struct Minute {
    /// Bytes sent, of them passed on for others, received, and of those sent the
    /// pictures, when last taken.
    taken: Option<[u64; 4]>,
    /// The same four as rates in bit/s, for each stretch between two takings.
    past: VecDeque<[u64; 4]>,
}

impl Minute {
    /// The counts are now these, `over` this long since they were last told. The
    /// first telling only says where the counting starts; a count that starts afresh
    /// counts from nothing again.
    pub fn note(&mut self, counts: Counts, over: Duration) {
        let now = [counts.sent, counts.passed_on, counts.received, counts.video];
        if let Some(was) = self.taken.replace(now) {
            let millis = u64::try_from(over.as_millis()).unwrap_or(u64::MAX).max(1);
            let rate = |n: usize| {
                let bytes = now[n].saturating_sub(was[n]);
                bytes.saturating_mul(8_000) / millis
            };
            if self.past.len() == REMEMBERED {
                self.past.pop_front();
            }
            self.past.push_back([rate(0), rate(1), rate(2), rate(3)]);
        }
    }

    /// What was sent over the last `takings` of them, as a mean in bit/s: nothing
    /// before there is any.
    #[must_use]
    pub fn sending(&self, takings: usize) -> u64 {
        self.mean(0, takings)
    }

    /// Of that, the pictures.
    #[must_use]
    pub fn video(&self, takings: usize) -> u64 {
        self.mean(3, takings)
    }

    fn mean(&self, which: usize, takings: usize) -> u64 {
        let last = self.past.iter().rev().take(takings);
        let (sum, count) = last.fold((0u64, 0u64), |(sum, count), rates| {
            (sum.saturating_add(rates[which]), count + 1)
        });
        sum.checked_div(count).unwrap_or(0)
    }

    /// The rates over what is remembered; `None` before there are two takings.
    #[must_use]
    pub fn rates(&self) -> Option<LinkRates> {
        let count = u64::try_from(self.past.len()).ok().filter(|n| *n > 0)?;
        let span = |n: usize| {
            let all = self.past.iter().map(|rates| rates[n]);
            let sum: u64 = all.clone().sum();
            Span {
                least: all.clone().min().unwrap_or(0),
                mean: sum / count,
                most: all.max().unwrap_or(0),
            }
        };
        Some(LinkRates {
            up: span(0),
            others: span(1),
            down: span(2),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn counts(sent: u64, passed_on: u64, received: u64) -> Counts {
        Counts {
            sent,
            received,
            passed_on,
            video: sent / 2,
        }
    }

    #[test]
    fn rates_are_the_least_mean_and_most_of_the_seconds_remembered() {
        let mut minute = Minute::default();
        assert_eq!(minute.rates(), None);
        // What was carried before the first taking is nobody's second.
        minute.note(counts(1_000_000, 500_000, 0), SECOND);
        assert_eq!(minute.rates(), None);
        minute.note(counts(1_125_000, 500_000, 25_000), SECOND);
        minute.note(counts(1_500_000, 625_000, 50_000), SECOND);
        let rates = minute.rates().unwrap();
        let span = |least, mean, most| Span { least, mean, most };
        assert_eq!(rates.up, span(1_000_000, 2_000_000, 3_000_000));
        assert_eq!(rates.others, span(0, 500_000, 1_000_000));
        assert_eq!(rates.down, span(200_000, 200_000, 200_000));
        // What is sent now is a mean of the last few, and the pictures among it.
        assert_eq!((minute.sending(2), minute.video(2)), (2_000_000, 1_000_000));
        assert_eq!((minute.sending(1), minute.video(1)), (3_000_000, 1_500_000));
    }

    #[test]
    fn only_the_last_minute_is_remembered_and_a_count_begun_afresh_counts_from_nothing() {
        let mut minute = Minute::default();
        minute.note(counts(0, 0, 0), SECOND);
        minute.note(counts(1_000_000, 0, 0), SECOND);
        for second in 0..60u64 {
            minute.note(counts(1_000_000 + second * 125, 0, 0), SECOND);
        }
        // The second that carried eight megabits is forgotten.
        assert_eq!(minute.rates().unwrap().up.most, 1_000);
        // A link that came up again counts from nothing: no rate out of the difference.
        minute.note(counts(10, 0, 0), SECOND);
        assert_eq!(minute.rates().unwrap().up.least, 0);
    }
}
