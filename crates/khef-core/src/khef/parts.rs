//! A group's stream taken apart into its objects, as the bytes come.
//!
//! A khef passes a group on without keeping it: each object's beginning as soon as it
//! is all here, and its payload in whatever pieces the network makes of it. Knowing
//! where one object ends and the next begins is what lets a khef begin sending a group
//! part way through, to a neighbour that has the rest from elsewhere, and take a group
//! up from another neighbour where the first left off.

use palaver_moq_wire::{Error, PrefixBody, Reader, SubgroupHeader, SubgroupReader};

/// The most bytes kept while an object's beginning is not all here: far more than one
/// is, with the properties our tracks carry.
const MAX_BEGINNING_BYTES: usize = 64 * 1024;

/// One piece of a group's stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Part {
    /// An object begins: all of it but its payload.
    Begin {
        object: u64,
        properties: Vec<u8>,
        body: PrefixBody,
    },
    /// The next bytes of the payload of the object that began; `last` if they end it.
    Bytes { bytes: Vec<u8>, last: bool },
}

impl Part {
    /// How many bytes of payload or properties this holds.
    pub(super) const fn len(&self) -> usize {
        match self {
            Self::Begin { properties, .. } => properties.len(),
            Self::Bytes { bytes, .. } => bytes.len(),
        }
    }
}

/// Takes one stream apart.
#[derive(Debug, Default)]
pub(super) struct Parts {
    header: Option<(SubgroupHeader, SubgroupReader)>,
    /// Bytes of a header or an object's beginning that is not all here yet.
    buffer: Vec<u8>,
    /// How many bytes of the payload of the object that began are still to come.
    left: u64,
    failed: bool,
}

impl Parts {
    /// The next bytes of the stream: the parts they complete are appended to `out`.
    /// `false` if the bytes cannot be a group's stream; nothing is given after that.
    pub(super) fn feed(&mut self, bytes: &[u8], out: &mut Vec<Part>) -> bool {
        if self.failed {
            return false;
        }
        let mut rest = bytes;
        // The payload of an object that began comes first, and is not kept.
        if self.left > 0 {
            rest = self.payload(rest, out);
        }
        if rest.is_empty() {
            return true;
        }
        self.buffer.extend_from_slice(rest);
        let buffer = core::mem::take(&mut self.buffer);
        let mut reader = Reader::new(&buffer);
        let outcome = self.read(&mut reader, out);
        let used = buffer.len().saturating_sub(reader.remaining());
        self.buffer = buffer.get(used..).unwrap_or_default().to_vec();
        self.failed = outcome != Error::NeedMore || self.buffer.len() > MAX_BEGINNING_BYTES;
        !self.failed
    }

    /// Read whatever is whole in `reader`, until it runs out (`NeedMore`) or is wrong.
    fn read(&mut self, reader: &mut Reader<'_>, out: &mut Vec<Part>) -> Error {
        if self.header.is_none() {
            match SubgroupHeader::decode(reader) {
                Ok(header) => self.header = Some((header, SubgroupReader::new(&header))),
                Err(error) => return error,
            }
        }
        loop {
            let Some((_, objects)) = self.header.as_mut() else {
                return Error::NeedMore;
            };
            let prefix = match objects.read_prefix(reader) {
                Ok(prefix) => prefix,
                Err(error) => return error,
            };
            out.push(Part::Begin {
                object: prefix.object,
                properties: prefix.properties.to_vec(),
                body: prefix.body,
            });
            if let PrefixBody::Payload { len } = prefix.body {
                self.left = len;
                let here = usize::try_from(len)
                    .unwrap_or(usize::MAX)
                    .min(reader.remaining());
                match reader.take(here) {
                    Ok(bytes) => {
                        let _ = self.payload(bytes, out);
                    }
                    Err(error) => return error,
                }
                if self.left > 0 {
                    return Error::NeedMore;
                }
            }
        }
    }

    /// Give as many of `bytes` as belong to the payload still to come; the rest is
    /// returned.
    fn payload<'a>(&mut self, bytes: &'a [u8], out: &mut Vec<Part>) -> &'a [u8] {
        let take = usize::try_from(self.left)
            .unwrap_or(usize::MAX)
            .min(bytes.len());
        let (payload, rest) = bytes.split_at(take);
        self.left = self.left.saturating_sub(take as u64);
        if !payload.is_empty() {
            out.push(Part::Bytes {
                bytes: payload.to_vec(),
                last: self.left == 0,
            });
        }
        rest
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GroupWriter;

    fn written(frames: &[&[u8]]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut writer = GroupWriter::begin(20_000, 7, &mut bytes);
        for frame in frames {
            assert!(writer.object(frame, &mut bytes));
        }
        bytes
    }

    /// The objects in `parts`, each with its payload put together, and whether it ended.
    fn objects(parts: &[Part]) -> Vec<(u64, Vec<u8>, bool)> {
        let mut objects: Vec<(u64, Vec<u8>, bool)> = Vec::new();
        for part in parts {
            match part {
                Part::Begin { object, .. } => objects.push((*object, Vec::new(), false)),
                Part::Bytes { bytes, last } => {
                    let (_, payload, ended) = objects.last_mut().unwrap();
                    payload.extend_from_slice(bytes);
                    *ended = *last;
                }
            }
        }
        objects
    }

    #[test]
    fn a_stream_comes_apart_the_same_whatever_pieces_it_comes_in() {
        let key = vec![9u8; 3000];
        let frames: [&[u8]; 3] = [&key, b"second", b"3"];
        let bytes = written(&frames);
        for piece in [1, 2, 7, 500, bytes.len()] {
            let mut parts = Parts::default();
            let mut out = Vec::new();
            for chunk in bytes.chunks(piece) {
                assert!(parts.feed(chunk, &mut out), "pieces of {piece}");
            }
            let read = objects(&out);
            assert_eq!(read.len(), 3, "pieces of {piece}");
            for ((object, payload, ended), (id, frame)) in read.iter().zip((0u64..).zip(frames)) {
                assert_eq!((*object, payload.as_slice(), *ended), (id, frame, true));
            }
        }
    }

    #[test]
    fn a_payload_is_given_as_it_comes_and_not_kept() {
        let frame = vec![5u8; 1000];
        let bytes = written(&[&frame]);
        let mut parts = Parts::default();
        let mut out = Vec::new();
        assert!(parts.feed(&bytes[..500], &mut out));
        let so_far: usize = out.iter().map(Part::len).sum();
        assert!(so_far > 400, "{so_far}");
        assert!(matches!(out.last(), Some(Part::Bytes { last: false, .. })));
        assert!(parts.feed(&bytes[500..], &mut out));
        assert!(matches!(out.last(), Some(Part::Bytes { last: true, .. })));
    }

    #[test]
    fn what_is_not_a_group_is_refused_and_nothing_follows() {
        let mut parts = Parts::default();
        let mut out = Vec::new();
        assert!(!parts.feed(&[0x00, 0x01, 0x02], &mut out));
        assert!(!parts.feed(&written(&[b"a"]), &mut out));
        assert!(out.is_empty());
    }
}
