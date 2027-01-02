//! The F1 hub's Shelf tab: state, fetching and the selected item's actions.
//!
//! The shelf lists the files agents sent with `shelf` (action `send`): the host
//! shelf plus one shelf per tracked session, merged, deduped and kept
//! newest first. Rendering lives in `tui/ui/dialogs/hub_shelf.rs`, the key
//! handling in `tui/event/hub.rs`.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use chrono::Utc;
use ratatui::layout::Rect;

use crate::sessions::protocol::{ShelfComment, ShelfItem};

use super::hub_shelf_review::{
    is_media_mime, parse_shelf_timestamp, ShelfCommentBox, ShelfFilter, ShelfMouseAction,
};
use super::types::App;

/// How long a `📎 …` toast stays on screen (also checked at draw time).
pub(crate) const TOAST_TTL: Duration = Duration::from_secs(5);

/// The hub's Shelf tab state.
#[derive(Debug, Default)]
pub(crate) struct ShelfState {
    /// Every shelf's files merged and deduped, newest first.
    pub items: Vec<ShelfItem>,
    pub sel: usize,
    /// Active filter (`All` / `Unseen` / `Changes`).
    pub filter: ShelfFilter,
    /// File ids marked for bulk deletion with `m` / `A`.
    pub marked: HashSet<String>,
    /// Whether `d` is waiting for its `y`/`n`.
    pub delete_confirm: bool,
    /// Whether `a` is waiting for its `y`/`n` approval confirmation.
    pub approve_confirm: bool,
    /// Active multi-line comment box (`c` or `r`).
    pub comment_box: Option<ShelfCommentBox>,
    /// Cached review comments keyed by `file_id`, oldest first.
    pub comments_by_file: HashMap<String, Vec<ShelfComment>>,
    /// Last-rendered `(filtered_index, rect)` for each visible list row.
    pub row_rects: Vec<(usize, Rect)>,
    /// Last-rendered filter chip hit targets.
    pub filter_rects: Vec<(ShelfFilter, Rect)>,
    /// Last-rendered action button hit targets.
    pub action_rects: Vec<(ShelfMouseAction, Rect)>,
    pub toast: Option<ShelfToast>,
}

/// A transient `📎 …` line after an arrival or a failed open.
#[derive(Debug, Clone)]
pub(crate) struct ShelfToast {
    pub text: String,
    pub at: Instant,
}

impl App {
    /// Re-list every shelf the TUI tracks — the host shelf plus one per
    /// sidebar session — and replace the merged list with the answers. A
    /// shelf whose request fails (a dropped connection, a timeout) is
    /// skipped, and when no shelf answers at all the current list is kept,
    /// so one failed request never loses what was already fetched.
    pub(crate) fn refresh_shelf(&mut self) {
        let Some(client) = self.session_hub.client.clone() else {
            return;
        };
        let mut ids: Vec<Option<String>> = vec![None];
        for agent in self
            .interactive_agents
            .iter()
            .chain(self.terminal_agents.iter())
        {
            if !ids
                .iter()
                .any(|id| id.as_deref() == Some(agent.id.as_str()))
            {
                ids.push(Some(agent.id.clone()));
            }
        }

        let mut merged: Vec<ShelfItem> = Vec::new();
        let mut answered = false;
        for id in ids {
            match client.shelf_list(id.as_deref()) {
                Ok(items) => {
                    answered = true;
                    merged.extend(items);
                }
                Err(e) => tracing::warn!("Cannot list the shelf of {id:?}: {e}"),
            }
        }
        if !answered {
            return;
        }
        self.replace_shelf_items(merged);
        self.ensure_selected_shelf_comments();
    }

    /// A `shelf_added` broadcast: insert the new file, keep the list newest
    /// first and raise the arrival toast.
    pub(crate) fn note_shelf_added(&mut self, item: ShelfItem) {
        if self
            .hub
            .shelf
            .items
            .iter()
            .any(|known| known.file_id == item.file_id)
        {
            return;
        }
        let toast = ShelfToast {
            text: format!("📎 {} — {}", item.name, item.from_label),
            at: Instant::now(),
        };
        self.hub.shelf.items.insert(0, item);
        self.sort_shelf_items();
        self.clamp_shelf_selection();
        self.hub.shelf.toast = Some(toast);
    }

