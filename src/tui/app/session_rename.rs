//! Curated name picker for the focused live interactive session.
//!
//! Pressing `r` on a focused `SidebarLayer::Live` `AgentEntry::Interactive`
//! card opens a picker of unused botanical and mycological names. `Enter`
//! submits via `session_rename`; `Esc` cancels.

use ratatui::crossterm::event::{KeyCode, KeyModifiers};

use super::types::{AgentEntry, App, SidebarLayer};

/// Picker state for renaming one live interactive session.
pub(crate) struct SessionRenameInput {
    pub session_id: String,
    available_names: Vec<&'static str>,
    pub candidates: Vec<&'static str>,
    pub query: String,
    pub selected_index: usize,
    pub error: Option<String>,
}

impl SessionRenameInput {
    fn new(session_id: String, available_names: Vec<&'static str>) -> Self {
        Self {
            session_id,
            candidates: available_names.clone(),
            available_names,
            query: String::new(),
            selected_index: 0,
            error: None,
        }
    }

    fn filter_candidates(&mut self) {
        let query = self.query.to_lowercase();
        self.candidates = self
            .available_names
            .iter()
            .copied()
            .filter(|name| name.to_lowercase().contains(&query))
            .collect();
        self.selected_index = 0;
        self.error = None;
    }
}

impl App {
    /// Open the rename picker when `r` hits a focused Live interactive card.
    pub(crate) fn open_session_rename_if_focused(
        &mut self,
        code: KeyCode,
        modifiers: KeyModifiers,
    ) -> bool {
        if !matches!(code, KeyCode::Char('r'))
            || modifiers.contains(KeyModifiers::CONTROL)
            || modifiers.contains(KeyModifiers::ALT)
        {
            return false;
        }
        if self.session_rename_input.is_some() || self.sidebar_layer != SidebarLayer::Live {
            return false;
        }
        let Some(AgentEntry::Interactive(idx)) = self.selected_agent() else {
            return false;
        };
        let Some(agent) = self.interactive_agents.get(*idx) else {
            return false;
        };
        let session_id = agent.id.clone();
        let existing_names = self
            .interactive_agents
            .iter()
            .map(|session| session.name.as_str())
            .collect::<Vec<_>>();
        let available_names =
            crate::tui::agent::naming::available_interactive_names(&existing_names);
        self.session_rename_input = Some(SessionRenameInput::new(session_id, available_names));
        true
    }

    /// Keys while the rename picker is open; every key is consumed.
    pub(crate) fn session_rename_key(&mut self, code: KeyCode, modifiers: KeyModifiers) -> bool {
        let Some(picker) = self.session_rename_input.as_mut() else {
            return false;
        };
        match code {
            KeyCode::Esc => self.session_rename_input = None,
            KeyCode::Enter => self.submit_session_rename(),
            KeyCode::Backspace => {
                picker.query.pop();
                picker.filter_candidates();
            }
            KeyCode::Up => picker.selected_index = picker.selected_index.saturating_sub(1),
            KeyCode::Down if !picker.candidates.is_empty() => {
                picker.selected_index = picker
                    .selected_index
                    .saturating_add(1)
                    .min(picker.candidates.len() - 1);
            }
            KeyCode::Char(c)
                if !modifiers.contains(KeyModifiers::CONTROL)
                    && !modifiers.contains(KeyModifiers::ALT) =>
            {
                picker.query.push(c);
                picker.filter_candidates();
            }
            _ => {}
        }
        true
    }

    fn submit_session_rename(&mut self) {
        let Some(picker) = self.session_rename_input.as_ref() else {
            return;
        };
        let Some(new_name) = picker.candidates.get(picker.selected_index).copied() else {
            return;
        };
        let target = picker.session_id.clone();
        let new_name = new_name.to_string();
        if let Err(err) = crate::domain::validation_session::validate_session_name(&new_name) {
            if let Some(picker) = self.session_rename_input.as_mut() {
                picker.error = Some(err);
            }
            return;
        }
        let port = self.daemon_port();
        let outcome = crate::tui::mcp_client::call_daemon_tool(
            &port,
            "session",
            &serde_json::json!({ "action": "rename", "target": target, "new_name": new_name }),
        );
        match outcome {
            Ok(outcome) if !outcome.is_error => {
                self.session_rename_input = None;
                self.apply_local_session_name(&target, &new_name);
            }
            Ok(outcome) => {
                if let Some(picker) = self.session_rename_input.as_mut() {
                    picker.error = Some(outcome.text);
                }
            }
            Err(err) => {
                if let Some(picker) = self.session_rename_input.as_mut() {
                    picker.error = Some(format!("{err:#}"));
                }
            }
        }
    }

