//! Persisted activity-panel width: reload guard, save, and retry.
//!
//! The drag sets `App::activity_panel_user_width` in memory and stores it
//! through the daemon's `config set` so `config.toml` stays single-writer.
//! A settings revision must not revert a newer in-memory width whose save
//! has not succeeded yet, and an unsaved width is saved again by the slow
//! tick until one save succeeds.

use std::time::{Duration, Instant};

use super::types::App;
use crate::application::ports::StateRepository;

/// Seconds between two saves of an unsaved dragged width.
const PANEL_WIDTH_RETRY_SECS: u64 = 10;
/// Seconds between two unsaved-width status banners.
const PANEL_WIDTH_BANNER_SECS: u64 = 60;

impl App {
    /// Apply an `activity_panel_width` value reloaded from `config.toml`.
    /// The seam the tests call. Does nothing when the file value is the one
    /// already loaded; otherwise it stores the new file value and, only when
    /// no local drag is still unsaved, applies it to the in-memory width
    /// (`0` means automatic sizing). A newer unsaved drag wins over the
    /// file, and the retry below later writes it over the file value.
    pub(crate) fn apply_file_activity_panel_width(&mut self, file_width: u16) {
        if file_width == self.activity_panel_file_width {
            return;
        }
        self.activity_panel_file_width = file_width;
        if self.activity_panel_width_unsaved {
            return;
        }
        self.activity_panel_user_width = Self::load_activity_panel_width(file_width);
    }

    /// Persist the dragged width through the daemon's `config set`, the one
    /// writer of `config.toml`. Returns `true` only when the daemon answered
    /// without error; on `true` the file width tracks the saved width and the
    /// unsaved flag clears, on `false` the flag stays set and the existing
    /// status banner text is kept.
    pub(crate) fn save_activity_panel_width(&mut self, width: u16) -> bool {
        let port = self.db.get_state("port").ok().flatten().unwrap_or_else(|| {
            crate::tui::app::daemon_fallback::fallback_port(crate::resolve_port(None)).to_string()
        });
        // The answered-error detail (an RPC refusal names its cause, a dead
        // port says unreachable) rides out through the cell: the closure is
        // `Fn`, so it cannot banner itself, and `with` keeps the generic
        // banner the throttled retry path relies on.
        let err_text = std::cell::RefCell::new(None);
        let ok = self.save_activity_panel_width_with(
            width,
            &|w| {
                let outcome = crate::tui::mcp_client::call_daemon_tool(
                    &port,
                    "config",
                    &serde_json::json!({
                        "action": "set",
                        "key": "activity_panel_width",
                        "value": serde_json::Value::String(w.to_string()),
                    }),
                );
                match outcome {
                    Ok(outcome) if !outcome.is_error => true,
                    Ok(outcome) => {
                        *err_text.borrow_mut() = Some(outcome.text);
                        false
                    }
                    Err(err) => {
                        *err_text.borrow_mut() = Some(
                            if err
                                .downcast_ref::<crate::tui::mcp_client::DaemonUnreachable>()
                                .is_some()
                            {
                                "activity panel width not saved: daemon unreachable".to_string()
                            } else {
                                format!("activity panel width: {err}")
                            },
                        );
                        false
                    }
                }
            },
            true,
        );
        if !ok {
            if let Some(text) = err_text.borrow().clone() {
                self.set_status_message(true, text);
            }
        }
        ok
    }

    /// Save scaffolding with the daemon call injected, so tests drive the
    /// seams with a closure instead of a daemon. `show_banner` gates the
    /// status banner on failure; the drag-release call passes `true`.
    pub(crate) fn save_activity_panel_width_with(
        &mut self,
        width: u16,
        caller: &dyn Fn(u16) -> bool,
        show_banner: bool,
    ) -> bool {
        if caller(width) {
            self.activity_panel_file_width = width;
            self.activity_panel_width_unsaved = false;
            return true;
        }
        if show_banner {
            self.set_status_message(true, "activity panel width not saved: daemon unreachable");
        }
        false
    }

    /// Save an unsaved dragged width again (the seam the tests call). Does
    /// nothing when no width is unsaved, while a drag is in progress, or
    /// when the previous retry is less than 10 seconds old; otherwise it
    /// stamps the retry time and saves, bannered at most once per 60 s.
    pub(crate) fn retry_unsaved_activity_panel_width(
        &mut self,
        now: Instant,
        caller: &dyn Fn(u16) -> bool,
    ) {
        let Some(width) = self.activity_panel_user_width else {
            return;
        };
        if !self.activity_panel_width_unsaved || self.activity_panel_dragging {
            return;
        }
        if let Some(last) = self.activity_panel_width_retry_at {
            if now.duration_since(last) < Duration::from_secs(PANEL_WIDTH_RETRY_SECS) {
                return;
            }
        }
        self.activity_panel_width_retry_at = Some(now);
        let show = self.activity_panel_width_banner_at.is_none_or(|at| {
            now.duration_since(at) >= Duration::from_secs(PANEL_WIDTH_BANNER_SECS)
        });
        if show {
            self.activity_panel_width_banner_at = Some(now);
        }
        self.save_activity_panel_width_with(width, caller, show);
    }
}

/// One `config set activity_panel_width` daemon call: `true` only when the
/// daemon answered without error. The banner stays with the caller, which
/// decides (via `show_banner`) whether this failure may speak.
pub(crate) fn daemon_save_panel_width(port: &str, width: u16) -> bool {
    let outcome = crate::tui::mcp_client::call_daemon_tool(
        port,
        "config",
        &serde_json::json!({
            "action": "set",
            "key": "activity_panel_width",
            "value": serde_json::Value::String(width.to_string()),
        }),
    );
    matches!(outcome, Ok(ref outcome) if !outcome.is_error)
}
