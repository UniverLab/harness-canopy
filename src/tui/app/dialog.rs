//! Dialog module — submodules for new agent, at-picker, prompt, and app dialog methods.

mod app_methods;
pub mod at_picker;
pub(crate) mod background_action;
pub mod datetime_picker;
pub mod graph_approval;
pub mod graph_control;
pub mod graph_editor;
pub mod graph_form;
pub mod knowledge;
pub mod knowledge_viewer;
pub mod launchpad;
pub mod new_agent;
pub mod node_tail;
pub(crate) mod node_tail_worker;
pub mod prompt;
pub mod quick_hover;
pub mod quick_menu;
pub mod workspace_approval;

pub use at_picker::*;
pub(crate) use graph_approval::*;
pub(crate) use graph_control::*;
pub use graph_form::*;
pub use knowledge::*;
pub use knowledge_viewer::*;
pub use launchpad::*;
pub use new_agent::*;
pub(crate) use node_tail::*;
pub(crate) use node_tail_worker::*;
pub use prompt::*;
