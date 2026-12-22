//! Shared types: ids, names, reports, plan, and the secret and redaction wrappers.

mod fields;
mod names;
mod plan;
mod report;
mod sensitive;
pub mod sign;
mod ticket;
mod time;
mod word;

pub use fields::{DecodeError, MAX_ENTRIES};
pub use names::{
    MEDIA_ALIAS_END, MediaTrack, MeetingTag, PLAN_ALIAS, ParticipantId, Shape, Source, Track,
    TrackName, WORD_ALIAS,
};
pub use plan::{AssignedTrack, Edge, Member, Plan, PlanStamp};
pub use report::{
    Link, LinkRates, MAX_ADDRESSES, MAX_NAME_BYTES, MAX_TRACKS, MAX_WATCHING, Report, Span,
    advertisable,
};
pub use sensitive::{Redacted, Secret};
pub use sign::{PublicKey, SIGNATURE_BYTES, Signature, Signer, Verifier};
pub use ticket::{EntryPoint, MAX_ENTRY_POINTS, SECRET_BYTES, Ticket, TicketError};
pub use time::Timestamp;
pub use word::{MAX_HOPS, Room, Way, Word};
