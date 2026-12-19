//! Reports and plan as tracks, flood rule, conductor election and hand-over.

mod node;

pub use node::Rule;
pub use node::{
    AUDIO_TOP_N, CLAIM_STEP, CLAIM_WAIT, Config, DROP_HOLD, FIRST_TERM, HAND_OVER_PATIENCE,
    LocalView, MOST_LINKS, Node, Output, Passing, PlanVerdict, REPORT_MIN_GAP, REPORT_REFRESH,
    REPORT_TIMEOUT, RIVAL_PATIENCE, RIVAL_WAIT, ReportVerdict, SUCCESSIONS_KEPT, SUCCESSOR_REST,
    SUCCESSORS, Succession,
};
