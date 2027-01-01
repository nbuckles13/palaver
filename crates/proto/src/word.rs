//! The word between neighbours: what a khef says to whoever is linked to it, and to
//! nobody farther.
//!
//! Only a neighbour can ask a khef for anything, so only neighbours need to know how
//! it stands; a report goes round the whole meeting. A word is sent on the link when
//! it changes, is not signed (the link says who it is from) and is not passed on.

use crate::ParticipantId;
use crate::fields::{DecodeError, Writer, fields, push};
use palaver_moq_wire::Value;

const ROOM: u64 = 2;
const WAY: u64 = 3;
const FROM: u64 = 5;
const SPARE: u64 = 6;
const WAY_THROUGH: u64 = 1;
const WAY_ALIAS: u64 = 2;

/// The most khefs a way may name: far more than any track passes through.
pub const MAX_HOPS: usize = 64;

/// The way one track comes to the khef that says so: every khef it has passed
/// through, from the one whose camera it is to the one that says so, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Way {
    /// The track, by the alias the plan gives it.
    pub alias: u64,
    pub through: Vec<ParticipantId>,
}

impl Way {
    fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.int(WAY_ALIAS, self.alias);
        for khef in &self.through {
            w.bytes(WAY_THROUGH, khef.as_bytes());
        }
        w.finish()
    }

    fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let (mut alias, mut through) = (None, Vec::new());
        for pair in fields(bytes) {
            let pair = pair?;
            match (pair.ty, pair.value) {
                (WAY_ALIAS, Value::Int(v)) => alias = Some(v),
                (WAY_THROUGH, Value::Bytes(b)) => {
                    if through.len() >= MAX_HOPS {
                        return Err(DecodeError::Invalid("way"));
                    }
                    through.push(ParticipantId::new(b).ok_or(DecodeError::Invalid("way"))?);
                }
                _ => {}
            }
        }
        Ok(Self {
            alias: alias.ok_or(DecodeError::Missing("way alias"))?,
            through,
        })
    }
}

/// How much more a khef can send, against the most it is to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Room {
    /// Plenty: ask freely.
    #[default]
    Ample,
    /// Some: it sends more than half of what it may.
    Tight,
    /// None: it is at what it may send, or nearly.
    Full,
}

/// What a khef says to a neighbour of how it stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Word {
    /// Who says so, by the name ways are told in: a khef learns from it who is at
    /// the other end of each of its links.
    pub from: Option<ParticipantId>,
    pub room: Room,
    /// How much more the khef can send over this link, in bit/s: nothing spare at
    /// nought, and below it, how much less the neighbour is to take. `None` while
    /// the khef knows of no limit to what it sends. Whoever is told takes any more
    /// than nought alike: it is for the khef to say no.
    pub spare: Option<i64>,
    /// For each track the khef sends over this link, the way it comes: left out
    /// while the khef does not know it.
    pub ways: Vec<Way>,
}

impl Word {
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.int(
            ROOM,
            match self.room {
                Room::Ample => 0,
                Room::Tight => 1,
                Room::Full => 2,
            },
        );
        if let Some(from) = &self.from {
            w.bytes(FROM, from.as_bytes());
        }
        if let Some(spare) = self.spare {
            // Less than nought is odd, so that small numbers either side are short.
            w.int(SPARE, (spare.unsigned_abs() << 1) | u64::from(spare < 0));
        }
        let ways: Vec<Vec<u8>> = self.ways.iter().map(Way::encode).collect();
        for way in &ways {
            w.bytes(WAY, way);
        }
        w.finish()
    }

    /// Read a word. What it does not say is as [`Word::default`]; a room not known,
    /// from a later program, is taken for none, which is the safe way to be wrong.
    ///
    /// # Errors
    ///
    /// When the bytes are not well-formed fields, or a way is longer than any is.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut word = Self::default();
        for pair in fields(bytes) {
            let pair = pair?;
            match (pair.ty, pair.value) {
                (ROOM, Value::Int(room)) => {
                    word.room = match room {
                        0 => Room::Ample,
                        1 => Room::Tight,
                        _ => Room::Full,
                    };
                }
                (FROM, Value::Bytes(from)) => {
                    word.from = Some(ParticipantId::new(from).ok_or(DecodeError::Invalid("from"))?);
                }
                (SPARE, Value::Int(spare)) => {
                    let size = i64::try_from(spare >> 1).unwrap_or(i64::MAX);
                    word.spare = Some(if spare & 1 == 1 { -size } else { size });
                }
                (WAY, Value::Bytes(way)) => push(&mut word.ways, Way::decode(way)?, "ways")?,
                _ => {}
            }
        }
        Ok(word)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_is_read_as_it_was_written_and_what_is_not_known_is_passed_over() {
        let id = |seed: u8| ParticipantId::new(&[seed; 16]).unwrap();
        for room in [Room::Ample, Room::Tight, Room::Full] {
            let ways = vec![
                Way {
                    alias: 7,
                    through: vec![id(1), id(2), id(3)],
                },
                Way {
                    alias: 9,
                    through: vec![id(4)],
                },
            ];
            let from = Some(id(9));
            for spare in [None, Some(0), Some(2_000_000), Some(-300_000)] {
                let (from, ways) = (from.clone(), ways.clone());
                let word = Word {
                    from,
                    room,
                    spare,
                    ways,
                };
                assert_eq!(Word::decode(&word.encode()), Ok(word));
            }
        }
        assert_eq!(Word::decode(&[]), Ok(Word::default()));
        // A room from a later program is none; a field from one is passed over.
        let mut w = Writer::default();
        w.int(ROOM, 9);
        w.int(40, 1);
        w.bytes(41, b"later");
        let later = Word {
            from: None,
            room: Room::Full,
            spare: None,
            ways: Vec::new(),
        };
        assert_eq!(Word::decode(&w.finish()), Ok(later));
        // A way longer than any is, is not taken.
        let long = Way {
            alias: 1,
            through: vec![id(1); MAX_HOPS + 1],
        };
        let word = Word {
            from: None,
            room: Room::Ample,
            spare: None,
            ways: vec![long],
        };
        assert_eq!(
            Word::decode(&word.encode()),
            Err(DecodeError::Invalid("way"))
        );
        assert_eq!(Word::decode(&[0xff]), Err(DecodeError::Malformed));
    }
}
