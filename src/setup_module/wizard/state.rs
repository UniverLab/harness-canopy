//! Pure, TTY-free state machine for the interactive setup wizard.

use super::harnesses::{selected_platforms, PickerState};
use super::rag::{apply_mcp_dir_browse, RagState};
use super::{
    announcements_default, theme_choice_to_config_value, THEME_OPTION_CLASSIC, THEME_OPTION_MODERN,
};
use crate::domain::canopy_config::{CanopyConfig, TemperatureUnit};
use crate::setup_module::dir_browser::DirBrowserState;
use crate::setup_module::models::Platform;
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Platforms,
    Temp,
    Announce,
    Theme,
    Rag,
    McpSummary,
    Confirm,
}

impl Step {
    pub(crate) const TOTAL: usize = 7;

    pub(crate) fn number(self) -> usize {
        self as usize + 1
    }

    pub(crate) fn title(self) -> &'static str {
        const TITLES: [&str; 7] = [
            "Select Platforms",
            "Temperature Unit",
            "Announcements",
            "TUI Theme",
            "Knowledge Indexing (RAG)",
            "MCP & Skills Summary",
            "Finish & Launch",
        ];
        TITLES[self as usize]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyCode {
    Up,
    Down,
    Left,
    Right,
    Space,
    Enter,
    Esc,
    Backspace,
    PageUp,
    PageDown,
    Char(char),
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AppOutcome {
    Continue,
    Done,
    Cancelled,
    InstallPlatform,
    LoginPlatform,
}

pub(crate) struct WizardApp {
    pub(crate) step: Step,
    pub(crate) checked: HashSet<String>,
    pub(crate) temp: TemperatureUnit,
    pub(crate) announce: bool,
    pub(crate) theme: String,
    pub(crate) rag: RagState,
    pub(crate) picker: PickerState,
    pub(crate) open_tui: bool,
    pub(crate) mcp_fs_root: String,
    pub(crate) has_filesystem_mcp: bool,
    pub(crate) browsing_mcp_root: bool,
    pub(crate) mcp_dir_browser: DirBrowserState,
    pub(crate) canonical_server_names: Vec<String>,
}

impl WizardApp {
    pub(crate) fn new(existing: &CanopyConfig, platforms: &[Platform]) -> Self {
        let local_ok = crate::rag::embedding_client::provider_available(
            crate::rag::embedding_client::EmbeddingProvider::Local,
        );
        Self::from_picker_offline(existing, PickerState::new(platforms), local_ok)
    }

    pub(crate) fn from_picker_offline(
        existing: &CanopyConfig,
        picker: PickerState,
        local_embeddings_available: bool,
    ) -> Self {
        let checked = picker.selected.clone();
        let theme_opt = if existing.theme == "modern" {
            THEME_OPTION_MODERN
        } else {
            THEME_OPTION_CLASSIC
        };
        Self {
            step: Step::Platforms,
            checked,
            temp: existing.temperature_unit,
            announce: announcements_default(existing.announcements_enabled),
            theme: theme_choice_to_config_value(theme_opt),
            rag: RagState::new(existing, local_embeddings_available),
            picker,
            open_tui: true,
            mcp_dir_browser: DirBrowserState::new("", HashSet::new()),
            mcp_fs_root: String::new(),
            has_filesystem_mcp: false,
            browsing_mcp_root: false,
            canonical_server_names: Vec::new(),
        }
    }

    pub(crate) fn with_mcp(
        mut self,
        mcp_fs_root: String,
        has_filesystem_mcp: bool,
        canonical_server_names: Vec<String>,
    ) -> Self {
        self.mcp_dir_browser = DirBrowserState::new(&mcp_fs_root, HashSet::new());
        self.mcp_fs_root = mcp_fs_root;
        self.has_filesystem_mcp = has_filesystem_mcp;
        self.canonical_server_names = canonical_server_names;
        self
    }

    pub(crate) fn sync_checked(&mut self) {
        self.checked = self.picker.selected.clone();
    }

    pub(crate) fn selected_platforms<'a>(&self, platforms: &'a [Platform]) -> Vec<&'a Platform> {
        selected_platforms(platforms, &self.picker)
    }

