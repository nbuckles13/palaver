//! Plan computation: peering graph, routing tables, audio overlay.

mod graph;
mod wiring;

pub use graph::{
    Graph, GraphInput, LINK_CEILING, MIN_LINKS, graph, most_within, target_hops, wire_graph,
};

pub use wiring::{
    BUSY_PEERINGS, Input, MAX_AUDIO_DEGREE, MIN_PEERINGS, ReportedLink, Rule, Wiring, a_move,
    retiring, wire,
};