    fn apply_local_session_name(&mut self, id: &str, name: &str) {
        let mut old_name = None;
        if let Some(agent) = self
            .interactive_agents
            .iter_mut()
            .find(|agent| agent.id == id)
        {
            old_name = Some(agent.name.clone());
            agent.name = name.to_string();
            self.reindex_sessions();
            self.slow_force = true;
        }
        if let Some(old) = old_name {
            self.record_recent_activity(format!("session renamed: {old} → {name}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::ports::StateRepository;
    use std::sync::Arc;

    fn test_app() -> App {
        let path = crate::test_support::temp_db_path();
        let db = Arc::new(crate::db::Database::new(&path).expect("create test db"));
        let dir = tempfile::tempdir().expect("data dir");
        App::new(
            Arc::clone(&db),
            dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .expect("create app")
    }

    fn spawn_live(app: &mut App, name: &str) -> String {
        let agent = crate::tui::agent::InteractiveAgent::spawn_terminal(
            "cat",
            "/tmp",
            80,
            24,
            Some(name),
            &[],
            ratatui::style::Color::White,
        )
        .expect("spawn mock interactive");
        let session_id = agent.id.clone();
        app.interactive_agents.push(agent);
        app.agents
            .push(AgentEntry::Interactive(app.interactive_agents.len() - 1));
        app.selected = app.agents.len() - 1;
        app.sidebar_layer = SidebarLayer::Live;
        session_id
    }

    fn open_picker(app: &mut App) {
        assert!(app.open_session_rename_if_focused(KeyCode::Char('r'), KeyModifiers::NONE));
    }

    #[test]
    fn open_picker_excludes_every_live_session_name() {
        let mut app = test_app();
        spawn_live(&mut app, "alpha");
        spawn_live(&mut app, "wollemia");

        open_picker(&mut app);

        let picker = app.session_rename_input.as_ref().expect("picker open");
        assert!(!picker.candidates.contains(&"alpha"));
        assert!(!picker.candidates.contains(&"wollemia"));
        assert!(picker.candidates.contains(&"liquidambar"));
    }

    #[test]
    fn picker_filter_is_case_insensitive_and_backspace_restores_candidates() {
        let mut app = test_app();
        spawn_live(&mut app, "alpha");
        open_picker(&mut app);

        app.session_rename_key(KeyCode::Char('L'), KeyModifiers::SHIFT);
        app.session_rename_key(KeyCode::Char('i'), KeyModifiers::NONE);
        app.session_rename_key(KeyCode::Char('q'), KeyModifiers::NONE);

        let picker = app.session_rename_input.as_ref().expect("picker open");
        assert_eq!(picker.candidates, vec!["liquidambar"]);

        app.session_rename_key(KeyCode::Backspace, KeyModifiers::NONE);
        let picker = app.session_rename_input.as_ref().expect("picker open");
        assert!(picker.candidates.len() > 1);
        assert_eq!(picker.selected_index, 0);
    }

    #[test]
    fn rename_confirmation_uses_daemon_and_updates_local_session_cache() {
        let mut app = test_app();
        let session_id = spawn_live(&mut app, "alpha");
        let fake = crate::tui::mcp_client::test_support::spawn_fake_daemon(serde_json::json!({
            "content": [{"type": "text", "text": "{\"id\":\"s1\",\"new_name\":\"wollemia\"}"}],
            "isError": false
        }));
        app.db
            .set_state("port", &fake.port)
            .expect("set daemon port");
        open_picker(&mut app);

        app.session_rename_key(KeyCode::Char('w'), KeyModifiers::NONE);
        app.session_rename_key(KeyCode::Char('o'), KeyModifiers::NONE);
        app.session_rename_key(KeyCode::Char('l'), KeyModifiers::NONE);
        app.session_rename_key(KeyCode::Char('l'), KeyModifiers::NONE);
        app.session_rename_key(KeyCode::Char('e'), KeyModifiers::NONE);
        app.session_rename_key(KeyCode::Char('m'), KeyModifiers::NONE);
        app.session_rename_key(KeyCode::Char('i'), KeyModifiers::NONE);
        app.session_rename_key(KeyCode::Char('a'), KeyModifiers::NONE);
        app.session_rename_key(KeyCode::Enter, KeyModifiers::NONE);

        assert!(app.session_rename_input.is_none());
        assert_eq!(app.interactive_agents[0].name, "wollemia");
        assert_eq!(app.interactive_agent_names(), vec!["wollemia"]);
        let calls = fake.recorded_calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["name"], "session");
        assert_eq!(calls[0]["arguments"]["action"], "rename");
        assert_eq!(calls[0]["arguments"]["target"], session_id);
        assert_eq!(calls[0]["arguments"]["new_name"], "wollemia");
    }

    #[test]
    fn rename_picker_stays_open_on_empty_filter_and_esc_cancels() {
        let mut app = test_app();
        spawn_live(&mut app, "alpha");
        open_picker(&mut app);
        app.session_rename_key(KeyCode::Char('!'), KeyModifiers::NONE);
        app.session_rename_key(KeyCode::Enter, KeyModifiers::NONE);
        assert!(app
            .session_rename_input
            .as_ref()
            .expect("picker remains open")
            .candidates
            .is_empty());

        assert!(app.session_rename_key(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.session_rename_input.is_none());
    }

    #[test]
    fn rename_ignores_other_layers_and_modified_shortcut() {
        let mut app = test_app();
        spawn_live(&mut app, "alpha");
        assert!(!app.open_session_rename_if_focused(KeyCode::Char('r'), KeyModifiers::CONTROL));
        app.sidebar_layer = SidebarLayer::Automation;
        assert!(!app.open_session_rename_if_focused(KeyCode::Char('r'), KeyModifiers::NONE));
        app.sidebar_layer = SidebarLayer::Live;
        assert!(!app.open_session_rename_if_focused(KeyCode::Char('x'), KeyModifiers::NONE));
        assert!(app.session_rename_input.is_none());
    }
}
