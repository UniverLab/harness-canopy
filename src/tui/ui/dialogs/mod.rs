//! Dialog overlays — new agent, quit confirmation, the F1 hub, context transfer.

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

pub mod at_picker;
pub mod context_transfer;
pub mod graph_approval;
pub mod graph_control;
pub mod graph_editor;
pub mod graph_form;
pub mod hub;
pub mod hub_approvals;
pub mod hub_calendar;
pub mod hub_help;
pub mod hub_keys;
pub mod hub_legend;
pub mod hub_remote;
pub mod hub_remote_permissions;
pub mod hub_settings;
pub mod hub_shelf;
pub mod knowledge_dialog;
pub mod knowledge_viewer;
pub mod launchpad;
pub mod new_agent_dialog;
pub mod node_tail;
pub mod pickers;
pub mod rag_transfer;
pub mod section_picker;
pub mod simple_modals;
pub mod simple_prompt;
pub mod version_notice;
pub mod workspace_approval;

// Re-export public drawing functions
pub use context_transfer::draw_context_transfer_modal;
pub use graph_approval::draw_graph_approval_dialog;
pub use graph_control::{draw_graph_action_message, draw_graph_autorun_dialog};
pub use graph_editor::draw_graph_editor_dialog;
pub use graph_form::draw_graph_form_dialog;
pub use hub::draw_hub;
pub use knowledge_dialog::draw_knowledge_dialog;
pub use knowledge_viewer::draw_knowledge_viewer;
pub use launchpad::draw_launchpad_dialog;
pub use new_agent_dialog::draw_new_agent_dialog;
pub(crate) use node_tail::draw_node_tail_pane;
pub use pickers::draw_suggestion_picker;
pub use rag_transfer::draw_rag_transfer_modal;
pub use simple_modals::{
    draw_archive_graph_confirm, draw_delete_project_confirm, draw_graph_reset_confirm,
    draw_permanent_delete_graph_confirm, draw_quit_confirm,
};
pub use simple_prompt::draw_simple_prompt_dialog;
pub use version_notice::draw_version_notice_dialog;
pub use workspace_approval::draw_workspace_approval_dialog;

// Common imports shared with submodules
pub(crate) use super::ERROR_COLOR;
pub(crate) use super::{centered_rect, truncate_str};

// THEME-EXEMPT: the banner gradient is its own authored animation palette
// (`BANNER_GRADIENT`), independent of classic/modern — not a theme role.
fn gradient_wave_color(index: usize, shift: usize) -> Color {
    let gradient = crate::shared::banner::BANNER_GRADIENT;
    let len = gradient.len();
    if len == 0 {
        // THEME-EXEMPT: see function doc above.
        return Color::White;
    }
    if len == 1 {
        let (r, g, b) = gradient[0];
        // THEME-EXEMPT: see function doc above.
        return Color::Rgb(r, g, b);
    }

    let cycle_len = len * 2 - 2;
    let pos = (index + shift) % cycle_len;
    let gradient_idx = if pos < len { pos } else { cycle_len - pos };
    let (r, g, b) = gradient[gradient_idx];
    // THEME-EXEMPT: see function doc above.
    Color::Rgb(r, g, b)
}

pub(crate) fn draw_dialog_left_wave(frame: &mut Frame, area: Rect, tick: u64) {
    let wave = ["░", "▒", "░"];
    let shift =
        ((tick / 3) as usize) % (crate::shared::banner::BANNER_GRADIENT.len() * 2 - 1).max(1);
    let x = area.x.saturating_sub(1);
    let y = area.y + area.height.saturating_sub(wave.len() as u16) / 2;

    for (i, glyph) in wave.iter().enumerate() {
        let row = y + i as u16;
        if row >= area.y + area.height {
            break;
        }

        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                *glyph,
                Style::default()
                    .fg(gradient_wave_color(i, shift))
                    .add_modifier(Modifier::BOLD),
            ))),
            Rect::new(x, row, 1, 1),
        );
    }
}
