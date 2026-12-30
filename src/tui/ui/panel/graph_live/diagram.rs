//! Two-dimensional ranked diagram layout for the live graph view.
//!
//! Lays out collapsed nodes (and ensembles) in horizontal rank bands joined
//! by orthogonal box-drawing connectors. Returns `None` when the graph or
//! panel falls outside the diagram's bounds so the caller can fall back to the
//! vertical list in `lines.rs`.

use std::collections::{HashMap, HashSet, VecDeque};

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::lines::{
    collapse_edges, collapse_key, collapse_nodes, condition_label, ensemble_box_lines,
    ensemble_index, find_entry_key, fit_row, is_collapsed_highlighted, node_box_lines, Collapsed,
    EnsembleIndex, GraphLinesResult,
};
use crate::domain::graphs::{GraphEdgeCondition, GraphRunStatus, GraphStatus};
use crate::tui::app::graph_live_state::GraphLiveState;
use crate::tui::ui::theme::Theme;

mod compose;
mod connector_pass;
mod connectors;
mod return_labels;
use compose::compose_canvas;
pub(super) use compose::legend_line;
#[cfg(test)]
use connectors::{
    connector_char, route_long_edge, DIR_ARROW, DIR_DOWN, DIR_LEFT, DIR_RIGHT, DIR_UP,
};
use connectors::{draw_connectors, EdgePath, NonBackEdges};

const COL_GAP: usize = 2;
const CONNECTOR_ROWS: usize = 3;
const MAX_DIAGRAM_BOXES: usize = 40;
const MIN_DIAGRAM_WIDTH: u16 = 20;
/// Columns one gutter lane occupies left of the leftmost box: lane `L`
/// sits at `min_box_x - 4 - 4 * L` (see `pick_entry`, `route_forward`).
const LANE_COLUMNS: usize = 4;
/// Layout passes before giving up; each pass reserves the lane columns the
/// previous pass routed.
const LANE_FIT_ATTEMPTS: usize = 4;

pub(super) struct DiagramAnim<'a> {
    pub running_node_id: Option<&'a str>,
    pub tick: Option<u32>,
    /// Collapse key of the box under the mouse (hover preview), if any.
    pub hovered_key: Option<&'a str>,
}

struct DfsAnalysis {
    /// `from -> [(to, label)]` for edges the DFS walk did not classify as
    /// back edges.
    non_back_edges: NonBackEdges,
    /// `from -> [(to, label)]` for DFS back edges: they point at an
    /// earlier rank, so they render as dotted return edges entering the
    /// target's side, never through a top `▼`.
    back_edges: NonBackEdges,
    /// `target -> [source]` in DFS discovery order, for the `↺` summaries
    /// drawn inside target boxes.
    back_edges_by_target: HashMap<String, Vec<String>>,
    dfs_order: HashMap<String, usize>,
}

pub(super) struct PlacedBox {
    key: String,
    x: usize,
    y: usize,
    rank: usize,
    lines: Vec<Line<'static>>,
}

struct RankLayout {
    placed: Vec<PlacedBox>,
    total_height: usize,
    highlighted_offset: Option<u16>,
    highlighted_span: Option<u16>,
    box_width: usize,
}

#[derive(Clone, Copy)]
struct RankOptions<'a> {
    back_edges_by_target: &'a HashMap<String, Vec<String>>,
    current_key: Option<&'a str>,
    highlighted_node_id: Option<&'a str>,
    hovered_key: Option<&'a str>,
    follow: bool,
    area_width: usize,
    /// Columns left of the boxes reserved for gutter connector lanes; boxes
    /// are laid out in the `area_width - left_reserve` columns to its right.
    left_reserve: usize,
    theme: &'a Theme,
}

#[derive(Clone, Copy)]
struct BoxOptions {
    highlighted: bool,
    hovered: bool,
    follow: bool,
    pending: bool,
    width: usize,
}

