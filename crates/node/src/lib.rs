//! One node's core: the khef and the control logic, driven together.
//!
//! [`palaver_khef_core::Khef`] moves bytes between neighbours and knows nothing of plans;
//! [`palaver_control::Node`] decides what the plan is and knows nothing of connections.
//! Neither depends on the other. This crate is the node that owns both, and holds the rules
//! that join them:
//!
//! - **Control objects go up, then down.** What the khef receives is given to the control
//!   logic to check; what the control logic accepts or makes is given to the khef to flood.
//! - **The plan is carried out.** When a plan is adopted, the node dials the planned peers
//!   it has no link to (the lower participant id dials), tells the khef where audio goes,
//!   and closes links the plan does not name, but only once both ends are wired as the plan
//!   says (which it reads from the other end's report). Until then such a link may be the
//!   other end's only way to receive the plan.
//! - **Links are reported.** A link that comes up or dies, and a dial that fails, change
//!   what the control logic reports.
//! - **A node that is alone looks for the meeting.** A joiner dials the entry points it was
//!   given. A member left with no link at all dials the members of the last plan it saw,
//!   and again after a while if none answers. Sixteen at a time, either way.
//! - **Those who dropped out are looked for.** Whoever was in the roster and is not any
//!   more is dialled for two minutes, by whoever conducts and its successors, and once
//!   by everyone else: a meeting cut in two has no link between its halves, and would
//!   stay two.
//! - **A joiner speaks once it is connected.** Its control logic starts when its first link
//!   is up, so its first report already names that link.
//!
//! Sans-IO: the caller owns the connections and the clock.

mod node;
mod uplink;

pub use node::MOVE_EVERY;
pub use node::{
    Config, Counters, LEAVE_GRACE, LEAVE_MOST, LEAVE_WORD, LOOK_AT_ONCE, Node, Output, Phase,
    SEEK_FIRST, SEEK_FOR, SEEK_MOST, SEEK_ONCE_AFTER, SEEK_ONCE_STEP, VideoTrack, room,
};
pub use palaver_control::{Passing, Succession};
pub use uplink::{FOUND_FOR, LinkLoad};
