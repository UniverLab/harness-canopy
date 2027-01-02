//! CT31: the F1 Canopy hub — tab state, tab switching and the Missions tab's
//! cursor. Rendering lives in `tui/ui/dialogs/hub*.rs`; the settings tab's
//! data and editors live in `hub_settings.rs`.

use super::types::App;

/// The eight hub tabs, in the order the tab bar shows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum HubTab {
    #[default]
    Settings,
    Keys,
    Missions,
    Shelf,
    Remote,
    Calendar,
    Approvals,
    Help,
}

pub(crate) const HUB_TABS: [HubTab; 8] = [
    HubTab::Settings,
    HubTab::Keys,
    HubTab::Missions,
    HubTab::Shelf,
    HubTab::Remote,
    HubTab::Calendar,
    HubTab::Approvals,
    HubTab::Help,
];

impl HubTab {
    pub(crate) fn label(self) -> &'static str {
        match self {
            HubTab::Settings => "Settings",
            HubTab::Keys => "Keys",
            HubTab::Missions => "Missions & stats",
            HubTab::Shelf => "Shelf",
            HubTab::Remote => "Remote",
            HubTab::Calendar => "Calendar",
            HubTab::Approvals => "Approvals",
            HubTab::Help => "Help",
        }
    }

    /// The `1`..`8` shortcut for a tab, or `None`.
    pub(crate) fn from_digit(c: char) -> Option<HubTab> {
        match c {
            '1' => Some(HubTab::Settings),
            '2' => Some(HubTab::Keys),
            '3' => Some(HubTab::Missions),
            '4' => Some(HubTab::Shelf),
            '5' => Some(HubTab::Remote),
            '6' => Some(HubTab::Calendar),
            '7' => Some(HubTab::Approvals),
            '8' => Some(HubTab::Help),
            _ => None,
        }
    }

    /// The next tab, wrapping over [`HUB_TABS`].
    pub(crate) fn next(self, forward: bool) -> HubTab {
        let index = HUB_TABS.iter().position(|tab| *tab == self).unwrap_or(0);
        let len = HUB_TABS.len();
        let next = if forward {
            (index + 1) % len
        } else {
            (index + len - 1) % len
        };
        HUB_TABS[next]
    }
}

/// The hub's session-only state. Last-used tab is remembered here, never in
/// config (requirement 1).
#[derive(Default)]
pub(crate) struct HubState {
    pub tab: HubTab,
    /// The Settings tab's data and editors.
    pub settings: super::hub_settings::SettingsState,
    /// Keys tab scroll offset.
    pub keys_scroll: usize,
    /// The Shelf tab's merged file list, selection and toast.
    pub shelf: super::hub_shelf::ShelfState,
    /// The Remote tab's cached status view, cursor and flows.
    pub remote: super::hub_remote::RemoteState,
    /// The Calendar tab's unified timeline, milestones, and inline add form.
    pub calendar: super::hub_calendar::HubCalendarState,
    /// The Approvals tab's selection and last-rendered row rectangles.
    pub approvals: super::hub_approvals::ApprovalsTabState,
    /// Last-rendered row of the Help tab's "Reset hints" action, for
    /// click hit-testing. Cleared at the start of every frame.
    pub help_reset_rect: Option<ratatui::layout::Rect>,
    /// Help tab scroll offset, in rendered lines.
    pub help_scroll: usize,
    /// Help tab rendered line count, set by every draw for scroll clamping.
    pub help_line_count: usize,
}

impl App {
    /// Open the hub on the last-used tab (in-memory only) and ask that tab
    /// for fresh data — or, on the Shelf tab, re-list the shelves so
    /// reopening never shows a stale list.
    pub(crate) fn open_hub(&mut self) {
        self.hub_open = true;
        if self.hub.tab == HubTab::Shelf {
            self.refresh_shelf();
        } else if self.hub.tab == HubTab::Remote {
            self.remote_request_refresh();
        } else if self.hub.tab == HubTab::Calendar {
            self.refresh_calendar();
        } else if self.hub.tab == HubTab::Approvals {
            self.refresh_approvals();
        } else {
            self.hub.settings.request_refresh();
        }
    }