pub(super) fn diagram_lines(
    state: &GraphLiveState,
    highlighted_node_id: Option<&str>,
    follow: bool,
    area_width: u16,
    theme: &Theme,
    anim: &DiagramAnim<'_>,
) -> Option<GraphLinesResult<'static>> {
    if area_width < MIN_DIAGRAM_WIDTH {
        return None;
    }

    let index = ensemble_index(state);
    let (collapsed_nodes, collapsed_pos) = collapse_nodes(state, &index);
    if collapsed_nodes.len() > MAX_DIAGRAM_BOXES {
        return None;
    }
    if collapsed_nodes.is_empty() {
        return Some(GraphLinesResult {
            lines: Vec::new(),
            highlighted_offset: None,
            highlighted_span: None,
            anim_drawn: false,
            box_rects: Vec::new(),
        });
    }

    let collapsed_edges = collapse_edges(state, &index, &collapsed_nodes);
    let entry_key = find_entry_key(&collapsed_nodes, &collapsed_edges, &collapsed_pos);
    let analysis = analyze_dfs(
        &entry_key,
        &collapsed_nodes,
        &collapsed_edges,
        &collapsed_pos,
    );
    let ranks = compute_ranks(&collapsed_nodes, &analysis)?;
    let current_key = state
        .current_node_id
        .as_deref()
        .or(anim.running_node_id)
        .and_then(|id| collapse_key(id, &index, &collapsed_nodes));

    let running_key = anim
        .running_node_id
        .and_then(|id| collapse_key(id, &index, &collapsed_nodes));
    let selected_return_keys = collect_active_return_keys(
        state,
        highlighted_node_id,
        anim.running_node_id,
        &index,
        &collapsed_nodes,
    );
    // The hovered box's returns route like the selected one's, on top of
    // the selected/running set (which keeps its own accent).
    let active_return_keys = with_hovered(&selected_return_keys, anim.hovered_key);
    let active_return_ref = (!active_return_keys.is_empty()).then_some(&active_return_keys);

    let (mut layout, grid, edge_paths) = layout_with_lanes(
        &ranks,
        &collapsed_nodes,
        RankOptions {
            back_edges_by_target: &analysis.back_edges_by_target,
            current_key: current_key.as_deref(),
            highlighted_node_id,
            hovered_key: anim.hovered_key,
            follow,
            area_width: area_width as usize,
            left_reserve: 0,
            theme,
        },
        &analysis,
        active_return_ref,
    )?;
    apply_current_badge(state, &index, &collapsed_nodes, &mut layout, theme);

    let mut placed = layout.placed;
    let box_rects = placed
        .iter()
        .map(|b| (b.key.clone(), b.x, b.y, layout.box_width, b.lines.len()))
        .collect();
    clear_routed_return_markers(
        &mut placed,
        &analysis.back_edges_by_target,
        &edge_paths,
        layout.box_width,
    );
    let (lines, anim_drawn) = compose_canvas(
        placed,
        &grid,
        &edge_paths,
        compose::CanvasLayout {
            total_height: layout.total_height,
            box_width: layout.box_width,
            active_return_keys: active_return_ref,
            selected_return_keys: &selected_return_keys,
            hovered_key: anim.hovered_key,
        },
        theme,
        running_key.as_deref(),
        anim.tick,
    );

    Some(GraphLinesResult {
        lines,
        highlighted_offset: layout.highlighted_offset,
        highlighted_span: layout.highlighted_span,
        anim_drawn,
        box_rects,
    })
}

/// A return drawn onto its target's `↺` line takes that line over: the
/// text goes blank so the arrow reads as the entry (FR5). A source whose
/// return fell back keeps its `↺` text. The line of the j-th back source is
/// line `2 + j`, as `build_box_lines` lays them out.
fn clear_routed_return_markers(
    placed: &mut [PlacedBox],
    back_edges_by_target: &HashMap<String, Vec<String>>,
    edge_paths: &[EdgePath],
    box_width: usize,
) {
    for p in placed.iter_mut() {
        let Some(sources) = back_edges_by_target.get(p.key.as_str()) else {
            continue;
        };
        for (j, src) in sources.iter().enumerate() {
            let routed = edge_paths
                .iter()
                .any(|((from, to, _), _, is_return)| *is_return && from == src && *to == p.key);
            let line = 2 + j;
            if routed && line < p.lines.len() {
                let blank = format!("│{}│", " ".repeat(box_width.saturating_sub(2)));
                p.lines[line] = Line::from(Span::raw(blank));
            }
        }
    }
}

