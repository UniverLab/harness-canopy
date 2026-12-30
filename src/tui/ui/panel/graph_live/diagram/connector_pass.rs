//! Result of one connector routing pass: the routed grid, the routed edges,
//! the gutter lanes used, and how many active returns found no lane.

use super::connectors::EdgePath;

/// The result of one connector pass: the routed grid, the routed edges,
/// the gutter lanes used, and how many active returns found no lane.
pub(super) struct ConnectorPass {
    pub(super) grid: Vec<Vec<u8>>,
    pub(super) edge_paths: Vec<EdgePath>,
    pub(super) lane_count: usize,
    pub(super) unrouted_active: usize,
}
