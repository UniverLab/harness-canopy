//! `approval_mode = queue`: an item (a bound spec, or an idea's placeholder)
//! that reaches an `approval` node is parked and the graph takes its next
//! item. The classic gate still holds the graph when the working tree has
//! uncommitted changes to tracked files, because the next item would mix
//! them with its own. Resuming a parked item is a later step.
use super::*;
use crate::domain::approval_mode::ApprovalMode;

/// Whether `workdir` is a git work tree with uncommitted changes to
/// tracked files. A directory that is not a work tree is never dirty.
pub(crate) fn tracked_tree_is_dirty(workdir: &str) -> bool {
    match std::process::Command::new("git")
        .args(["status", "--porcelain", "--untracked-files=no"])
        .current_dir(workdir)
        .output()
    {
        Ok(out) if out.status.success() => out.stdout.iter().any(|b| !b.is_ascii_whitespace()),
        _ => false,
    }
}

impl GraphEngine {
    /// Position for a new idea placeholder: one past the largest spec
    /// position of the graph (0 when it has none), so it never collides
    /// with a parked placeholder still holding a position.
    pub(crate) fn next_placeholder_position(&self, graph_id: &str) -> Result<i64> {
        Ok(self
            .db
            .list_graph_specs(graph_id)?
            .iter()
            .map(|spec| spec.position)
            .max()
            .map_or(0, |max| max + 1))
    }

    /// Whether the approval node reached by this step parks its item. `gate`
    /// mode never parks; `queue` mode holds the graph (with a note) when the
    /// tracked tree is dirty, and parks otherwise.
    pub(crate) fn approval_parks(&self, ctx: &SpecStepCtx<'_>) -> bool {
        if ctx.lp.approval_mode != ApprovalMode::Queue {
            return false;
        }
        if !tracked_tree_is_dirty(ctx.workdir) {
            return true;
        }
        activity::record(
            &self.db,
            activity::GraphEvent {
                graph_id: &ctx.lp.id,
                graph_name: &ctx.lp.name,
                workdir: ctx.workdir,
                spec_id: Some(&ctx.spec.id),
                node_id: None,
                run_id: None,
                kind: activity::GraphEventKind::Note,
                message: "approval gate: classic because the working tree has uncommitted changes to tracked files".to_string(),
                payload: None,
            },
        );
        false
    }

    /// Park the item at `node`: its spec goes `parked`; an idea's row goes
    /// `parked` too and keeps its placeholder spec. Writes the
    /// `approval parked` note.
    pub(crate) fn park_approval_item(
        &self,
        ctx: &SpecStepCtx<'_>,
        node: &GraphNode,
        run_id: &str,
    ) -> Result<()> {
        let mut item_name = ctx.spec.name.clone();
        if ctx.spec.is_no_spec_placeholder() {
            if let Some(idea) = self.db.running_graph_idea(&ctx.lp.id)? {
                self.db.update_graph_idea_status(
                    &idea.id,
                    GraphIdeaStatus::Parked,
                    idea.started_at,
                    None,
                    None,
                )?;
                item_name = idea.title.unwrap_or(idea.idea);
            }
        }
        self.db
            .update_graph_spec_status(&ctx.spec.id, GraphSpecStatus::Parked, None, None)?;
        activity::record(
            &self.db,
            activity::GraphEvent {
                graph_id: &ctx.lp.id,
                graph_name: &ctx.lp.name,
                workdir: ctx.workdir,
                spec_id: Some(&ctx.spec.id),
                node_id: Some(&node.id),
                run_id: Some(run_id),
                kind: activity::GraphEventKind::Note,
                message: format!("approval parked: {} ({})", node.name, item_name),
                payload: None,
            },
        );
        Ok(())
    }

    /// A dispatch with no pending or running item but at least one parked
    /// item holds the graph at `awaiting_approval` instead of completing it.
    /// Returns `true` when it did.
    pub(crate) fn hold_for_parked_items(&self, graph_id: &str) -> Result<bool> {
        if self.db.count_parked_items(graph_id)? == 0
            || self.db.has_pending_graph_ideas(graph_id)?
            || self.db.running_graph_idea(graph_id)?.is_some()
        {
            return Ok(false);
        }
        let live_bound = self.db.list_graph_specs(graph_id)?.iter().any(|spec| {
            !spec.is_no_spec_placeholder()
                && matches!(
                    spec.status,
                    GraphSpecStatus::Pending | GraphSpecStatus::Running
                )
        });
        if live_bound {
            return Ok(false);
        }
        self.db
            .update_graph_status(graph_id, GraphStatus::AwaitingApproval, None, None)?;
        Ok(true)
    }
}