/// Overlays the pass/fail badge on the current node's box bottom line.
fn apply_current_badge(
    state: &GraphLiveState,
    index: &EnsembleIndex<'_>,
    collapsed_nodes: &HashMap<String, Collapsed<'_>>,
    layout: &mut RankLayout,
    theme: &Theme,
) {
    let (Some(node_id), Some(status)) =
        (state.current_node_id.as_deref(), state.current_node_status)
    else {
        return;
    };
    let Some(key) = collapse_key(node_id, index, collapsed_nodes) else {
        return;
    };
    let badge = match status {
        GraphRunStatus::Pass => Some(("✓", "done", theme.status_ok)),
        GraphRunStatus::Fail | GraphRunStatus::Error | GraphRunStatus::Interrupted => {
            Some(("✗", "failed", theme.status_fail))
        }
        _ => None,
    };
    if let (Some((glyph, label, color)), Some(placed)) =
        (badge, layout.placed.iter_mut().find(|b| b.key == key))
    {
        let last = placed.lines.len() - 1;
        placed.lines[last] = compose::status_badge_line(layout.box_width, glyph, label, color);
    }
}

/// Collapse keys whose dotted return edges stay visible: the selected
/// node, the animated running node, and the failed/errored current node
/// of a running graph. Empty when nothing qualifies, so resting diagrams
/// draw no return gutter lanes at all.
fn collect_active_return_keys(
    state: &GraphLiveState,
    highlighted_node_id: Option<&str>,
    running_node_id: Option<&str>,
    index: &EnsembleIndex<'_>,
    collapsed_nodes: &HashMap<String, Collapsed<'_>>,
) -> HashSet<String> {
    let mut keys = HashSet::new();
    for id in [highlighted_node_id, running_node_id].into_iter().flatten() {
        if let Some(key) = collapse_key(id, index, collapsed_nodes) {
            keys.insert(key);
        }
    }
    if state.graph_status == GraphStatus::Running
        && matches!(
            state.current_node_status,
            Some(GraphRunStatus::Fail | GraphRunStatus::Error)
        )
    {
        if let Some(id) = state.current_node_id.as_deref() {
            if let Some(key) = collapse_key(id, index, collapsed_nodes) {
                keys.insert(key);
            }
        }
    }
    keys
}

/// The routed-return set: the selected/running keys plus the hovered box.
fn with_hovered(selected: &HashSet<String>, hovered: Option<&str>) -> HashSet<String> {
    let mut keys = selected.clone();
    keys.extend(hovered.map(str::to_string));
    keys
}

fn analyze_dfs(
    entry_key: &str,
    nodes: &HashMap<String, Collapsed<'_>>,
    edges: &HashMap<String, Vec<(String, GraphEdgeCondition)>>,
    positions: &HashMap<String, i64>,
) -> DfsAnalysis {
    let mut roots: Vec<String> = Vec::with_capacity(nodes.len());
    roots.push(entry_key.to_string());
    let mut rest: Vec<String> = nodes
        .keys()
        .filter(|k| k.as_str() != entry_key)
        .cloned()
        .collect();
    rest.sort_by(|a, b| {
        let pa = positions.get(a.as_str()).copied().unwrap_or(i64::MAX);
        let pb = positions.get(b.as_str()).copied().unwrap_or(i64::MAX);
        pa.cmp(&pb).then_with(|| a.cmp(b))
    });
    roots.extend(rest);

    let mut visited = HashSet::new();
    let mut on_stack = HashSet::new();
    let mut analysis = DfsAnalysis {
        non_back_edges: HashMap::new(),
        back_edges: HashMap::new(),
        back_edges_by_target: HashMap::new(),
        dfs_order: HashMap::new(),
    };

    for root in &roots {
        if !visited.contains(root.as_str()) {
            dfs_walk(root, edges, &mut visited, &mut on_stack, &mut analysis);
        }
    }
    analysis
}

fn dfs_walk(
    key: &str,
    edges: &HashMap<String, Vec<(String, GraphEdgeCondition)>>,
    visited: &mut HashSet<String>,
    on_stack: &mut HashSet<String>,
    analysis: &mut DfsAnalysis,
) {
    visited.insert(key.to_string());
    on_stack.insert(key.to_string());
    let next_idx = analysis.dfs_order.len();
    analysis.dfs_order.insert(key.to_string(), next_idx);

    if let Some(adj) = edges.get(key) {
        for (target, condition) in adj {
            let label = condition_label(condition);
            if on_stack.contains(target.as_str()) {
                let back_list = analysis
                    .back_edges_by_target
                    .entry(target.clone())
                    .or_default();
                if !back_list.iter().any(|s| s == key) {
                    back_list.push(key.to_string());
                }
                push_condensed_edge(
                    analysis.back_edges.entry(key.to_string()).or_default(),
                    target,
                    label,
                );
            } else {
                push_condensed_edge(
                    analysis.non_back_edges.entry(key.to_string()).or_default(),
                    target,
                    label,
                );
                if !visited.contains(target.as_str()) {
                    dfs_walk(target, edges, visited, on_stack, analysis);
                }
            }
        }
    }

    on_stack.remove(key);
}

