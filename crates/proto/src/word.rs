//! The word between neighbours: what a khef says to whoever is linked to it, and to
//! nobody farther.
//!
//! Only a neighbour can ask a khef for anything, so only neighbours need to know how
//! it stands; a report goes round the whole meeting. A word is sent on the link when
//! it changes, is not signed (the link says who it is from) and is not passed on.

use crate::fields::{DecodeError, Writer, fields};
use palaver_moq_wire::Value;

const ROOM: u64 = 2;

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
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Word {
    pub room: Room,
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
        w.finish()
    }

    /// Read a word. What it does not say is as [`Word::default`]; a room not known,
    /// from a later program, is taken for none, which is the safe way to be wrong.
    ///
    /// # Errors
    ///
    /// When the bytes are not well-formed fields.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut word = Self::default();
        for pair in fields(bytes) {
            let pair = pair?;
            if let (ROOM, Value::Int(room)) = (pair.ty, pair.value) {
                word.room = match room {
                    0 => Room::Ample,
                    1 => Room::Tight,
                    _ => Room::Full,
                };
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
        for room in [Room::Ample, Room::Tight, Room::Full] {
            let word = Word { room };
            assert_eq!(Word::decode(&word.encode()), Ok(word));
        }
        assert_eq!(Word::decode(&[]), Ok(Word::default()));
        // A room from a later program is none; a field from one is passed over.
        let mut w = Writer::default();
        w.int(ROOM, 9);
        w.int(40, 1);
        w.bytes(41, b"later");
        assert_eq!(Word::decode(&w.finish()), Ok(Word { room: Room::Full }));
        assert_eq!(Word::decode(&[0xff]), Err(DecodeError::Malformed));
    }
}