    /// A `shelf_review` broadcast (arriving as `shelf_added` for a known
    /// file): replace the row in place — no arrival toast — and drop the
    /// cached comments of the selected file so they are re-fetched.
    pub(crate) fn note_shelf_review(&mut self, item: ShelfItem) {
        let mut known = false;
        for existing in self.hub.shelf.items.iter_mut() {
            if existing.file_id == item.file_id {
                *existing = item.clone();
                known = true;
                break;
            }
        }
        if !known {
            self.note_shelf_added(item);
            return;
        }
        let selected = self
            .selected_shelf_item()
            .map(|selected| selected.file_id.clone());
        if selected.as_deref() == Some(item.file_id.as_str()) {
            self.hub.shelf.comments_by_file.remove(&item.file_id);
            self.ensure_selected_shelf_comments();
        }
        self.clamp_shelf_selection();
    }

    /// A `shelf_removed` broadcast (also used by the confirmed local delete).
    pub(crate) fn note_shelf_removed(&mut self, file_id: &str) {
        let was_selected = self
            .selected_shelf_item()
            .is_some_and(|item| item.file_id == file_id);
        let was_only_marked =
            self.hub.shelf.marked.len() == 1 && self.hub.shelf.marked.contains(file_id);
        self.hub.shelf.items.retain(|item| item.file_id != file_id);
        self.hub.shelf.marked.remove(file_id);
        self.hub.shelf.comments_by_file.remove(file_id);
        if was_selected {
            self.hub.shelf.approve_confirm = false;
            self.hub.shelf.comment_box = None;
            if self.hub.shelf.marked.is_empty() {
                self.hub.shelf.delete_confirm = false;
            }
        } else if was_only_marked {
            self.hub.shelf.delete_confirm = false;
        }
        self.clamp_shelf_selection();
        self.ensure_selected_shelf_comments();
    }

