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
    collapse_edges, collapse_key, collapse_nodes, ensemble_box_lines, ensemble_index,
    find_entry_key, fit_row, is_collapsed_highlighted, node_box_lines, Collapsed, GraphLinesResult,
};
use crate::domain::graphs::{GraphEdgeCondition, GraphRunStatus};
use crate::tui::app::graph_live_state::GraphLiveState;
use crate::tui::ui::theme::Theme;

mod compose;
use compose::compose_canvas;
pub(super) use compose::legend_line;

const COL_GAP: usize = 2;
const CONNECTOR_ROWS: usize = 2;
const MAX_DIAGRAM_BOXES: usize = 40;
const MIN_DIAGRAM_WIDTH: u16 = 20;

const DIR_UP: u8 = 1 << 0;
const DIR_DOWN: u8 = 1 << 1;
const DIR_LEFT: u8 = 1 << 2;
const DIR_RIGHT: u8 = 1 << 3;
const DIR_ARROW: u8 = 1 << 4;

pub(super) struct DiagramAnim<'a> {
    pub running_node_id: Option<&'a str>,
    pub tick: Option<u32>,
}

struct DfsAnalysis {
    non_back_edges: HashMap<String, Vec<String>>,
    back_edges_by_target: HashMap<String, Vec<String>>,
    dfs_order: HashMap<String, usize>,
}

pub(super) struct PlacedBox {
    key: String,
    x: usize,
    y: usize,
    lines: Vec<Line<'static>>,
}

pub(super) type EdgePath = ((String, String), Vec<(usize, usize)>);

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
    follow: bool,
    area_width: usize,
    theme: &'a Theme,
}

#[derive(Clone, Copy)]
struct BoxOptions {
    highlighted: bool,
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

    let mut layout = layout_ranks(
        &ranks,
        &collapsed_nodes,
        RankOptions {
            back_edges_by_target: &analysis.back_edges_by_target,
            current_key: current_key.as_deref(),
            highlighted_node_id,
            follow,
            area_width: area_width as usize,
            theme,
        },
    )?;

    if let (Some(node_id), Some(status)) =
        (state.current_node_id.as_deref(), state.current_node_status)
    {
        if let Some(key) = collapse_key(node_id, &index, &collapsed_nodes) {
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
                placed.lines[last] =
                    compose::status_badge_line(layout.box_width, glyph, label, color);
            }
        }
    }

    let running_key = anim
        .running_node_id
        .and_then(|id| collapse_key(id, &index, &collapsed_nodes));
    let (grid, edge_paths) = draw_connectors(
        &layout.placed,
        &analysis.non_back_edges,
        area_width as usize,
        layout.total_height,
        layout.box_width,
    );
    let (lines, anim_drawn) = compose_canvas(
        layout.placed,
        &grid,
        &edge_paths,
        compose::CanvasLayout {
            total_height: layout.total_height,
            box_width: layout.box_width,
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
    })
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
        for (target, _) in adj {
            if on_stack.contains(target.as_str()) {
                let back_list = analysis
                    .back_edges_by_target
                    .entry(target.clone())
                    .or_default();
                if !back_list.iter().any(|s| s == key) {
                    back_list.push(key.to_string());
                }
            } else {
                let fwd_list = analysis.non_back_edges.entry(key.to_string()).or_default();
                if !fwd_list.iter().any(|t| t == target) {
                    fwd_list.push(target.clone());
                }
                if !visited.contains(target.as_str()) {
                    dfs_walk(target, edges, visited, on_stack, analysis);
                }
            }
        }
    }

    on_stack.remove(key);
}

