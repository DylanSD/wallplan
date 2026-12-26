//! wallplan-build: architecture.json + descriptions + the scan → a validated [`Graph`], the report, and the
//! files the map is read from (`graph.json`, `graph.ndjson`, a self-contained `index.html`). Also `refresh`
//! (carry descriptions over to moved files after a re-scan), `describe` (worksheets for what still needs a
//! description) and `init` (a starter architecture.json from the packages, no agent needed).
//!
//! Port of Floorplan's scripts/build.mjs, refresh.mjs, describe.mjs and lib/names.mjs.

mod build;
pub mod compat;
mod describe;
pub mod editor;
pub mod names;
mod output;
mod packages;
mod refresh;
#[doc(hidden)]
pub mod synth;
pub mod tree;
mod util;

pub use build::{build, build_from, BuildOptions, BuildOutput, EDGE_KINDS, INLINE_LIMIT, NODE_KINDS};
pub use describe::{describe_worksheets, DescribeOptions, DescribeOutput, Worksheet};
pub use output::{read_graph, write_graph_ndjson, write_outputs, Written};
pub use packages::init_architecture;
pub use refresh::{refresh, RefreshOutput};
pub use tree::{build_tree, tree_stats, TreeOptions, TreeStats};
pub use util::now_iso;