    /// Indices into `hub.shelf.items` matching the active filter.
    pub(crate) fn filtered_shelf_indices(&self) -> Vec<usize> {
        self.hub
            .shelf
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| self.hub.shelf.filter.matches(item))
            .map(|(idx, _)| idx)
            .collect()
    }

    /// The filtered shelf items currently visible in the list.
    pub(crate) fn filtered_shelf_items(&self) -> Vec<&ShelfItem> {
        self.hub
            .shelf
            .items
            .iter()
            .filter(|item| self.hub.shelf.filter.matches(item))
            .collect()
    }

    /// The index inside `hub.shelf.items` of the currently selected visible row.
    pub(crate) fn selected_shelf_raw_index(&self) -> Option<usize> {
        let indices = self.filtered_shelf_indices();
        indices.get(self.hub.shelf.sel).copied()
    }

    /// The currently selected visible shelf item, if any.
    pub(crate) fn selected_shelf_item(&self) -> Option<&ShelfItem> {
        self.selected_shelf_raw_index()
            .and_then(|idx| self.hub.shelf.items.get(idx))
    }

    /// How many shelf files have not been seen yet (for the tab badge).
    pub(crate) fn unseen_shelf_count(&self) -> usize {
        self.hub
            .shelf
            .items
            .iter()
            .filter(|item| !item.seen)
            .count()
    }

    /// Cached comments for the selected file, oldest first.
    pub(crate) fn selected_shelf_comments(&self) -> &[ShelfComment] {
        let Some(file_id) = self.selected_shelf_item().map(|i| i.file_id.as_str()) else {
            return &[];
        };
        self.hub
            .shelf
            .comments_by_file
            .get(file_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// `f`: cycle `All -> Unseen -> Changes -> All`.
    pub(crate) fn cycle_shelf_filter(&mut self) {
        self.set_shelf_filter(self.hub.shelf.filter.next());
    }

    /// Set the active shelf filter, re-clamp selection, and fetch comments.
    pub(crate) fn set_shelf_filter(&mut self, filter: ShelfFilter) {
        self.hub.shelf.filter = filter;
        self.hub.shelf.sel = 0;
        self.clamp_shelf_selection();
        self.ensure_selected_shelf_comments();
    }

    /// Select a filtered row by index (mouse click), load its comments, and
    /// mark it seen when not inside the `Unseen` filter.
    pub(crate) fn select_shelf_index(&mut self, index: usize) {
        let count = self.filtered_shelf_indices().len();
        if index >= count {
            return;
        }
        self.hub.shelf.sel = index;
        if self.hub.shelf.filter != ShelfFilter::Unseen {
            self.mark_selected_shelf_seen();
        }
        self.ensure_selected_shelf_comments();
    }

    /// Mark the selected file seen locally and on the daemon.
    pub(crate) fn mark_selected_shelf_seen(&mut self) {
        let Some(raw_idx) = self.selected_shelf_raw_index() else {
            return;
        };
        let file_id = {
            let item = &mut self.hub.shelf.items[raw_idx];
            if item.seen {
                return;
            }
            item.seen = true;
            item.seen_at = Some(chrono::Utc::now().to_rfc3339());
            item.file_id.clone()
        };
        if let Some(client) = self.session_hub.client.as_ref() {
            if let Err(e) = client.shelf_seen(&file_id) {
                tracing::warn!("shelf seen of {file_id} failed: {e}");
            }
        }
        self.clamp_shelf_selection();
    }

    /// Load the selected file's comments from the daemon if not cached yet.
    pub(crate) fn ensure_selected_shelf_comments(&mut self) {
        let Some((file_id, comment_count)) = self
            .selected_shelf_item()
            .map(|i| (i.file_id.clone(), i.comment_count))
        else {
            return;
        };
        if comment_count == 0 || self.hub.shelf.comments_by_file.contains_key(&file_id) {
            return;
        }
        let Some(client) = self.session_hub.client.as_ref() else {
            return;
        };
        match client.shelf_comments(&file_id) {
            Ok(comments) => {
                self.hub.shelf.comments_by_file.insert(file_id, comments);
            }
            Err(e) => tracing::warn!("shelf comments of {file_id} failed: {e}"),
        }
    }

    /// Open the multi-line comment box (`c` or `r`).
    pub(crate) fn open_shelf_comment_box(&mut self, decide_on_send: bool) {
        if self.selected_shelf_item().is_none() {
            return;
        }
        self.hub.shelf.comment_box = Some(ShelfCommentBox {
            decide_on_send,
            ..Default::default()
        });
    }

    /// Close the comment box without saving.
    pub(crate) fn close_shelf_comment_box(&mut self) {
        self.hub.shelf.comment_box = None;
    }

    /// Validate and submit the open comment box (`Ctrl+S`).
    /// When `decide_on_send` is set (`r`), also saves decision `"changes_requested"`.
    pub(crate) fn submit_shelf_comment(&mut self) {
        let Some(raw_idx) = self.selected_shelf_raw_index() else {
            self.hub.shelf.comment_box = None;
            return;
        };
        let (file_id, mime) = {
            let item = &self.hub.shelf.items[raw_idx];
            (item.file_id.clone(), item.mime.clone())
        };
        let Some(cbox) = self.hub.shelf.comment_box.as_mut() else {
            return;
        };
        let body = cbox.buf.trim().to_string();
        if body.is_empty() {
            cbox.err = Some("Write a comment before sending".to_string());
            return;
        }
        let media_sec = if is_media_mime(&mime) {
            match parse_shelf_timestamp(&cbox.media_time) {
                Ok(sec) => sec,
                Err(msg) => {
                    cbox.err = Some(msg.to_string());
                    cbox.focus_time = true;
                    return;
                }
            }
        } else {
            None
        };
        let decide_on_send = cbox.decide_on_send;
        match self.persist_shelf_comment(&file_id, body, media_sec) {
            Ok(()) => {
                self.hub.shelf.comment_box = None;
                if decide_on_send {
                    self.set_clear_shelf_decision_by_id(&file_id, Some("changes_requested"));
                }
            }
            Err(msg) => {
                if let Some(cbox) = self.hub.shelf.comment_box.as_mut() {
                    cbox.err = Some(msg);
                }
            }
        }
    }

    fn persist_shelf_comment(
        &mut self,
        file_id: &str,
        body: String,
        media_sec: Option<i64>,
    ) -> Result<(), String> {
        let updated = match self.session_hub.client.as_ref() {
            Some(client) => match client.shelf_comment(file_id, &body, media_sec) {
                Ok(comments) => comments,
                Err(e) => {
                    tracing::warn!("shelf comment of {file_id} failed: {e}");
                    let msg = format!("Comment failed: {e}");
                    self.shelf_toast(msg.clone());
                    return Err(msg);
                }
            },
            None => {
                let entry = self
                    .hub
                    .shelf
                    .comments_by_file
                    .entry(file_id.to_string())
                    .or_default();
                let id = entry.len() as i64 + 1;
                entry.push(ShelfComment {
                    id,
                    file_id: file_id.to_string(),
                    body,
                    media_sec,
                    created_at: Utc::now().to_rfc3339(),
                    origin: "hub".to_string(),
                });
                entry.clone()
            }
        };
        let count = updated.len() as u32;
        self.hub
            .shelf
            .comments_by_file
            .insert(file_id.to_string(), updated);
        if let Some(item) = self
            .hub
            .shelf
            .items
            .iter_mut()
            .find(|i| i.file_id == file_id)
        {
            item.comment_count = count;
        }
        Ok(())
    }

    /// `a`: if already approved, clear the decision; otherwise arm confirmation.
    pub(crate) fn press_shelf_approve(&mut self) {
        let Some(item) = self.selected_shelf_item() else {
            return;
        };
        let file_id = item.file_id.clone();
        if item.decision.as_deref() == Some("approved") {
            self.set_clear_shelf_decision_by_id(&file_id, None);
        } else {
            self.hub.shelf.approve_confirm = true;
        }
    }

    /// `y` / `Enter` on the approve confirmation.
    pub(crate) fn confirm_shelf_approve(&mut self) {
        self.hub.shelf.approve_confirm = false;
        let Some(file_id) = self.selected_shelf_item().map(|i| i.file_id.clone()) else {
            return;
        };
        self.set_clear_shelf_decision_by_id(&file_id, Some("approved"));
    }

    /// `r`: if already `"changes_requested"`, clear the decision; otherwise open comment
    /// box configured to save decision `"changes_requested"` on send.
    pub(crate) fn press_shelf_changes(&mut self) {
        let Some(item) = self.selected_shelf_item() else {
            return;
        };
        let file_id = item.file_id.clone();
        if item.decision.as_deref() == Some("changes_requested") {
            self.set_clear_shelf_decision_by_id(&file_id, None);
        } else {
            self.open_shelf_comment_box(true);
        }
    }

    fn set_clear_shelf_decision_by_id(&mut self, file_id: &str, decision: Option<&str>) {
        if let Some(client) = self.session_hub.client.as_ref() {
            if let Err(e) = client.shelf_decide(file_id, decision) {
                tracing::warn!("shelf decide of {file_id} failed: {e}");
                self.shelf_toast(format!("Decision failed: {e}"));
                return;
            }
        }
        if let Some(item) = self
            .hub
            .shelf
            .items
            .iter_mut()
            .find(|i| i.file_id == file_id)
        {
            item.decision = decision.map(str::to_string);
        }
        self.clamp_shelf_selection();
        self.ensure_selected_shelf_comments();
    }

    /// `m`: toggle the mark on the selected file.
    pub(crate) fn toggle_shelf_mark(&mut self) {
        let Some(file_id) = self.selected_shelf_item().map(|item| item.file_id.clone()) else {
            return;
        };
        if !self.hub.shelf.marked.remove(&file_id) {
            self.hub.shelf.marked.insert(file_id);
        }
    }

    /// `A`: mark every listed file belonging to the selected file's session
    /// (including host files when `session_id` is `None`).
    pub(crate) fn mark_shelf_session(&mut self) {
        let Some(session_id) = self
            .selected_shelf_item()
            .map(|item| item.session_id.clone())
        else {
            return;
        };
        let ids: Vec<String> = self
            .filtered_shelf_items()
            .into_iter()
            .filter(|item| item.session_id == session_id)
            .map(|item| item.file_id.clone())
            .collect();
        self.hub.shelf.marked.extend(ids);
    }

    /// The `y`/Enter of the delete confirmation: drop the marked items (or
    /// the selected item when none are marked) locally and ask the host to
    /// remove each file (the host's `shelf_removed` broadcast repeats the
    /// drop for every other client). The local drop is optimistic — a failed
    /// host delete only logs, the rows are already gone from this view.
    pub(crate) fn delete_shelf_selection(&mut self) {
        self.hub.shelf.delete_confirm = false;
        let ids: Vec<String> = if self.hub.shelf.marked.is_empty() {
            self.selected_shelf_item()
                .map(|item| item.file_id.clone())
                .into_iter()
                .collect()
        } else {
            self.hub
                .shelf
                .items
                .iter()
                .filter(|item| self.hub.shelf.marked.contains(&item.file_id))
                .map(|item| item.file_id.clone())
                .collect()
        };
        self.hub.shelf.marked.clear();
        if ids.is_empty() {
            return;
        }
        for file_id in &ids {
            self.note_shelf_removed(file_id);
        }
        if let Some(client) = self.session_hub.client.as_ref() {
            for file_id in &ids {
                if let Err(e) = client.shelf_delete(file_id) {
                    tracing::warn!("shelf delete of {file_id} failed: {e}");
                }
            }
        }
    }

    /// ↑↓/jk over the visible items, wrapping at both ends like every TUI list.
    pub(crate) fn move_shelf_selection(&mut self, forward: bool) {
        let len = self.filtered_shelf_indices().len();
        self.hub.shelf.sel = crate::tui::selection::move_index(self.hub.shelf.sel, len, forward);
        if len > 0 && self.hub.shelf.filter != ShelfFilter::Unseen {
            self.mark_selected_shelf_seen();
        }
        self.ensure_selected_shelf_comments();
    }

    /// Enter/Space on the selected file: mark it seen and open it with the
    /// system viewer; a failure (no opener, missing file, bad id) raises the toast.
    pub(crate) fn open_shelf_selection(&mut self) {
        let Some((name, file_id)) = self
            .selected_shelf_item()
            .map(|item| (item.name.clone(), item.file_id.clone()))
        else {
            return;
        };
        self.mark_selected_shelf_seen();
        self.ensure_selected_shelf_comments();
        let Some(path) = crate::sessions::shelf::shelf_file_path(&file_id) else {
            self.shelf_toast(format!("📎 {name} — open failed"));
            return;
        };
        if let Err(e) = crate::shared::open::open_path(&path) {
            self.shelf_toast(format!("📎 {name} — open failed: {e}"));
        }
    }

    /// `Y`: copy the selected file's absolute path and flash the COPIED badge.
    pub(crate) fn copy_shelf_selection_path(&mut self) {
        let Some(path) = self
            .selected_shelf_item()
            .and_then(|item| crate::sessions::shelf::shelf_file_path(&item.file_id))
        else {
            return;
        };
        crate::tui::clipboard::copy_text_in_background(path.display().to_string());
        self.show_copied = true;
        self.copied_at = Instant::now();
    }

    /// Raise a `📎 …` toast for [`TOAST_TTL`].
    pub(crate) fn shelf_toast(&mut self, text: String) {
        self.hub.shelf.toast = Some(ShelfToast {
            text,
            at: Instant::now(),
        });
    }

    /// Drop the shelf toast once its TTL passed (the draw side checks the
    /// age too, so a paused refresh loop never freezes a toast on screen).
    /// True when the toast cleared this tick (a visible change).
    pub(crate) fn dismiss_shelf_toast(&mut self) -> bool {
        let expired = self
            .hub
            .shelf
            .toast
            .as_ref()
            .is_some_and(|toast| toast.at.elapsed() > TOAST_TTL);
        if expired {
            self.hub.shelf.toast = None;
        }
        expired
    }

    /// Replace the list with a freshly merged one, sorted and re-clamped.
    fn replace_shelf_items(&mut self, mut items: Vec<ShelfItem>) {
        items.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        let mut seen = HashSet::new();
        items.retain(|item| seen.insert(item.file_id.clone()));
        let counts: HashMap<String, usize> = items
            .iter()
            .map(|item| (item.file_id.clone(), item.comment_count as usize))
            .collect();
        self.hub.shelf.marked.retain(|id| seen.contains(id));
        self.hub
            .shelf
            .comments_by_file
            .retain(|id, cached| counts.get(id).copied() == Some(cached.len()));
        self.hub.shelf.items = items;
        self.clamp_shelf_selection();
    }

    /// Newest first (`created_at` DESC; stable, so equal timestamps keep
    /// the order they arrived in).
    fn sort_shelf_items(&mut self) {
        self.hub
            .shelf
            .items
            .sort_by(|a, b| b.created_at.cmp(&a.created_at));
    }

    /// Keep the selection inside the filtered list after it shrinks.
    fn clamp_shelf_selection(&mut self) {
        let len = self.filtered_shelf_indices().len();
        self.hub.shelf.sel = self.hub.shelf.sel.min(len.saturating_sub(1));
    }
}

#[cfg(test)]
#[path = "hub_shelf_tests.rs"]
mod tests;