fn compute_ranks(
    nodes: &HashMap<String, Collapsed<'_>>,
    analysis: &DfsAnalysis,
) -> Option<Vec<Vec<String>>> {
    let mut in_degree: HashMap<&str, usize> = nodes.keys().map(|k| (k.as_str(), 0)).collect();
    for targets in analysis.non_back_edges.values() {
        for target in targets {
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
        for v in targets {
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
            for v in targets {
                if bfs_visited.insert(v.clone()) {
                    bfs_queue.push_back(v.clone());
                }
            }
        }
    }

    Some(ranks)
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
        follow,
        area_width,
        theme,
    } = options;
    let max_cols = ((area_width + COL_GAP) / (16 + COL_GAP)).max(1);
    let widest_row = ranks
        .iter()
        .map(|rank| rank.len().min(max_cols))
        .max()
        .unwrap_or(1);
    let box_width = ((area_width.saturating_sub(COL_GAP * widest_row.saturating_sub(1)))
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
    for rank_keys in ranks {
        for sub_row in rank_keys.chunks(max_cols) {
            let count = sub_row.len();
            let group_width = count * box_width + count.saturating_sub(1) * COL_GAP;
            let left_offset = (area_width - group_width) / 2;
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
                placed.push(PlacedBox {
                    key: key.clone(),
                    x: left_offset + i * (box_width + COL_GAP),
                    y: cur_y,
                    lines,
                });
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

fn build_box_lines(
    entry: &Collapsed<'_>,
    nodes: &HashMap<String, Collapsed<'_>>,
    back_sources: Option<&Vec<String>>,
    options: BoxOptions,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let BoxOptions {
        highlighted: is_highlighted,
        follow,
        pending: is_pending,
        width: box_width,
    } = options;
    let inner = box_width.saturating_sub(2);
    let mut lines = match entry {
        Collapsed::Node(node) => node_box_lines(node, is_highlighted, follow, inner, theme, 0),
        Collapsed::Ensemble(ens) => {
            ensemble_box_lines(ens, is_highlighted, follow, inner, theme, 0)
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

fn draw_connectors(
    placed: &[PlacedBox],
    non_back_edges: &HashMap<String, Vec<String>>,
    width: usize,
    total_height: usize,
    box_width: usize,
) -> (Vec<Vec<u8>>, Vec<EdgePath>) {
    let mut grid = vec![vec![0u8; width]; total_height];
    let mut edge_paths: Vec<EdgePath> = Vec::new();
    let by_key: HashMap<&str, &PlacedBox> = placed.iter().map(|b| (b.key.as_str(), b)).collect();
    let min_box_x = placed.iter().map(|b| b.x).min().unwrap_or(0);
    let mut long_target_lanes: HashMap<&str, usize> = HashMap::new();

    let mut rank_bottoms: HashMap<usize, usize> = HashMap::new();
    for b in placed {
        let bottom = b.y + b.lines.len();
        let entry = rank_bottoms.entry(b.y).or_insert(0);
        *entry = (*entry).max(bottom);
    }

    for a in placed {
        let Some(targets) = non_back_edges.get(a.key.as_str()) else {
            continue;
        };
        let Some(&rank_bottom) = rank_bottoms.get(&a.y) else {
            continue;
        };
        let gap1_y = rank_bottom;
        let gap2_y = rank_bottom + 1;
        if gap2_y >= total_height {
            continue;
        }
        let ax = a.x + box_width / 2;
        let a_below_y = a.y + a.lines.len();

        for target_key in targets {
            let Some(b) = by_key.get(target_key.as_str()) else {
                continue;
            };
            let bx = b.x + box_width / 2;
            if b.y > 0 {
                grid[b.y - 1][bx] = DIR_ARROW;
            }
            let mut path = Vec::new();

            for (y, row) in grid.iter_mut().enumerate().take(gap1_y + 1).skip(a_below_y) {
                row[ax] |= DIR_UP | DIR_DOWN;
                path.push((ax, y));
            }
            if b.y > gap2_y + 1 {
                let next_lane = long_target_lanes.len();
                let lane = *long_target_lanes
                    .entry(target_key.as_str())
                    .or_insert(next_lane);
                let gutter_x = min_box_x.saturating_sub(3 + lane * 2);
                route_long_edge(&mut grid, &mut path, ax, bx, gutter_x, gap2_y, b.y - 1);
            } else if ax == bx {
                grid[gap2_y][ax] |= DIR_UP | DIR_DOWN;
                path.push((ax, gap2_y));
            } else {
                let (min_x, max_x) = if ax < bx { (ax, bx) } else { (bx, ax) };
                grid[gap2_y][ax] |= DIR_UP;
                grid[gap2_y][bx] |= DIR_DOWN;
                grid[gap2_y][min_x] |= DIR_RIGHT;
                grid[gap2_y][max_x] |= DIR_LEFT;
                for cell in &mut grid[gap2_y][(min_x + 1)..max_x] {
                    *cell |= DIR_LEFT | DIR_RIGHT;
                }
                if ax < bx {
                    path.extend((ax..=bx).map(|x| (x, gap2_y)));
                } else {
                    path.extend((bx..=ax).rev().map(|x| (x, gap2_y)));
                }
            }
            edge_paths.push(((a.key.clone(), target_key.clone()), path));
        }
    }

    (grid, edge_paths)
}

fn route_long_edge(
    grid: &mut [Vec<u8>],
    path: &mut Vec<(usize, usize)>,
    ax: usize,
    bx: usize,
    gutter_x: usize,
    gap_y: usize,
    target_y: usize,
) {
    grid[gap_y][ax] |= DIR_UP;
    add_horizontal_segment(grid, path, gap_y, ax, gutter_x);
    grid[gap_y][gutter_x] |= DIR_DOWN;
    for (y, row) in grid.iter_mut().enumerate().take(target_y).skip(gap_y + 1) {
        row[gutter_x] |= DIR_UP | DIR_DOWN;
        path.push((gutter_x, y));
    }
    grid[target_y][gutter_x] |= DIR_UP;
    add_horizontal_segment(grid, path, target_y, gutter_x, bx);
    grid[target_y][bx] |= DIR_ARROW;
}

fn add_horizontal_segment(
    grid: &mut [Vec<u8>],
    path: &mut Vec<(usize, usize)>,
    y: usize,
    from: usize,
    to: usize,
) {
    if from == to {
        path.push((from, y));
        return;
    }
    let (start, end) = if from <= to { (from, to) } else { (to, from) };
    for (x, cell) in grid[y].iter_mut().enumerate().take(end + 1).skip(start) {
        *cell |= if x == start {
            DIR_RIGHT
        } else if x == end {
            DIR_LEFT
        } else {
            DIR_LEFT | DIR_RIGHT
        };
        path.push((x, y));
    }
}

pub(super) fn connector_char(bits: u8) -> char {
    if bits & DIR_ARROW != 0 {
        return '▼';
    }
    match bits {
        b if b == DIR_UP | DIR_DOWN => '│',
        b if b == DIR_LEFT | DIR_RIGHT => '─',
        b if b == DIR_DOWN | DIR_RIGHT => '┌',
        b if b == DIR_DOWN | DIR_LEFT => '┐',
        b if b == DIR_UP | DIR_RIGHT => '└',
        b if b == DIR_UP | DIR_LEFT => '┘',
        b if b == DIR_UP | DIR_DOWN | DIR_RIGHT => '├',
        b if b == DIR_UP | DIR_DOWN | DIR_LEFT => '┤',
        b if b == DIR_DOWN | DIR_LEFT | DIR_RIGHT => '┬',
        b if b == DIR_UP | DIR_LEFT | DIR_RIGHT => '┴',
        b if b == DIR_UP | DIR_DOWN | DIR_LEFT | DIR_RIGHT => '┼',
        _ => ' ',
    }
}

#[cfg(test)]
#[path = "diagram/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "diagram_anim_tests.rs"]
mod anim_tests;