    pub(crate) fn close_hub(&mut self) {
        self.hub_open = false;
    }

    /// Switch to `tab`, fetching what that tab shows: the Settings rows,
    /// the shelf listings, the remote status, the calendar timeline, or the
    /// pending approvals.
    /// Landing on Help dismisses the `hub_help` hint — the tab itself is
    /// the explanation the hint points at.
    pub(crate) fn set_hub_tab(&mut self, tab: HubTab) {
        self.hub.tab = tab;
        if tab == HubTab::Help {
            crate::tui::hints::dismiss_hint(self, "hub_help");
        }
        if tab == HubTab::Settings {
            self.hub.settings.request_refresh();
        }
        if tab == HubTab::Shelf {
            self.refresh_shelf();
        }
        if tab == HubTab::Remote {
            self.remote_request_refresh();
        }
        if tab == HubTab::Calendar {
            self.refresh_calendar();
        }
        if tab == HubTab::Approvals {
            self.refresh_approvals();
        }
    }

    pub(crate) fn cycle_hub_tab(&mut self, forward: bool) {
        let tab = self.hub.tab.next(forward);
        self.set_hub_tab(tab);
    }

    /// Scroll the Keys tab, clamped to its rendered line count: one header per
    /// context plus one line per shortcut.
    pub(crate) fn move_keys_scroll(&mut self, forward: bool) {
        let total = crate::tui::keymap_reference::KEY_REFS.len()
            + crate::tui::keymap_reference::CONTEXTS.len();
        let current = self.hub.keys_scroll;
        self.hub.keys_scroll = if forward {
            (current + 1).min(total.saturating_sub(1))
        } else {
            current.saturating_sub(1)
        };
    }

    /// Scroll the Help tab, clamped to its last rendered line count (set by
    /// the draw; zero before the first frame, where any move is a no-op).
    pub(crate) fn move_help_scroll(&mut self, forward: bool) {
        let total = self.hub.help_line_count;
        let current = self.hub.help_scroll;
        self.hub.help_scroll = if forward {
            (current + 1).min(total.saturating_sub(1))
        } else {
            current.saturating_sub(1)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hub_tab_digits_map_to_the_eight_tabs() {
        assert_eq!(HubTab::from_digit('1'), Some(HubTab::Settings));
        assert_eq!(HubTab::from_digit('2'), Some(HubTab::Keys));
        assert_eq!(HubTab::from_digit('3'), Some(HubTab::Missions));
        assert_eq!(HubTab::from_digit('4'), Some(HubTab::Shelf));
        assert_eq!(HubTab::from_digit('5'), Some(HubTab::Remote));
        assert_eq!(HubTab::from_digit('6'), Some(HubTab::Calendar));
        assert_eq!(HubTab::from_digit('7'), Some(HubTab::Approvals));
        assert_eq!(HubTab::from_digit('8'), Some(HubTab::Help));
        assert_eq!(HubTab::from_digit('9'), None);
    }

    #[test]
    fn hub_tab_next_wraps_both_ways() {
        assert_eq!(HubTab::Settings.next(true), HubTab::Keys);
        assert_eq!(HubTab::Keys.next(true), HubTab::Missions);
        assert_eq!(HubTab::Missions.next(true), HubTab::Shelf);
        assert_eq!(HubTab::Shelf.next(true), HubTab::Remote);
        assert_eq!(HubTab::Remote.next(true), HubTab::Calendar);
        assert_eq!(HubTab::Calendar.next(true), HubTab::Approvals);
        assert_eq!(HubTab::Approvals.next(true), HubTab::Help);
        assert_eq!(HubTab::Help.next(true), HubTab::Settings);
        assert_eq!(HubTab::Settings.next(false), HubTab::Help);
        assert_eq!(HubTab::Help.next(false), HubTab::Approvals);
        assert_eq!(HubTab::Approvals.next(false), HubTab::Calendar);
        assert_eq!(HubTab::Calendar.next(false), HubTab::Remote);
        assert_eq!(HubTab::Remote.next(false), HubTab::Shelf);
        assert_eq!(HubTab::Shelf.next(false), HubTab::Missions);
    }
}