    pub(crate) fn toggle(&mut self) {
        match self.step {
            Step::Platforms => {
                self.picker.toggle_cursor();
                self.sync_checked();
            }
            Step::Temp => {
                self.temp = match self.temp {
                    TemperatureUnit::Celsius => TemperatureUnit::Fahrenheit,
                    TemperatureUnit::Fahrenheit => TemperatureUnit::Celsius,
                };
            }
            Step::Announce => self.announce = !self.announce,
            Step::Theme => {
                let next = if self.theme == "modern" {
                    THEME_OPTION_CLASSIC
                } else {
                    THEME_OPTION_MODERN
                };
                self.theme = theme_choice_to_config_value(next);
            }
            Step::Rag => self.rag.toggle(),
            Step::McpSummary if self.has_filesystem_mcp => {
                self.browsing_mcp_root = !self.browsing_mcp_root;
            }
            Step::McpSummary => {}
            Step::Confirm => self.open_tui = !self.open_tui,
        }
    }

    pub(crate) fn next(&mut self) -> AppOutcome {
        match self.step {
            Step::Platforms if self.checked.is_empty() => return AppOutcome::Done,
            Step::Platforms => self.step = Step::Temp,
            Step::Temp => self.step = Step::Announce,
            Step::Announce => self.step = Step::Theme,
            Step::Theme => self.step = Step::Rag,
            Step::Rag if self.rag.advance() => self.step = Step::McpSummary,
            Step::Rag => {}
            Step::McpSummary => self.step = Step::Confirm,
            Step::Confirm => return AppOutcome::Done,
        }
        AppOutcome::Continue
    }

    pub(crate) fn back(&mut self) -> AppOutcome {
        match self.step {
            Step::Platforms => return AppOutcome::Cancelled,
            Step::Temp => self.step = Step::Platforms,
            Step::Announce => self.step = Step::Temp,
            Step::Theme => self.step = Step::Announce,
            Step::Rag if self.rag.back() => self.step = Step::Theme,
            Step::Rag => {}
            Step::McpSummary => self.step = Step::Rag,
            Step::Confirm => self.step = Step::McpSummary,
        }
        AppOutcome::Continue
    }

    pub(crate) fn apply_key(&mut self, code: KeyCode) -> AppOutcome {
        match self.step {
            Step::Platforms => self.apply_platforms_key(code),
            Step::Rag => match self.rag.apply_key(code) {
                Some(true) => self.set_step(Step::McpSummary),
                Some(false) => self.set_step(Step::Theme),
                None => AppOutcome::Continue,
            },
            Step::McpSummary if self.browsing_mcp_root => {
                apply_mcp_dir_browse(
                    &mut self.mcp_dir_browser,
                    &mut self.mcp_fs_root,
                    &mut self.browsing_mcp_root,
                    code,
                );
                AppOutcome::Continue
            }
            _ => self.apply_common_key(code),
        }
    }

    fn set_step(&mut self, step: Step) -> AppOutcome {
        self.step = step;
        AppOutcome::Continue
    }

    fn apply_common_key(&mut self, code: KeyCode) -> AppOutcome {
        match code {
            KeyCode::Up | KeyCode::Down | KeyCode::Space => self.toggle(),
            KeyCode::Char('y' | 'Y') if self.step == Step::Announce => self.announce = true,
            KeyCode::Char('n' | 'N') if self.step == Step::Announce => self.announce = false,
            KeyCode::Char('y' | 'Y') if self.step == Step::Confirm => self.open_tui = true,
            KeyCode::Char('n' | 'N') if self.step == Step::Confirm => self.open_tui = false,
            KeyCode::Char('b') if self.step == Step::McpSummary && self.has_filesystem_mcp => {
                self.browsing_mcp_root = true;
            }
            KeyCode::Enter => return self.next(),
            KeyCode::Esc => return self.back(),
            _ => {}
        }
        AppOutcome::Continue
    }

    fn apply_platforms_key(&mut self, code: KeyCode) -> AppOutcome {
        if !self.picker.filtering {
            if code == KeyCode::Enter {
                return self.next();
            }
            if code == KeyCode::Esc {
                return self.back();
            }
        }
        let outcome = self.picker.apply_wizard_key(code);
        self.sync_checked();
        outcome
    }
}