/// Records one `(target, label)` edge in a condensed adjacency
/// list, deduplicated by target: the first label wins, and a later edge
/// only fills in when the earlier one carried no label.
fn push_condensed_edge(
    list: &mut Vec<(String, Option<String>)>,
    target: &str,
    label: Option<String>,
) {
    match list.iter().position(|(t, _)| t == target) {
        None => list.push((target.to_string(), label)),
        Some(pos) if list[pos].1.is_none() => {
            list[pos].1 = label;
        }
        Some(_) => {}
    }
}

fn compute_ranks(
    nodes: &HashMap<String, Collapsed<'_>>,
    analysis: &DfsAnalysis,
) -> Option<Vec<Vec<String>>> {
    let mut in_degree: HashMap<&str, usize> = nodes.keys().map(|k| (k.as_str(), 0)).collect();
    for targets in analysis.non_back_edges.values() {
        for (target, _) in targets {
            if let Some(deg) = in_degree.get_mut(target.as_str()) {
                *deg += 1;
            }
        }
    }

    let mut rank0: Vec<String> = in_degree
        .iter()
        .filter(|(_, deg)| **deg == 0)
        .map(|(k, _)| (*k).to_string())
        .collect();
    rank0.sort_by_key(|k| {
        analysis
            .dfs_order
            .get(k.as_str())
            .copied()
            .unwrap_or(usize::MAX)
    });

    let mut rank: HashMap<String, usize> = HashMap::with_capacity(nodes.len());
    let mut topo_queue: VecDeque<String> = VecDeque::new();
    for r in &rank0 {
        rank.insert(r.clone(), 0);
        topo_queue.push_back(r.clone());
    }

    while let Some(u) = topo_queue.pop_front() {
        let u_rank = rank[&u];
        let Some(targets) = analysis.non_back_edges.get(&u) else {
            continue;
        };
        for (v, _) in targets {
            let entry = rank.entry(v.clone()).or_insert(0);
            *entry = (*entry).max(u_rank + 1);
            let Some(deg) = in_degree.get_mut(v.as_str()) else {
                continue;
            };
            *deg -= 1;
            if *deg == 0 {
                topo_queue.push_back(v.clone());
            }
        }
    }

    let max_rank = rank.values().copied().max().unwrap_or(0);
    let mut ranks: Vec<Vec<String>> = vec![Vec::new(); max_rank + 1];
    let mut bfs_visited = HashSet::new();
    let mut bfs_queue: VecDeque<String> = VecDeque::new();
    for r in rank0 {
        if bfs_visited.insert(r.clone()) {
            bfs_queue.push_back(r);
        }
    }
    while let Some(u) = bfs_queue.pop_front() {
        ranks[rank[&u]].push(u.clone());
        if let Some(targets) = analysis.non_back_edges.get(&u) {
            for (v, _) in targets {
                if bfs_visited.insert(v.clone()) {
                    bfs_queue.push_back(v.clone());
                }
            }
        }
    }

    Some(ranks)
}

