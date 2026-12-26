//! Segment layout for the graph card's progress bar: a pure function from the
//! per-node states of the shown spec's expected path, and a column width, to
//! the segments drawn. Kept apart from the drawing so it can be tested on its
//! own.
//!
//! One segment per path node, in path order. When there are more nodes than
//! columns, neighbouring segments of the same state merge — passed nodes
//! first, farthest from the current node first, then pending ones. Only when
//! even that does not fit, the bar keeps one segment per state, by priority:
//! current, then passed, then pending.

use crate::graph_engine::NodeState;

/// One drawn segment: a node state and the number of columns it fills.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Segment {
    pub state: NodeState,
    pub cols: usize,
}

/// A run of consecutive path nodes sharing one state.
#[derive(Clone, Copy, Debug)]
struct Run {
    state: NodeState,
    first: usize,
    last: usize,
}

/// The segments that fill `width` columns for the given node states, in path
/// order. Empty when there are no states or no columns.
pub(super) fn layout(states: &[NodeState], width: usize) -> Vec<Segment> {
    if states.is_empty() || width == 0 {
        return Vec::new();
    }
    let cur = states
        .iter()
        .position(|s| matches!(s, NodeState::Current | NodeState::Approval))
        .unwrap_or(0);
    let mut runs: Vec<Run> = states
        .iter()
        .enumerate()
        .map(|(index, &state)| Run {
            state,
            first: index,
            last: index,
        })
        .collect();
    while runs.len() > width
        && (merge_once(&mut runs, cur, NodeState::Passed)
            || merge_once(&mut runs, cur, NodeState::Pending))
    {}
    let mut kept: Vec<NodeState> = runs.iter().map(|run| run.state).collect();
    if kept.len() > width {
        kept = one_per_state(&kept, width);
    }
    distribute(&kept, width)
}

/// Merge the adjacent pair of `state` runs whose nearer node is farthest from
/// `cur` (a tie goes to the earlier pair). `false` when no such pair exists.
fn merge_once(runs: &mut Vec<Run>, cur: usize, state: NodeState) -> bool {
    let mut best: Option<(usize, usize)> = None;
    for index in 0..runs.len().saturating_sub(1) {
        let (left, right) = (runs[index], runs[index + 1]);
        if left.state != state || right.state != state {
            continue;
        }
        let dist = distance(&left, cur).min(distance(&right, cur));
        if best.is_none_or(|(best_dist, _)| dist > best_dist) {
            best = Some((dist, index));
        }
    }
    let Some((_, index)) = best else {
        return false;
    };
    let right = runs.remove(index + 1);
    runs[index].last = right.last;
    true
}

/// How far a run lies from `cur`: zero when it covers it.
fn distance(run: &Run, cur: usize) -> usize {
    if cur < run.first {
        run.first - cur
    } else {
        cur.saturating_sub(run.last)
    }
}

/// One state per kind present, in path order, the most important kinds first,
/// as many as fit in `width`.
fn one_per_state(states: &[NodeState], width: usize) -> Vec<NodeState> {
    let mut ranks: Vec<usize> = (0..RANKS)
        .filter(|rank| states.iter().any(|s| rank_of(*s) == *rank))
        .collect();
    ranks.truncate(width);
    let mut taken = [false; RANKS];
    let mut out = Vec::new();
    for &state in states {
        let rank = rank_of(state);
        if ranks.contains(&rank) && !taken[rank] {
            taken[rank] = true;
            out.push(state);
        }
    }
    out
}

const RANKS: usize = 3;

/// Priority of a state kind: current (or approval) first, then passed, then
/// pending.
fn rank_of(state: NodeState) -> usize {
    match state {
        NodeState::Current | NodeState::Approval => 0,
        NodeState::Passed => 1,
        NodeState::Pending => 2,
    }
}

/// Split `width` columns over the segments: an even share each, the first
/// `width % n` segments one column more.
fn distribute(states: &[NodeState], width: usize) -> Vec<Segment> {
    let n = states.len();
    let base = width / n;
    let extra = width % n;
    states
        .iter()
        .enumerate()
        .map(|(index, &state)| Segment {
            state,
            cols: base + usize::from(index < extra),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::NodeState::{Approval, Current, Passed, Pending};
    use super::*;

    /// The `(state, cols)` pairs of `layout`, for compact assertions.
    fn cols(states: &[NodeState], width: usize) -> Vec<(NodeState, usize)> {
        layout(states, width)
            .into_iter()
            .map(|s| (s.state, s.cols))
            .collect()
    }

    fn total_cols(states: &[NodeState], width: usize) -> usize {
        layout(states, width).iter().map(|s| s.cols).sum()
    }

    #[test]
    fn exact_fit_gives_one_column_per_node() {
        assert_eq!(
            cols(&[Passed, Current, Pending], 3),
            vec![(Passed, 1), (Current, 1), (Pending, 1)]
        );
    }

    #[test]
    fn leftover_columns_go_one_each_to_the_first_segments() {
        assert_eq!(
            cols(&[Passed, Current, Pending], 7),
            vec![(Passed, 3), (Current, 2), (Pending, 2)]
        );
        assert_eq!(total_cols(&[Passed, Current, Pending], 7), 7);
    }

    #[test]
    fn passed_nodes_merge_farthest_from_current_first() {
        // Five passed nodes merge from the far end: the first two, then the
        // next, so the nodes nearest the current one stay apart.
        let mut states = vec![Passed; 5];
        states.push(Current);
        states.push(Pending);
        assert_eq!(
            cols(&states, 4),
            vec![(Passed, 1), (Passed, 1), (Current, 1), (Pending, 1)]
        );
    }

    #[test]
    fn merging_happens_on_both_sides_of_the_current_node() {
        let states = [Passed, Passed, Current, Pending, Pending];
        assert_eq!(
            cols(&states, 3),
            vec![(Passed, 1), (Current, 1), (Pending, 1)]
        );
    }

    #[test]
    fn approval_is_the_current_node_of_a_waiting_graph() {
        let states = [Passed, Passed, Approval, Pending, Pending];
        assert_eq!(
            cols(&states, 3),
            vec![(Passed, 1), (Approval, 1), (Pending, 1)]
        );
    }

    #[test]
    fn two_columns_keep_the_current_and_passed_segments() {
        let states = [Passed, Passed, Current, Pending, Pending];
        assert_eq!(cols(&states, 2), vec![(Passed, 1), (Current, 1)]);
    }

    #[test]
    fn one_column_keeps_only_the_current_segment() {
        let states = [Passed, Passed, Current, Pending, Pending];
        assert_eq!(cols(&states, 1), vec![(Current, 1)]);
    }

    #[test]
    fn zero_columns_or_no_nodes_draw_nothing() {
        assert!(layout(&[Passed, Current], 0).is_empty());
        assert!(layout(&[], 10).is_empty());
    }

    #[test]
    fn a_state_without_current_node_starts_from_the_first_node() {
        let states = [Passed, Passed, Passed, Pending];
        assert_eq!(cols(&states, 2), vec![(Passed, 1), (Pending, 1)]);
    }
}
