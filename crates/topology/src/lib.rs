//! Plan computation: the link graph sound floods over and pictures are routed through.

mod graph;

pub use graph::{
    Graph, GraphInput, LINK_CEILING, MIN_LINKS, ReportedLink, Rule, a_swap, graph, most_within,
    retiring, target_hops,
};