/// Lays the boxes out and routes their connectors in one consistent pass.
/// Gutter lanes need columns left of the leftmost box, so the first pass
/// reserves none; when its routed lanes would not fit, the layout is redone
/// with the columns those lanes need. Returns `None` when no pass fits the
/// width, which falls back to the vertical list instead of a broken diagram.
fn layout_with_lanes(
    ranks: &[Vec<String>],
    nodes: &HashMap<String, Collapsed<'_>>,
    options: RankOptions<'_>,
    analysis: &DfsAnalysis,
    active_return_ref: Option<&HashSet<String>>,
) -> Option<(RankLayout, Vec<Vec<u8>>, Vec<EdgePath>)> {
    let mut reserve = 0;
    for attempt in 0..LANE_FIT_ATTEMPTS {
        let layout = layout_ranks(
            ranks,
            nodes,
            RankOptions {
                left_reserve: reserve,
                ..options
            },
        )?;
        // Boxes wider than the space left (the minimum box is 16 columns)
        // cannot be drawn at all; the connector pass would index past the
        // grid, so such a layout is rejected before it runs.
        let fits_right = layout
            .placed
            .iter()
            .all(|b| b.x + layout.box_width <= options.area_width);
        if !fits_right {
            return None;
        }
        let pass = draw_connectors(
            &layout.placed,
            &analysis.non_back_edges,
            &analysis.back_edges,
            options.area_width,
            layout.total_height,
            layout.box_width,
            active_return_ref,
        );
        let hits_box = lane_hits_box(&pass.grid, &layout.placed, layout.box_width);
        // An active return left without a lane is retried with more
        // columns; the last pass is kept rather than dropping the diagram.
        let last_attempt = attempt + 1 == LANE_FIT_ATTEMPTS;
        if !hits_box && (pass.unrouted_active == 0 || last_attempt) {
            return Some((layout, pass.grid, pass.edge_paths));
        }
        reserve = (reserve + LANE_COLUMNS).max(LANE_COLUMNS * pass.lane_count);
    }
    None
}

/// Whether a routed connector cell lands inside a box's columns, the
/// defect the reserve pass exists to remove. A pass with no such cell is
/// kept as it is, so layouts that already fit do not change.
fn lane_hits_box(grid: &[Vec<u8>], placed: &[PlacedBox], box_width: usize) -> bool {
    placed.iter().any(|b| {
        (b.y..b.y + b.lines.len()).any(|row| {
            (b.x..b.x + box_width).any(|col| {
                grid.get(row)
                    .and_then(|r| r.get(col))
                    .is_some_and(|&c| c != 0)
            })
        })
    })
}

fn layout_ranks(
    ranks: &[Vec<String>],
    nodes: &HashMap<String, Collapsed<'_>>,
    options: RankOptions<'_>,
) -> Option<RankLayout> {
    let RankOptions {
        back_edges_by_target,
        current_key,
        highlighted_node_id,
        hovered_key,
        follow,
        area_width,
        left_reserve,
        theme,
    } = options;
    let avail = area_width.saturating_sub(left_reserve);
    let max_cols = ((avail + COL_GAP) / (16 + COL_GAP)).max(1);
    let widest_row = ranks
        .iter()
        .map(|rank| rank.len().min(max_cols))
        .max()
        .unwrap_or(1);
    let box_width = ((avail.saturating_sub(COL_GAP * widest_row.saturating_sub(1)))
        / widest_row.max(1))
    .clamp(16, 44);
    let mut placed = Vec::new();
    let mut cur_y = 0usize;
    let mut highlighted_offset = None;
    let mut highlighted_span = None;

    let row_count = ranks
        .iter()
        .map(|rank| rank.len().div_ceil(max_cols))
        .sum::<usize>();
    let mut rendered_rows = 0usize;
    for (rank_idx, rank_keys) in ranks.iter().enumerate() {
        for sub_row in rank_keys.chunks(max_cols) {
            let count = sub_row.len();
            let extras = row_gap_extras(sub_row, back_edges_by_target, box_width, avail);
            let group_width = count * box_width
                + count.saturating_sub(1) * COL_GAP
                + extras.iter().sum::<usize>();
            let left_offset = left_reserve + avail.saturating_sub(group_width) / 2;
            let mut x = left_offset;
            let mut rank_height = 0usize;

            for (i, key) in sub_row.iter().enumerate() {
                let entry = nodes.get(key.as_str())?;
                let is_hl = is_collapsed_highlighted(nodes, highlighted_node_id, key);
                let lines = build_box_lines(
                    entry,
                    nodes,
                    back_edges_by_target.get(key.as_str()),
                    BoxOptions {
                        highlighted: is_hl,
                        hovered: hovered_key == Some(key.as_str()),
                        follow,
                        pending: current_key != Some(key.as_str()),
                        width: box_width,
                    },
                    theme,
                );
                let box_h = lines.len();
                rank_height = rank_height.max(box_h);
                if is_hl && highlighted_offset.is_none() {
                    highlighted_offset = Some(cur_y as u16);
                    highlighted_span = Some(box_h as u16);
                }
                if i > 0 {
                    x += COL_GAP + extras[i - 1];
                }
                placed.push(PlacedBox {
                    key: key.clone(),
                    x,
                    y: cur_y,
                    rank: rank_idx,
                    lines,
                });
                x += box_width;
            }
            cur_y += rank_height;
            rendered_rows += 1;
            if rendered_rows < row_count {
                cur_y += CONNECTOR_ROWS;
            }
        }
    }

    Some(RankLayout {
        placed,
        total_height: cur_y,
        highlighted_offset,
        highlighted_span,
        box_width,
    })
}

