//! Text for one row of the raw harness picker: checkbox, name, install
//! status, free-tier label and sign-in state, joined with `;`.

use super::{format_row_install_hint, PickerState};
use crate::setup_module::harness_list::{format_free_tier_label, HarnessInstallStatus};
use crate::setup_module::login::{format_login_label, LoginStatus};
use std::path::Path;

/// Format one harness row: checkbox, name, status, free-tier label, login state.
pub(in crate::setup_module::wizard) fn format_picker_row(
    state: &PickerState,
    entry_pos: usize,
    home: Option<&Path>,
) -> String {
    let entry = &state.entries[entry_pos];
    let checkbox = if state.selected.contains(&entry.platform.name) {
        "[x]"
    } else {
        "[ ]"
    };
    let status = match entry.status {
        HarnessInstallStatus::Installed => "installed",
        HarnessInstallStatus::InstalledNotResponding => "installed (not responding)",
        HarnessInstallStatus::NotInstalled => "not installed",
    };
    let mut text = format!(
        "{checkbox} {}; {status}; {}",
        entry.platform.name,
        format_free_tier_label(&entry.platform)
    );
    if entry.status == HarnessInstallStatus::NotInstalled {
        if let Some(hint) = format_row_install_hint(entry, home) {
            text.push_str(&format!("; {hint}"));
        }
        text.push_str(&format!("; {}", format_login_label(&entry.platform, None)));
        if let Some(url) = entry.platform.docs_url.as_deref() {
            text.push_str(&format!("; docs: {url}"));
        }
    } else {
        let login_status = state.login_status.get(&entry.platform.name).copied();
        text.push_str(&format!(
            "; {}",
            format_login_label(&entry.platform, login_status)
        ));
        if entry.platform.login_command.is_some() {
            let hint = if matches!(login_status, Some(LoginStatus::NotAuthenticated)) {
                "r retry"
            } else {
                "l login"
            };
            text.push_str(&format!("; {hint}"));
        }
    }
    if let Some(note) = state.install_notes.get(&entry.platform.name) {
        text.push_str(&format!("; {note}"));
    }
    text
}