/// FR5: a box that receives return edges gets two extra columns in each
/// gap beside it, so a return can enter it from the free side when its
/// other side is blocked. Returns one extra width per gap in the row, or
/// none at all when the widened row would no longer fit `area_width`.
fn row_gap_extras(
    sub_row: &[String],
    back_edges_by_target: &HashMap<String, Vec<String>>,
    box_width: usize,
    area_width: usize,
) -> Vec<usize> {
    let gaps = sub_row.len().saturating_sub(1);
    let receives = |key: &String| back_edges_by_target.contains_key(key.as_str());
    let extras: Vec<usize> = (0..gaps)
        .map(|i| {
            if receives(&sub_row[i]) || receives(&sub_row[i + 1]) {
                COL_GAP * 2
            } else {
                0
            }
        })
        .collect();
    let base = sub_row.len() * box_width + gaps * COL_GAP;
    if base + extras.iter().sum::<usize>() > area_width {
        return vec![0; gaps];
    }
    extras
}

fn build_box_lines(
    entry: &Collapsed<'_>,
    nodes: &HashMap<String, Collapsed<'_>>,
    back_sources: Option<&Vec<String>>,
    options: BoxOptions,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let BoxOptions {
        highlighted: is_highlighted,
        hovered,
        follow,
        pending: is_pending,
        width: box_width,
    } = options;
    let inner = box_width.saturating_sub(2);
    let mut lines = match entry {
        Collapsed::Node(node) => {
            node_box_lines(node, is_highlighted, follow, inner, theme, 0, hovered)
        }
        Collapsed::Ensemble(ens) => {
            ensemble_box_lines(ens, is_highlighted, follow, inner, theme, 0, hovered)
        }
    };

    if let Some(sources) = back_sources {
        let mut extra = Vec::with_capacity(sources.len());
        for src_key in sources {
            let src_name = match nodes.get(src_key.as_str()) {
                Some(Collapsed::Node(n)) => n.name.as_str(),
                Some(Collapsed::Ensemble(e)) => e.name.as_str(),
                None => src_key.as_str(),
            };
            let content = fit_row(&format!("↺ {src_name}"), inner, 2);
            extra.push(Line::from(Span::styled(
                format!("│  {content}│"),
                Style::default().fg(theme.dim_text),
            )));
        }
        lines.splice(2..2, extra);
    }

    if is_pending {
        lines[1] = compose::dim_content_line(lines[1].clone(), theme.dim_text);
    }

    let border_color = match entry {
        Collapsed::Node(node) => match node.kind {
            crate::domain::graphs::GraphNodeKind::Agent => theme.status_running,
            crate::domain::graphs::GraphNodeKind::Check
            | crate::domain::graphs::GraphNodeKind::Gate => theme.status_ok,
            crate::domain::graphs::GraphNodeKind::Router => theme.kind_router,
            crate::domain::graphs::GraphNodeKind::Join => theme.success,
            crate::domain::graphs::GraphNodeKind::Approval => theme.warning,
            _ => theme.border_color,
        },
        Collapsed::Ensemble(_) => theme.success,
    };
    let last_idx = lines.len() - 1;
    for (idx, line) in lines.iter_mut().enumerate() {
        *line = if idx == 0 || idx == last_idx {
            compose::recolor_all(line.clone(), border_color)
        } else {
            compose::recolor_vertical_edges(line.clone(), border_color)
        };
    }

    lines
}

#[cfg(test)]
#[path = "diagram/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "diagram/return_edges_tests.rs"]
mod return_edges_tests;

#[cfg(test)]
#[path = "diagram/return_lanes_tests.rs"]
mod return_lanes_tests;

#[cfg(test)]
#[path = "diagram/return_nav_tests.rs"]
mod return_nav_tests;

#[cfg(test)]
#[path = "diagram/lane_width_tests.rs"]
mod lane_width_tests;

#[cfg(test)]
#[path = "diagram_anim_tests.rs"]
mod anim_tests;
